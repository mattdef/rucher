#![allow(unsafe_code)]
//! Seul usage d'`unsafe` côté Windows : Job Objects pour tuer toute l'arborescence.
//!
//! Chaque child provider est assigné à un Job Object avec
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` : fermer le handle (ou `terminate`)
//! tue le process et tous ses descendants.

use std::io;

use tokio::process::Child;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};

pub(crate) struct JobObject(HANDLE);

// Un HANDLE de Job Object peut être utilisé depuis une autre tâche Tokio.
unsafe impl Send for JobObject {}

impl JobObject {
    pub(crate) fn create() -> io::Result<Self> {
        // SAFETY: arguments null sont valides pour un Job Object anonyme.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Self(handle);

        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` est correctement initialisé et sa taille est fournie.
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// Assigne le process enfant au Job Object (les descendants y héritent).
    pub(crate) fn assign(&self, child: &Child) -> io::Result<()> {
        let raw = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("child has no raw handle"))?;
        // SAFETY: `self.0` est un handle de Job valide, `raw` un handle de process vivant.
        let ok = unsafe { AssignProcessToJobObject(self.0, raw as HANDLE) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Tue tous les process du Job.
    pub(crate) fn terminate(&self) {
        // SAFETY: `self.0` reste valide jusqu'au Drop.
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for JobObject {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: handle créé par CreateJobObjectW et non fermé ailleurs.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
