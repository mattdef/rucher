//! Copie dans le presse-papiers : presse-papiers natif via `arboard`, puis
//! OSC 52 en secours (terminaux distants / SSH / tmux sans accès au presse-papiers
//! local).

use std::io::{self, Write};

use rucher_protocol::RucherError;

/// Copie `text` dans le presse-papiers système.
pub fn copy_text(text: &str) -> Result<(), RucherError> {
    if text.is_empty() {
        return Err(RucherError::msg("texte vide"));
    }
    let native =
        arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text.to_owned()));
    if native.is_ok() {
        return Ok(());
    }
    let native_error = native
        .err()
        .map(|err| err.to_string())
        .unwrap_or_else(|| "erreur inconnue".to_owned());
    write_osc52(text).map_err(|osc_error| {
        RucherError::msg(format!(
            "presse-papiers natif : {native_error} ; OSC 52 : {osc_error}"
        ))
    })
}

/// Contenu lu dans le presse-papiers système.
#[derive(Debug, Clone)]
pub enum ClipboardPayload {
    Image {
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    },
    Text(String),
    Empty,
}

/// Lit le presse-papiers : image d'abord, sinon texte non vide, sinon vide.
pub fn read() -> Result<ClipboardPayload, RucherError> {
    let mut clipboard = arboard::Clipboard::new()
        .map_err(|err| RucherError::msg(format!("presse-papiers indisponible : {err}")))?;
    match clipboard.get_image() {
        Ok(image) => {
            return Ok(ClipboardPayload::Image {
                width: image.width,
                height: image.height,
                rgba: image.bytes.into_owned(),
            });
        }
        Err(arboard::Error::ContentNotAvailable) => {}
        Err(err) => {
            return Err(RucherError::msg(format!(
                "lecture de l'image du presse-papiers : {err}"
            )));
        }
    }
    match clipboard.get_text() {
        Ok(text) if !text.is_empty() => Ok(ClipboardPayload::Text(text)),
        Ok(_) => Ok(ClipboardPayload::Empty),
        Err(arboard::Error::ContentNotAvailable) => Ok(ClipboardPayload::Empty),
        Err(err) => Err(RucherError::msg(format!(
            "lecture du presse-papiers : {err}"
        ))),
    }
}

fn write_osc52(text: &str) -> io::Result<()> {
    let mut stdout = io::stdout();
    crossterm::execute!(
        stdout,
        crossterm::clipboard::CopyToClipboard::to_clipboard_from(text)
    )?;
    stdout.flush()
}
