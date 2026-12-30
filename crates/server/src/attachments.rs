//! Stockage des images jointes uploadées par les clients (blobs hashés).

use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use rucher_protocol::{AttachmentUploadResult, MessageAttachment};
use rucher_store::Store;
use sha2::{Digest, Sha256};

/// Taille maximale d'une image uploadée (8 Mio).
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Détecte le format d'image d'après les octets magiques.
pub fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xFF\xD8\xFF") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn attachments_dir(store: &Store) -> PathBuf {
    store.data_dir().join("attachments")
}

/// Décode, valide et stocke une image base64 ; le blob est le sha256 hex des octets.
pub fn store_base64_image(
    store: &Store,
    data: &str,
    _label: Option<String>,
) -> Result<AttachmentUploadResult, String> {
    let bytes = BASE64_STANDARD
        .decode(data)
        .map_err(|err| format!("données base64 invalides : {err}"))?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "image trop volumineuse ({} octets, maximum {} octets)",
            bytes.len(),
            MAX_IMAGE_BYTES
        ));
    }
    let mime_type = sniff_image_mime(&bytes)
        .ok_or_else(|| "format d'image non pris en charge (PNG, JPEG, GIF, WebP)".to_owned())?
        .to_owned();
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let blob = hex::encode(hasher.finalize());
    let size = bytes.len() as u64;

    let dir = attachments_dir(store);
    std::fs::create_dir_all(&dir).map_err(|err| format!("création du dossier d'images : {err}"))?;
    let target = dir.join(&blob);
    if !target.exists() {
        // Écriture temporaire puis rename : jamais de blob tronqué visible.
        let tmp = dir.join(format!(".{blob}.tmp-{}", std::process::id()));
        std::fs::write(&tmp, &bytes).map_err(|err| format!("écriture de l'image : {err}"))?;
        if let Err(err) = std::fs::rename(&tmp, &target) {
            let _ = std::fs::remove_file(&tmp);
            if !target.exists() {
                return Err(format!("rangement de l'image : {err}"));
            }
        }
    }
    Ok(AttachmentUploadResult {
        blob,
        mime_type,
        size,
    })
}

/// Résout un blob vers son chemin, en exigeant un hash hex minuscule de 64 caractères.
pub fn blob_path(store: &Store, blob: &str) -> Result<PathBuf, String> {
    if blob.len() != 64
        || !blob
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("blob d'image invalide".to_owned());
    }
    let path = attachments_dir(store).join(blob);
    if !path.is_file() {
        return Err("image jointe introuvable".to_owned());
    }
    Ok(path)
}

/// Vérifie que chaque pièce jointe image référence un blob valide et présent.
pub fn validate_image_attachments(
    store: &Store,
    attachments: &[MessageAttachment],
) -> Result<(), String> {
    for attachment in attachments {
        if let MessageAttachment::Image { blob, .. } = attachment {
            blob_path(store, blob)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store(dir: &std::path::Path) -> Store {
        Store::open(dir.join("rucher.db")).expect("store de test")
    }

    fn png_bytes() -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend_from_slice(b"contenu-quelconque");
        bytes
    }

    #[test]
    fn sniff_detects_supported_formats() {
        assert_eq!(sniff_image_mime(&png_bytes()), Some("image/png"));
        assert_eq!(
            sniff_image_mime(b"\xFF\xD8\xFF\xE0suite"),
            Some("image/jpeg")
        );
        assert_eq!(sniff_image_mime(b"GIF87a...."), Some("image/gif"));
        assert_eq!(sniff_image_mime(b"GIF89a...."), Some("image/gif"));
        assert_eq!(
            sniff_image_mime(b"RIFF\x00\x00\x00\x00WEBP"),
            Some("image/webp")
        );
        assert_eq!(sniff_image_mime(b"RIFF\x00\x00\x00\x00WAVE"), None);
        assert_eq!(sniff_image_mime(b"texte"), None);
        assert_eq!(sniff_image_mime(b""), None);
    }

    #[test]
    fn store_dedup_and_blob_path_validation() {
        let dir = tempfile::TempDir::new().unwrap();
        let store = test_store(dir.path());
        let data = BASE64_STANDARD.encode(png_bytes());
        let first = store_base64_image(&store, &data, Some("capture.png".to_owned())).unwrap();
        assert_eq!(first.mime_type, "image/png");
        assert_eq!(first.size, png_bytes().len() as u64);
        assert_eq!(first.blob.len(), 64);
        let second = store_base64_image(&store, &data, None).unwrap();
        assert_eq!(first.blob, second.blob, "même contenu, même blob");
        let path = blob_path(&store, &first.blob).unwrap();
        assert!(path.is_file());
        assert!(blob_path(&store, "../attaque").is_err());
        assert!(blob_path(&store, &"A".repeat(64)).is_err());
        assert!(blob_path(&store, &"a".repeat(63)).is_err());
        assert!(blob_path(&store, &"b".repeat(64)).is_err());
    }

    #[test]
    fn rejects_invalid_base64_unknown_format_and_oversize() {
        let dir = tempfile::TempDir::new().unwrap();
        let store = test_store(dir.path());
        assert!(store_base64_image(&store, "!!!pas-base64!!!", None).is_err());
        let unknown = BASE64_STANDARD.encode(b"pas une image");
        let err = store_base64_image(&store, &unknown, None).unwrap_err();
        assert!(err.contains("format d'image non pris en charge"), "{err}");
        let mut big = png_bytes();
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        let huge = BASE64_STANDARD.encode(&big);
        assert!(store_base64_image(&store, &huge, None).is_err());
    }

    #[test]
    fn validate_attachments_requires_existing_blob() {
        let dir = tempfile::TempDir::new().unwrap();
        let store = test_store(dir.path());
        let result =
            store_base64_image(&store, &BASE64_STANDARD.encode(png_bytes()), None).unwrap();
        let good = vec![MessageAttachment::Image {
            blob: result.blob.clone(),
            mime_type: result.mime_type,
            label: None,
            size: result.size,
        }];
        assert!(validate_image_attachments(&store, &good).is_ok());
        let bad = vec![MessageAttachment::Image {
            blob: "../etc/passwd".to_owned(),
            mime_type: "image/png".to_owned(),
            label: None,
            size: 1,
        }];
        assert!(validate_image_attachments(&store, &bad).is_err());
    }
}
