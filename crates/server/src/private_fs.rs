//! Écriture de fichiers sensibles (`server.json`, `tokens.json`) avec des
//! permissions restreintes au propriétaire courant.
//!
//! Unix : mode `0600` (création + resserrement explicite).
//! Windows : DACL protégée (`D:P(A;;FA;;;OW)(A;;FA;;;SY)`) — accès complet au
//! propriétaire et à SYSTEM uniquement, héritage du répertoire parent coupé.
//! L'`unsafe` est strictement confiné à cet appel Win32.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

/// Écrit `contents` dans `path` en créant le fichier avec des permissions
/// restreintes avant d'y placer le contenu.
pub fn write_private_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        file.write_all(contents)?;
        file.sync_all()?;
        Ok(())
    }
    #[cfg(windows)]
    {
        // Crée le fichier vide, applique la DACL, puis écrit le secret : le
        // contenu n'est jamais présent avec les ACL héritées du répertoire.
        drop(
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(path)?,
        );
        restrict_windows_acl(path)?;
        let mut file = OpenOptions::new().write(true).truncate(true).open(path)?;
        file.write_all(contents)?;
        file.sync_all()?;
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        fs::write(path, contents)
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn restrict_windows_acl(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT,
        SetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl,
        PROTECTED_DACL_SECURITY_INFORMATION,
    };

    // SDDL : DACL protégée, accès complet au propriétaire (OW) et à SYSTEM (SY).
    let sddl: Vec<u16> = "D:P(A;;FA;;;OW)(A;;FA;;;SY)\0".encode_utf16().collect();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `sddl` est un `Vec<u16>` NUL-terminé vivant pendant l'appel,
    // révision `SDDL_REVISION_1` valide, `&mut descriptor` (initialisé à
    // nul) est l'emplacement de sortie documenté et
    // `std::ptr::null_mut()` désigne le `Length` optionnel absent. En cas
    // de succès, `descriptor` reçoit un descripteur alloué par
    // `LocalAlloc`, à libérer exactement une fois par `LocalFree` (tous
    // les chemins de sortie ci-dessous).
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }

    let mut present = 0;
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut defaulted = 0;
    // SAFETY: `descriptor` est le descripteur valide retourné ci-dessus et
    // reste vivant pendant l'appel ; `present`/`dacl`/`defaulted` sont des
    // emplacements de sortie valides et initialisés. La DACL retournée
    // pointe *dans* `descriptor` (pas une allocation séparée) : elle ne
    // doit jamais être libérée seule, seulement utilisée tant que
    // `descriptor` vit, puis libérée avec lui.
    let extracted =
        unsafe { GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) };
    if extracted == 0 || present == 0 || dacl.is_null() {
        let err = io::Error::last_os_error();
        // SAFETY: `descriptor` est l'allocation `LocalAlloc` valide de
        // l'appel réussi ci-dessus, libérée ici une seule fois avant le
        // retour d'erreur (aucun autre chemin ne la libérera).
        unsafe {
            LocalFree(descriptor);
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("DACL Windows invalide: {err}"),
        ));
    }

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `wide` est le chemin NUL-terminé vivant pendant l'appel ;
    // `dacl` pointe dans `descriptor`, lui-même vivant jusqu'après cet
    // appel et libéré seulement ensuite (l'OS copie la DACL sur l'objet
    // fichier). Les pointeurs owner/groupe/SACL nuls sont les valeurs
    // documentées pour « ne pas modifier » ces champs, `dacl` non nul est
    // garanti par le test ci-dessus.
    let status = unsafe {
        SetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null(),
        )
    };
    // SAFETY: libération unique de l'allocation `LocalAlloc` (voir plus
    // haut) — ce chemin n'a pas déjà libéré `descriptor`.
    unsafe {
        LocalFree(descriptor);
    }
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_file_round_trips() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("secret.json");
        write_private_file(&path, b"{\"token\":\"abc\"}").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{\"token\":\"abc\"}");
        // Réécriture avec troncature.
        write_private_file(&path, b"{}").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[cfg(windows)]
    #[test]
    #[allow(unsafe_code)]
    fn windows_acl_is_protected_and_owner_only() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;

        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("secret.json");
        write_private_file(&path, b"secret").unwrap();
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut descriptor = std::ptr::null_mut();
        // SAFETY: `wide` est le chemin NUL-terminé vivant pendant
        // l'appel ; les quatre pointeurs de sortie (owner, group, sacl,
        // dacl) sont des adresses valides forcées à nul documentées pour
        // « ne pas récupérer », et `&mut descriptor` reçoit en cas de
        // succès un descripteur `LocalAlloc` à libérer une fois plus bas.
        let status = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut descriptor,
            )
        };
        assert_eq!(status, 0, "GetNamedSecurityInfoW: {status}");
        let mut sddl_ptr = std::ptr::null_mut();
        let mut sddl_len = 0u32;
        // SAFETY: `descriptor` est le descripteur valide et vivant reçu
        // ci-dessus ; `&mut sddl_ptr`/`&mut sddl_len` sont les emplacements
        // de sortie documentés. En cas de succès, `sddl_ptr` reçoit une
        // chaîne UTF-16 `LocalAlloc` NUL-terminée de `sddl_len` unités,
        // libérable une fois par `LocalFree` plus bas.
        let converted = unsafe {
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut sddl_ptr,
                &mut sddl_len,
            )
        };
        assert_ne!(converted, 0, "conversion SDDL");
        let sddl = if sddl_ptr.is_null() || sddl_len == 0 {
            String::new()
        } else {
            // SAFETY: le test ci-dessus garantit `sddl_ptr` non nul et
            // `sddl_len > 0` ; la tranche couvre les `sddl_len - 1`
            // premières unités UTF-16 (terminateur NUL exclu), alignées
            // `u16`, et reste valide jusqu'aux `LocalFree` ci-dessous —
            // `from_utf16_lossy` en copie immédiatement une `String`, la
            // tranche n'est jamais conservée au-delà.
            let units = unsafe {
                std::slice::from_raw_parts(sddl_ptr, sddl_len.saturating_sub(1) as usize)
            };
            String::from_utf16_lossy(units)
        };
        // SAFETY: `sddl_ptr` (éventuellement nul si la conversion a
        // échoué — `LocalFree(NULL)` est un sans-effet sûr) et
        // `descriptor` sont les deux allocations `LocalAlloc` valides
        // reçues ci-dessus, libérées ici exactement une fois chacune.
        unsafe {
            LocalFree(sddl_ptr.cast());
            LocalFree(descriptor);
        }
        assert!(sddl.starts_with("D:P"), "DACL non protégée: {sddl}");
        assert!(sddl.contains(";OW)"), "propriétaire absent: {sddl}");
        assert!(sddl.contains(";SY)"), "SYSTEM absent: {sddl}");
        assert!(
            !sddl.contains(";WD)"),
            "Everyone ne doit pas avoir accès: {sddl}"
        );
    }
}
