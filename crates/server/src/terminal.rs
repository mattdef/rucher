use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use rucher_protocol::{
    Notification, NotificationMethod, TerminalExited, TerminalInfo, TerminalOutput, ThreadId,
};
use rucher_providers::ProcessTree;

use crate::Orchestrator;

/// Intervalle maximal de retenue d'une sortie PTY avant publication.
const TERMINAL_FLUSH_INTERVAL: Duration = Duration::from_millis(20);
/// Taille à partir de laquelle la sortie PTY est publiée sans attendre le tick.
const TERMINAL_FLUSH_BYTES: usize = 64 * 1024;

enum TerminalEvent {
    Output(String),
    ReaderClosed,
    ChildExited(Option<i32>),
}

struct TerminalSession {
    info: TerminalInfo,
    writer: Mutex<Box<dyn Write + Send>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    /// Tue le shell et tous ses descendants (Job Object / groupe de process).
    tree: Mutex<Option<ProcessTree>>,
}

/// Gestionnaire de terminaux PTY possédés par le serveur.
#[derive(Clone)]
pub struct TerminalManager {
    sessions: Arc<Mutex<HashMap<String, Arc<TerminalSession>>>>,
}

impl Default for TerminalManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalManager {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn list(&self, thread_id: ThreadId) -> Vec<TerminalInfo> {
        let sessions = crate::lock_mutex(&self.sessions);
        let mut list: Vec<TerminalInfo> = sessions
            .values()
            .filter(|session| session.info.thread_id == thread_id)
            .map(|session| session.info.clone())
            .collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    pub fn create(
        &self,
        thread_id: ThreadId,
        cwd: &Path,
        shell: Option<String>,
        cols: u16,
        rows: u16,
        orchestrator: Orchestrator,
    ) -> Result<TerminalInfo, String> {
        let cols = cols.max(2);
        let rows = rows.max(1);
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| err.to_string())?;
        let program = shell
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| default_shell().to_string_lossy().into_owned());
        let mut command = CommandBuilder::new(program);
        if cwd.exists() {
            command.cwd(cwd);
        }
        let mut child = pair
            .slave
            .spawn_command(command)
            .map_err(|err| err.to_string())?;
        // Supervise l'arbre : `child.kill()` seul ne tue que le shell direct et
        // laisserait ses descendants orphelins (contraire à docs/security.md).
        #[cfg(windows)]
        let tree = {
            let Some(handle) = child.as_raw_handle() else {
                let _ = child.kill();
                return Err("handle du shell PTY introuvable".to_owned());
            };
            match ProcessTree::from_raw_handle(handle) {
                Ok(tree) => Some(tree),
                Err(err) => {
                    let _ = child.kill();
                    return Err(format!("supervision du terminal impossible: {err}"));
                }
            }
        };
        #[cfg(unix)]
        let tree = match child.process_id() {
            Some(pid) => Some(ProcessTree::from_group_leader(pid)),
            None => {
                let _ = child.kill();
                return Err("pid du shell PTY introuvable".to_owned());
            }
        };
        drop(pair.slave);
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| err.to_string())?;
        let writer = pair.master.take_writer().map_err(|err| err.to_string())?;
        let id = uuid::Uuid::now_v7().to_string();
        // Titre et insertion sous le même verrou : deux créations concurrentes
        // ne peuvent pas obtenir le même numéro.
        let (info, session) = {
            let mut sessions = crate::lock_mutex(&self.sessions);
            let index = sessions
                .values()
                .filter(|session| session.info.thread_id == thread_id)
                .count()
                + 1;
            let info = TerminalInfo {
                id: id.clone(),
                thread_id,
                title: format!("terminal {index}"),
                cols,
                rows,
                alive: true,
            };
            let session = Arc::new(TerminalSession {
                info: info.clone(),
                writer: Mutex::new(writer),
                master: Mutex::new(Some(pair.master)),
                child: Mutex::new(child),
                tree: Mutex::new(tree),
            });
            sessions.insert(id.clone(), Arc::clone(&session));
            (info, session)
        };
        let manager = self.clone();
        let coalescer_orchestrator = orchestrator.clone();
        let (events_tx, events_rx) = mpsc::channel::<TerminalEvent>();
        let coalescer_id = id.clone();
        let coalescer_session = Arc::clone(&session);
        if let Err(err) = std::thread::Builder::new()
            .name("rucher-terminal-coalescer".to_owned())
            .spawn(move || {
                terminal_coalescer_loop(
                    events_rx,
                    manager,
                    coalescer_orchestrator,
                    thread_id,
                    coalescer_id,
                    coalescer_session,
                );
            })
        {
            crate::lock_mutex(&self.sessions).remove(&id);
            return Err(err.to_string());
        }
        let reader_session = Arc::clone(&session);
        let reader_events = events_tx.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("rucher-terminal-reader".to_owned())
            .spawn(move || terminal_reader_loop(reader, reader_session, reader_events))
        {
            return Err(err.to_string());
        }
        let monitor_session = Arc::clone(&session);
        if let Err(err) = std::thread::Builder::new()
            .name("rucher-terminal-monitor".to_owned())
            .spawn(move || terminal_monitor_loop(monitor_session, events_tx))
        {
            return Err(err.to_string());
        }
        Ok(info)
    }

    pub fn input(&self, thread_id: ThreadId, terminal_id: &str, data: &str) -> Result<(), String> {
        let session = self.session(thread_id, terminal_id)?;
        let mut writer = crate::lock_mutex(&session.writer);
        writer
            .write_all(data.as_bytes())
            .map_err(|err| err.to_string())?;
        writer.flush().map_err(|err| err.to_string())
    }

    pub fn resize(
        &self,
        thread_id: ThreadId,
        terminal_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), String> {
        let session = self.session(thread_id, terminal_id)?;
        let master = crate::lock_mutex(&session.master);
        let Some(master) = master.as_ref() else {
            return Err("terminal terminé".to_owned());
        };
        master
            .resize(PtySize {
                rows: rows.max(1),
                cols: cols.max(2),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| err.to_string())
    }

    pub fn close(&self, thread_id: ThreadId, terminal_id: &str) -> Result<(), String> {
        let session = {
            let mut sessions = crate::lock_mutex(&self.sessions);
            let Some(session) = sessions.get(terminal_id) else {
                return Ok(());
            };
            if session.info.thread_id != thread_id {
                return Err("terminal introuvable".to_owned());
            }
            sessions
                .remove(terminal_id)
                .ok_or_else(|| "terminal introuvable".to_owned())?
        };
        if let Some(tree) = crate::lock_mutex(&session.tree).as_ref() {
            tree.terminate();
        }
        let _ = crate::lock_mutex(&session.child).kill();
        // Ferme le ConPTY/pty pour débloquer le lecteur et permettre le nettoyage.
        let master = crate::lock_mutex(&session.master).take();
        drop(master);
        Ok(())
    }

    pub fn close_thread(&self, thread_id: ThreadId) {
        let ids: Vec<String> = self
            .list(thread_id)
            .into_iter()
            .map(|info| info.id)
            .collect();
        for id in ids {
            let _ = self.close(thread_id, &id);
        }
    }

    fn session(
        &self,
        thread_id: ThreadId,
        terminal_id: &str,
    ) -> Result<Arc<TerminalSession>, String> {
        let sessions = crate::lock_mutex(&self.sessions);
        match sessions.get(terminal_id) {
            Some(session) if session.info.thread_id == thread_id => Ok(Arc::clone(session)),
            _ => Err("terminal introuvable".to_owned()),
        }
    }
}

fn terminal_reader_loop(
    mut reader: Box<dyn Read + Send>,
    session: Arc<TerminalSession>,
    events: mpsc::Sender<TerminalEvent>,
) {
    let mut buffer = [0u8; 4096];
    let mut pending = Vec::new();
    let mut dsr_tail = Vec::new();
    loop {
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let chunk = &buffer[..count];
                let queries = count_dsr_queries(&mut dsr_tail, chunk);
                if queries > 0 {
                    let mut writer = crate::lock_mutex(&session.writer);
                    for _ in 0..queries {
                        let _ = writer.write_all(b"\x1b[1;1R");
                    }
                    let _ = writer.flush();
                }
                pending.extend_from_slice(chunk);
                let text = decode_utf8_available(&mut pending);
                if !text.is_empty() && events.send(TerminalEvent::Output(text)).is_err() {
                    return;
                }
            }
        }
    }
    if !pending.is_empty() {
        let text = String::from_utf8_lossy(&pending).into_owned();
        if !text.is_empty() {
            let _ = events.send(TerminalEvent::Output(text));
        }
    }
    let _ = events.send(TerminalEvent::ReaderClosed);
}

/// Surveille la fin du processus sans bloquer le lecteur PTY (sous ConPTY
/// Windows, la fermeture du shell ne ferme pas toujours le tube de sortie).
fn terminal_monitor_loop(session: Arc<TerminalSession>, events: mpsc::Sender<TerminalEvent>) {
    loop {
        let status = {
            let mut child = crate::lock_mutex(&session.child);
            child.try_wait()
        };
        match status {
            Ok(Some(status)) => {
                let code = i32::try_from(status.exit_code()).ok();
                let _ = events.send(TerminalEvent::ChildExited(code));
                break;
            }
            Ok(None) => {}
            Err(_) => {
                let _ = events.send(TerminalEvent::ChildExited(None));
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn terminal_coalescer_loop(
    events: mpsc::Receiver<TerminalEvent>,
    manager: TerminalManager,
    orchestrator: Orchestrator,
    thread_id: ThreadId,
    terminal_id: String,
    session: Arc<TerminalSession>,
) {
    let mut buffer = String::new();
    let mut reader_closed = false;
    let mut exit_code = None;
    let mut child_exited = false;
    loop {
        match events.recv_timeout(TERMINAL_FLUSH_INTERVAL) {
            Ok(TerminalEvent::Output(chunk)) => {
                buffer.push_str(&chunk);
                if buffer.len() >= TERMINAL_FLUSH_BYTES {
                    flush_terminal_output(&orchestrator, thread_id, &terminal_id, &mut buffer);
                }
            }
            Ok(TerminalEvent::ReaderClosed) => {
                reader_closed = true;
                if child_exited {
                    break;
                }
            }
            Ok(TerminalEvent::ChildExited(code)) => {
                exit_code = code;
                child_exited = true;
                // Libère le ConPTY pour que le lecteur voie EOF et vide le tampon.
                let master = crate::lock_mutex(&session.master).take();
                drop(master);
                if reader_closed {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                flush_terminal_output(&orchestrator, thread_id, &terminal_id, &mut buffer);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    flush_terminal_output(&orchestrator, thread_id, &terminal_id, &mut buffer);
    crate::lock_mutex(&manager.sessions).remove(&terminal_id);
    let payload = TerminalExited {
        thread_id,
        terminal_id,
        code: exit_code,
    };
    if let Ok(notification) = Notification::new(NotificationMethod::TerminalExited, &payload) {
        orchestrator.publish(notification);
    }
}

fn flush_terminal_output(
    orchestrator: &Orchestrator,
    thread_id: ThreadId,
    terminal_id: &str,
    buffer: &mut String,
) {
    if buffer.is_empty() {
        return;
    }
    let data = std::mem::take(buffer);
    publish_terminal_output(orchestrator, thread_id, terminal_id, data);
}

/// Compte les requêtes de position `ESC[6n` complètes dans `tail + chunk`, en
/// conservant les 3 derniers octets bruts pour détecter une séquence coupée
/// entre deux lectures.
fn count_dsr_queries(tail: &mut Vec<u8>, chunk: &[u8]) -> usize {
    let mut combined = std::mem::take(tail);
    combined.extend_from_slice(chunk);
    let mut count = 0;
    let mut index = 0;
    while index + 4 <= combined.len() {
        if &combined[index..index + 4] == b"\x1b[6n" {
            count += 1;
            index += 4;
        } else {
            index += 1;
        }
    }
    let keep = combined.len().saturating_sub(3);
    tail.extend_from_slice(&combined[keep..]);
    count
}

/// Décode les octets UTF-8 complets de `pending` et conserve un éventuel
/// préfixe multi-octets incomplet pour la lecture suivante (remplace les
/// séquences réellement invalides par U+FFFD).
fn decode_utf8_available(pending: &mut Vec<u8>) -> String {
    enum Chunk {
        Complete(usize),
        Invalid { valid: usize, invalid: usize },
        Incomplete(usize),
    }
    let mut out = String::new();
    loop {
        if pending.is_empty() {
            break;
        }
        let chunk = match std::str::from_utf8(pending) {
            Ok(text) => Chunk::Complete(text.len()),
            Err(err) => match err.error_len() {
                Some(invalid) => Chunk::Invalid {
                    valid: err.valid_up_to(),
                    invalid,
                },
                None => Chunk::Incomplete(err.valid_up_to()),
            },
        };
        match chunk {
            Chunk::Complete(len) => {
                if let Ok(text) = std::str::from_utf8(&pending[..len]) {
                    out.push_str(text);
                }
                pending.drain(..len);
                break;
            }
            Chunk::Invalid { valid, invalid } => {
                if valid > 0
                    && let Ok(text) = std::str::from_utf8(&pending[..valid])
                {
                    out.push_str(text);
                }
                out.push('\u{FFFD}');
                pending.drain(..valid + invalid);
            }
            Chunk::Incomplete(valid) => {
                if valid > 0
                    && let Ok(text) = std::str::from_utf8(&pending[..valid])
                {
                    out.push_str(text);
                }
                pending.drain(..valid);
                break;
            }
        }
    }
    out
}

fn publish_terminal_output(
    orchestrator: &Orchestrator,
    thread_id: ThreadId,
    terminal_id: &str,
    data: String,
) {
    let payload = TerminalOutput {
        thread_id,
        terminal_id: terminal_id.to_owned(),
        data,
    };
    if let Ok(notification) = Notification::new(NotificationMethod::TerminalOutput, &payload) {
        orchestrator.publish(notification);
    }
}

fn default_shell() -> std::ffi::OsString {
    if cfg!(windows) {
        std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into())
    } else {
        std::env::var_os("SHELL").unwrap_or_else(|| "/bin/sh".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_decoder_preserves_split_multibyte_sequences() {
        let bytes = "éé".as_bytes(); // 0xC3 0xA9 0xC3 0xA9
        let mut pending = Vec::new();
        pending.extend_from_slice(&bytes[..1]);
        assert!(decode_utf8_available(&mut pending).is_empty());
        assert_eq!(pending, vec![0xC3]);
        pending.extend_from_slice(&bytes[1..3]);
        assert_eq!(decode_utf8_available(&mut pending), "é");
        assert_eq!(pending, vec![0xC3]);
        pending.extend_from_slice(&bytes[3..]);
        assert_eq!(decode_utf8_available(&mut pending), "é");
        assert!(pending.is_empty());
    }

    #[test]
    fn utf8_decoder_replaces_invalid_bytes_without_dropping_following_text() {
        let mut pending = b"a\xFFb".to_vec();
        assert_eq!(decode_utf8_available(&mut pending), "a\u{FFFD}b");
        assert!(pending.is_empty());
    }

    #[test]
    fn dsr_detection_spans_read_boundaries() {
        let mut tail = Vec::new();
        assert_eq!(count_dsr_queries(&mut tail, b"\x1b["), 0);
        assert_eq!(count_dsr_queries(&mut tail, b"6"), 0);
        assert_eq!(count_dsr_queries(&mut tail, b"n"), 1);
        assert_eq!(count_dsr_queries(&mut tail, b"\x1b[6n\x1b"), 1);
        assert_eq!(count_dsr_queries(&mut tail, b"[6n"), 1);
    }
}
