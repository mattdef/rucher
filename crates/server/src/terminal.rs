use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use rucher_protocol::{
    Notification, NotificationMethod, TerminalExited, TerminalInfo, TerminalOutput, ThreadId,
};
use rucher_providers::ProcessTree;

use crate::Orchestrator;

struct TerminalSession {
    info: TerminalInfo,
    writer: Mutex<Box<dyn Write + Send>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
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
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| err.to_string())?;
        let writer = pair.master.take_writer().map_err(|err| err.to_string())?;
        let id = uuid::Uuid::now_v7().to_string();
        let info = TerminalInfo {
            id: id.clone(),
            thread_id,
            title: format!("terminal {}", self.list(thread_id).len() + 1),
            cols,
            rows,
            alive: true,
        };
        let session = Arc::new(TerminalSession {
            info: info.clone(),
            writer: Mutex::new(writer),
            master: Mutex::new(pair.master),
            child: Mutex::new(child),
            tree: Mutex::new(tree),
        });
        crate::lock_mutex(&self.sessions).insert(id.clone(), Arc::clone(&session));
        let manager = self.clone();
        let reader_session = Arc::clone(&session);
        let thread_id_copy = thread_id;
        let id_copy = id.clone();
        std::thread::Builder::new()
            .name("rucher-terminal-reader".to_owned())
            .spawn(move || {
                let mut buffer = [0u8; 4096];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(count) => {
                            let data = String::from_utf8_lossy(&buffer[..count]).into_owned();
                            if data.contains("\u{1b}[6n") {
                                let mut writer = crate::lock_mutex(&reader_session.writer);
                                let _ = writer.write_all(b"\x1b[1;1R");
                                let _ = writer.flush();
                            }
                            publish_terminal_output(&orchestrator, thread_id_copy, &id_copy, data);
                        }
                    }
                }
                crate::lock_mutex(&manager.sessions).remove(&id_copy);
                let payload = TerminalExited {
                    thread_id: thread_id_copy,
                    terminal_id: id_copy,
                    code: None,
                };
                if let Ok(notification) =
                    Notification::new(NotificationMethod::TerminalExited, &payload)
                {
                    orchestrator.publish(notification);
                }
            })
            .map_err(|err| err.to_string())?;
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
        crate::lock_mutex(&session.master)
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
