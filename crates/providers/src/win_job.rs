//! Seul usage d'`unsafe` côté Windows : Job Objects pour tuer toute l'arborescence.
//!
//! Chaque child provider est assigné à un Job Object avec
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` : fermer le handle (ou `terminate`)
//! tue le process et tous ses descendants.

use std::io;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};

pub(crate) struct JobObject(HANDLE);

// SAFETY (envoi entre threads) : `HANDLE` encapsule un handle noyau dont
// les opérations Win32 (assignation, terminaison, fermeture) sont sûres en
// concurrence ; le `JobObject` est l'unique propriétaire du handle (aucun
// `Clone`/`Copy`, fermeture unique au `Drop`), donc le déplacer entre
// tâches Tokio ne peut ni dupliquer ni perdre la propriété. Aucun état
// intérieur mutable côté Rust n'est partagé.
#[allow(unsafe_code)]
unsafe impl Send for JobObject {}

impl JobObject {
    #[allow(unsafe_code)]
    pub(crate) fn create() -> io::Result<Self> {
        // SAFETY: pointeurs nuls valides pour un Job Object anonyme sans
        // attributs de sécurité (documentation `CreateJobObjectW`) : aucun
        // objet n'est déréférencé, le handle retourné est soit nul
        // (échec, vérifié ci-dessous), soit un handle de Job valide dont
        // `JobObject` devient l'unique propriétaire.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Self(handle);

        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` est une valeur locale initialisée (zéros par
        // `default()`, seul `LimitFlags` est positionné) qui reste vivante
        // pendant l'appel ; son adresse et `size_of` décrivent exactement
        // le tampon lu par `SetInformationJobObject`, et `job.0` est le
        // handle valide créé ci-dessus, pas encore partagé ni fermé.
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            // `job` sort de portée en retournant : son `Drop` ferme le
            // handle avant que l'erreur ne soit propagée.
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// Assigne un handle de processus vivant au Job Object (les descendants y héritent).
    #[allow(unsafe_code)]
    pub(crate) fn assign(&self, raw: windows_sys::Win32::Foundation::HANDLE) -> io::Result<()> {
        if raw.is_null() {
            return Err(io::Error::other("child has no raw handle"));
        }
        // SAFETY: `self.0` est un Job Object valide, ouvert et conservé
        // par `&self` pendant l'appel ; `raw` est un handle de processus
        // vivant, non nul (vérifié ci-dessus), fourni par l'appelant qui
        // en garde la propriété (handle du `Child` fraîchement spawné,
        // emprunté via `raw_handle()` le temps de l'assignation — ce
        // code ne le ferme ni ne le duplique). Si le processus appartient
        // déjà à un Job incompatible, l'API échoue proprement et
        // l'erreur est propagée à l'appelant.
        let ok = unsafe { AssignProcessToJobObject(self.0, raw) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Tue tous les process du Job.
    #[allow(unsafe_code)]
    pub(crate) fn terminate(&self) {
        // SAFETY: `self.0` est le handle de Job valide détenu par `&self`,
        // ouvert jusqu'au `Drop` (jamais fermé ailleurs, jamais null après
        // un `create()` réussi) ; `TerminateJobObject` sur un Job vide ou
        // déjà terminé est un sans-effet sûr côté noyau.
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for JobObject {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` est le handle unique créé par
            // `CreateJobObjectW` dans `create()`, jamais fermé ni
            // transféré ailleurs ; `Drop` ne tourne qu'une fois, à la fin
            // de vie du propriétaire, donc fermeture unique. Le test non
            // nul couvre le cas défensif d'un handle resté nul.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
