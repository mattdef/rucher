//! Supervision des process providers : arrêt gracieux puis kill de l'arbre entier.
//!
//! Windows : Job Objects (`win_job.rs`). Unix : groupe de process dédié
//! (`process_group(0)`) tué via `libc::kill(-pgid, SIGKILL)`. L'`unsafe` est
//! strictement confiné à ces deux mécanismes de nettoyage (et au Drop).

use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;

use crate::error::ProviderError;

#[cfg(windows)]
use crate::win_job::JobObject;

/// Nombre maximal de lignes stderr conservées dans l'anneau.
pub const MAX_STDERR_LINES: usize = 200;
/// Longueur maximale d'une ligne stderr conservée.
pub const MAX_STDERR_LINE_CHARS: usize = 512;

/// Buffer circulaire borné de stderr d'un process provider.
#[derive(Debug, Clone, Default)]
pub struct StderrBuffer {
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl StderrBuffer {
    fn push(&self, line: String) {
        let mut lines = crate::lock_mutex(&self.lines);
        if lines.len() >= MAX_STDERR_LINES {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    /// Lignes conservées, dans l'ordre chronologique.
    pub fn lines(&self) -> Vec<String> {
        crate::lock_mutex(&self.lines).iter().cloned().collect()
    }

    /// Contenu texte joint par des sauts de ligne.
    pub fn snapshot(&self) -> String {
        self.lines().join("\n")
    }

    pub fn len(&self) -> usize {
        crate::lock_mutex(&self.lines).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Pipes stdio utilisables par un transport JSON-RPC.
pub struct ChildPipes {
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
}

/// Tue l'arbre de processus d'un enfant : Job Object Windows ou groupe de
/// process Unix. Partagé entre les providers supervisés et les terminaux PTY.
pub struct ProcessTree {
    #[cfg(unix)]
    pgid: Option<i32>,
    #[cfg(windows)]
    job: Option<JobObject>,
}

impl ProcessTree {
    /// Unix : supervise le groupe conduit par `pid` (shell issu de `setsid`).
    #[cfg(unix)]
    pub fn from_group_leader(pid: u32) -> Self {
        Self {
            pgid: Some(pid as i32),
        }
    }

    /// Windows : attache un processus vivant (handle brut) à un nouveau Job Object.
    #[cfg(windows)]
    pub fn from_raw_handle(handle: std::os::windows::io::RawHandle) -> std::io::Result<Self> {
        let job = JobObject::create()?;
        job.assign(handle)?;
        Ok(Self { job: Some(job) })
    }

    /// Tue le processus et tous ses descendants (idempotent).
    #[allow(unsafe_code)]
    pub fn terminate(&self) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        #[cfg(unix)]
        if let Some(pgid) = self.pgid
            && pgid > 0
        {
            // SAFETY: `pgid > 0` est le pid du chef du groupe dédié à
            // l'enfant supervisé — groupe créé par `process_group(0)` au
            // spawn (`child.id()`, `spawn_with_stderr_sink_and_env`), ou
            // shell PTY passé à `from_group_leader` après `setsid`. Le
            // groupe ne peut pas contenir le process appelant (`-pgid`
            // cible le groupe dont `pgid` est le chef, pid strictement
            // positif sans débordement pour `-pgid`). Si le groupe a déjà
            // disparu, `kill` échoue en `ESRCH`, échec ignoré ici ; le
            // `ProcessTree` propriétaire est conservé tant que l'enfant
            // l'est, ce qui borne la fenêtre de réutilisation du pid.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Process provider supervisé ; stderr est capturé dans un anneau borné.
pub struct SupervisedChild {
    child: Child,
    tree: ProcessTree,
    stderr: StderrBuffer,
}

impl SupervisedChild {
    /// Spawn sans shell (`Command::new(program)`), `cwd` optionnel, stderr capturé.
    pub async fn spawn(
        program: &str,
        args: &[String],
        cwd: Option<&Path>,
    ) -> Result<(Self, ChildPipes), ProviderError> {
        Self::spawn_with_stderr_sink(program, args, cwd, None).await
    }

    /// Comme [`Self::spawn`], en transmettant aussi chaque ligne stderr au canal
    /// `stderr_sink` (diagnostic temps réel, ex. activité provider).
    pub async fn spawn_with_stderr_sink(
        program: &str,
        args: &[String],
        cwd: Option<&Path>,
        stderr_sink: Option<mpsc::UnboundedSender<String>>,
    ) -> Result<(Self, ChildPipes), ProviderError> {
        Self::spawn_with_stderr_sink_and_env(program, args, cwd, stderr_sink, &[]).await
    }

    /// Comme [`Self::spawn_with_stderr_sink`], avec variables d'environnement
    /// additionnelles pour le processus enfant (surchargeant l'héritage).
    pub async fn spawn_with_stderr_sink_and_env(
        program: &str,
        args: &[String],
        cwd: Option<&Path>,
        stderr_sink: Option<mpsc::UnboundedSender<String>>,
        extra_env: &[(String, String)],
    ) -> Result<(Self, ChildPipes), ProviderError> {
        let mut command = Command::new(program);
        command
            .args(args)
            .envs(
                extra_env
                    .iter()
                    .map(|(key, value)| (key.as_str(), value.as_str())),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        #[cfg(unix)]
        {
            command.process_group(0);
        }

        let mut child = command.spawn().map_err(|err| {
            ProviderError::Unavailable(format!("cannot spawn '{program}': {err}"))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| ProviderError::Unavailable("child stdin unavailable".to_owned()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ProviderError::Unavailable("child stdout unavailable".to_owned()))?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| ProviderError::Unavailable("child stderr unavailable".to_owned()))?;

        #[cfg(windows)]
        let tree = {
            let job = JobObject::create().map_err(|err| {
                ProviderError::Unavailable(format!("cannot create job object: {err}"))
            })?;
            let raw = child
                .raw_handle()
                .ok_or_else(|| ProviderError::Unavailable("child has no raw handle".to_owned()))?;
            job.assign(raw).map_err(|err| {
                ProviderError::Unavailable(format!("cannot assign child to job object: {err}"))
            })?;
            ProcessTree { job: Some(job) }
        };
        #[cfg(unix)]
        let tree = ProcessTree {
            pgid: child.id().map(|pid| pid as i32),
        };

        let stderr = StderrBuffer::default();
        let buffer = stderr.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr_pipe);
            let mut raw = Vec::new();
            loop {
                raw.clear();
                match reader.read_until(b'\n', &mut raw).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let lossy = String::from_utf8_lossy(&raw);
                        let line = lossy.trim_end_matches(['\r', '\n']);
                        let mut text: String = line.chars().take(MAX_STDERR_LINE_CHARS).collect();
                        if line.chars().count() > MAX_STDERR_LINE_CHARS {
                            text.push('…');
                        }
                        buffer.push(text.clone());
                        if let Some(sink) = &stderr_sink {
                            let _ = sink.send(text);
                        }
                    }
                }
            }
        });

        Ok((
            Self {
                child,
                tree,
                stderr,
            },
            ChildPipes { stdin, stdout },
        ))
    }

    pub fn stderr(&self) -> StderrBuffer {
        self.stderr.clone()
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// Attend la sortie du process direct.
    pub async fn wait(&mut self) -> Result<std::process::ExitStatus, ProviderError> {
        self.child
            .wait()
            .await
            .map_err(|err| ProviderError::Protocol(format!("wait failed: {err}")))
    }

    /// Arrêt : laisse `grace` au process pour sortir proprement, puis tue
    /// l'arbre complet (Job Object ou groupe de process) et attend.
    pub async fn shutdown(mut self, grace: Duration) -> Result<(), ProviderError> {
        let mut exited = false;
        if !grace.is_zero() {
            match tokio::time::timeout(grace, self.child.wait()).await {
                Ok(Ok(_)) => exited = true,
                Ok(Err(err)) => {
                    return Err(ProviderError::Protocol(format!("wait failed: {err}")));
                }
                Err(_) => {}
            }
        }
        if !exited {
            let _ = self.child.start_kill();
        }
        self.tree.terminate();
        let _ = self.child.wait().await;
        Ok(())
    }
}

/// Vrai si `program` est résolvable (chemin direct ou via `PATH`).
pub(crate) fn command_exists(program: &str) -> bool {
    crate::binary::find_in_path(program).is_some()
}
