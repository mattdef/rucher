//! Initialisation de la journalisation (`tracing`) pour le CLI et `rucher serve`.
//!
//! - `rucher serve` journalise par défaut sur stderr au niveau `info` (filtre
//!   surchargeable par `--log-level`, `RUCHER_LOG` ou `RUST_LOG`).
//! - `--log-file <chemin>` (ou `RUCHER_LOG_FILE`) écrit dans un fichier à
//!   rotation quotidienne (UTC, 14 fichiers conservés) : le nom fourni sert de
//!   préfixe, ex. `rucher.log` → `rucher.log.2026-12-25`.
//! - Les autres commandes ne journalisent que si `RUCHER_LOG`/`RUST_LOG` ou
//!   `RUCHER_LOG_FILE` est défini, pour ne pas polluer stdout ni la TUI.

use std::path::{Path, PathBuf};

use rucher_protocol::RucherError;

/// Garde du writer non bloquant : à conserver vivant jusqu'à la fin du process.
pub struct LogGuard {
    _worker: Option<tracing_appender::non_blocking::WorkerGuard>,
}

impl LogGuard {
    fn none() -> Self {
        Self { _worker: None }
    }
}

/// Initialise les logs pour `rucher serve`.
pub fn init_serve(
    log_file: Option<&Path>,
    log_level: Option<&str>,
) -> Result<LogGuard, RucherError> {
    let filter = log_level
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(env_filter)
        .unwrap_or_else(|| "info".to_owned());
    let file = log_file.map(Path::to_path_buf).or_else(env_log_file);
    init_writer(file.as_deref(), &filter)
}

/// Initialise les logs pour les autres commandes uniquement si l'environnement
/// demande explicitement un filtre ou un fichier de log.
pub fn init_from_env() -> Result<LogGuard, RucherError> {
    let file = env_log_file();
    let filter = env_filter();
    if filter.is_none() && file.is_none() {
        return Ok(LogGuard::none());
    }
    init_writer(file.as_deref(), filter.as_deref().unwrap_or("info"))
}

fn env_filter() -> Option<String> {
    for key in ["RUCHER_LOG", "RUST_LOG"] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

fn env_log_file() -> Option<PathBuf> {
    std::env::var_os("RUCHER_LOG_FILE")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Filtre `tracing` avec garde-fou : les crates WebSocket (`tungstenite`,
/// `tokio_tungstenite`) sont plafonnées à `warn` car leurs traces `debug/trace`
/// peuvent inclure les en-têtes de handshake dont `Authorization: Bearer ...`.
fn build_env_filter(filter: &str) -> Result<tracing_subscriber::EnvFilter, RucherError> {
    let guarded = format!("{filter},tungstenite=warn,tokio_tungstenite=warn");
    tracing_subscriber::EnvFilter::try_new(&guarded)
        .map_err(|err| RucherError::msg(format!("filtre de log invalide ({filter}): {err}")))
}

fn init_writer(log_file: Option<&Path>, filter: &str) -> Result<LogGuard, RucherError> {
    let filter = build_env_filter(filter)?;
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_target(true);
    match log_file {
        Some(path) => {
            let (dir, prefix) = split_log_path(path)?;
            std::fs::create_dir_all(&dir).map_err(|err| {
                RucherError::msg(format!(
                    "création du répertoire de logs {} impossible: {err}",
                    dir.display()
                ))
            })?;
            let appender = tracing_appender::rolling::RollingFileAppender::builder()
                .rotation(tracing_appender::rolling::Rotation::DAILY)
                .filename_prefix(&prefix)
                .max_log_files(14)
                .build(&dir)
                .map_err(|err| {
                    RucherError::msg(format!(
                        "initialisation du fichier de logs {} impossible: {err}",
                        path.display()
                    ))
                })?;
            let (writer, guard) = tracing_appender::non_blocking(appender);
            builder.with_writer(writer).try_init().map_err(|err| {
                RucherError::msg(format!("initialisation des logs impossible: {err}"))
            })?;
            Ok(LogGuard {
                _worker: Some(guard),
            })
        }
        None => {
            builder
                .with_writer(std::io::stderr)
                .try_init()
                .map_err(|err| {
                    RucherError::msg(format!("initialisation des logs impossible: {err}"))
                })?;
            Ok(LogGuard::none())
        }
    }
}

/// Sépare un chemin de log en `(répertoire, préfixe)` pour la rotation quotidienne.
fn split_log_path(path: &Path) -> Result<(PathBuf, String), RucherError> {
    let dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let prefix = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .ok_or_else(|| RucherError::msg(format!("chemin de log invalide: {}", path.display())))?;
    Ok((dir, prefix.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_log_path_handles_relative_and_absolute_paths() {
        assert_eq!(
            split_log_path(Path::new("rucher.log")).unwrap(),
            (PathBuf::from("."), "rucher.log".to_owned())
        );
        assert_eq!(
            split_log_path(Path::new("/var/log/rucher/rucher.log")).unwrap(),
            (PathBuf::from("/var/log/rucher"), "rucher.log".to_owned())
        );
        assert!(split_log_path(Path::new("/")).is_err());
    }

    #[test]
    fn ws_crates_cannot_log_bearer_headers_even_at_trace() {
        #[derive(Clone, Default)]
        struct Buffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        struct Writer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buffer {
            type Writer = Writer;
            fn make_writer(&'a self) -> Self::Writer {
                Writer(std::sync::Arc::clone(&self.0))
            }
        }
        impl std::io::Write for Writer {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buffer = Buffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(build_env_filter("trace").unwrap())
            .with_writer(buffer.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::event!(
                target: "tungstenite::handshake::client",
                tracing::Level::TRACE,
                "authorization: Bearer secret-du-client"
            );
            tracing::event!(target: "rucher_server", tracing::Level::INFO, "ok-serveur");
        });
        let text = String::from_utf8_lossy(&buffer.0.lock().unwrap()).into_owned();
        assert!(!text.contains("secret-du-client"), "fuite: {text}");
        assert!(
            text.contains("ok-serveur"),
            "filtre trop restrictif: {text}"
        );
    }

    #[test]
    fn file_writer_rotates_daily_and_appends_marker() {
        let dir = std::env::temp_dir().join(format!(
            "rucher-log-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rucher.log");
        let guard = init_writer(Some(&path), "info").expect("initialisation du fichier de logs");
        tracing::info!(marker = "log-file-marker", "trace de test");
        drop(guard);
        let files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files.len(), 1, "fichiers générés: {files:?}");
        assert!(files[0].starts_with("rucher.log."), "nom: {}", files[0]);
        let content = std::fs::read_to_string(dir.join(&files[0])).unwrap();
        assert!(content.contains("log-file-marker"), "contenu: {content}");
        assert!(content.contains("trace de test"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
