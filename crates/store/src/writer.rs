use std::path::{Path, PathBuf};
use std::sync::Arc;

use rucher_core::{Effect, Event, ThreadState};
use rucher_protocol::{
    ActivityEntry, Checkpoint, CheckpointId, Project, ProjectId, QueuedTurn, RestoreId, Run, RunId,
    SubagentInfo, ThreadDetail, ThreadId, ThreadSearchResult, ThreadSummary,
};
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use tokio::sync::{Notify, mpsc, oneshot};

use crate::error::StoreError;
use crate::outbox::{self, Lane, OutboxItem, RetryOutcome};
use crate::projections::{
    self, CommitBatch, NewActivity, Projections, ThreadGitInfo, ThreadSendInfo, ThreadWorkspaceInfo,
};
use crate::schema;

/// Nombre d'événements conservés par thread dans le log.
pub const DEFAULT_EVENT_RETENTION: i64 = 500;

/// Options d'ouverture du store.
#[derive(Debug, Clone)]
pub struct StoreOptions {
    /// Derniers événements conservés par thread. `0` désactive la rétention.
    pub event_retention: i64,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self {
            event_retention: DEFAULT_EVENT_RETENTION,
        }
    }
}

type Reply<T> = oneshot::Sender<Result<T, StoreError>>;

enum Request {
    Commit {
        batch: CommitBatch,
        reply: Reply<()>,
    },
    InsertProject {
        project: Project,
        reply: Reply<()>,
    },
    FindProjectByPath {
        path: String,
        reply: Reply<Option<Project>>,
    },
    ListProjects {
        reply: Reply<Vec<Project>>,
    },
    GetProject {
        project_id: ProjectId,
        reply: Reply<Option<Project>>,
    },
    LoadProjections {
        reply: Reply<Projections>,
    },
    LoadThreadStates {
        reply: Reply<Vec<ThreadState>>,
    },
    LoadThreadDetail {
        thread_id: ThreadId,
        reply: Reply<Option<ThreadDetail>>,
    },
    GetThreadSummary {
        thread_id: ThreadId,
        reply: Reply<Option<ThreadSummary>>,
    },
    GetRun {
        thread_id: ThreadId,
        run_id: RunId,
        reply: Reply<Option<Run>>,
    },
    LoadQueue {
        thread_id: ThreadId,
        reply: Reply<Option<Vec<QueuedTurn>>>,
    },
    ListCheckpoints {
        thread_id: ThreadId,
        reply: Reply<Option<Vec<Checkpoint>>>,
    },
    ThreadWorkspaceInfo {
        thread_id: ThreadId,
        reply: Reply<Option<ThreadWorkspaceInfo>>,
    },
    ThreadGitInfo {
        thread_id: ThreadId,
        reply: Reply<Option<ThreadGitInfo>>,
    },
    ThreadSendInfo {
        thread_id: ThreadId,
        reply: Reply<Option<ThreadSendInfo>>,
    },
    CancelSubagents {
        thread_id: ThreadId,
        run_id: RunId,
        reply: Reply<Vec<SubagentInfo>>,
    },
    CompleteSubagents {
        thread_id: ThreadId,
        run_id: RunId,
        reply: Reply<Vec<SubagentInfo>>,
    },
    UpsertSubagent {
        thread_id: ThreadId,
        subagent: SubagentInfo,
        now: i64,
        reply: Reply<()>,
    },
    ListThreads {
        include_archived: bool,
        project_id: Option<ProjectId>,
        reply: Reply<Vec<ThreadSummary>>,
    },
    SearchThreads {
        query: String,
        project_id: Option<ProjectId>,
        include_archived: bool,
        limit: Option<u32>,
        reply: Reply<ThreadSearchResult>,
    },
    DeleteMeta {
        key: String,
        reply: Reply<()>,
    },
    ListActivity {
        thread_id: Option<ThreadId>,
        limit: Option<u32>,
        reply: Reply<Vec<ActivityEntry>>,
    },
    AppendActivity {
        entry: NewActivity,
        reply: Reply<ActivityEntry>,
    },
    ClaimOutbox {
        lane: Lane,
        now: i64,
        lease_ms: i64,
        reply: Reply<Option<OutboxItem>>,
    },
    AckOutbox {
        id: i64,
        reply: Reply<()>,
    },
    RetryOutbox {
        id: i64,
        now: i64,
        error: String,
        reply: Reply<RetryOutcome>,
    },
    DiscardLeasedOutbox {
        reply: Reply<usize>,
    },
    DiscardRunEffects {
        thread_id: ThreadId,
        run_id: RunId,
        reply: Reply<usize>,
    },
    DiscardRestoreEffects {
        thread_id: ThreadId,
        restore_id: RestoreId,
        reply: Reply<usize>,
    },
    SetMeta {
        key: String,
        value: String,
        reply: Reply<()>,
    },
    GetMeta {
        key: String,
        reply: Reply<Option<String>>,
    },
    DeleteCheckpoint {
        id: rucher_protocol::CheckpointId,
        reply: Reply<()>,
    },
    PurgeOutbox {
        reply: Reply<usize>,
    },
    PurgeActivity {
        max_per_thread: usize,
        reply: Reply<usize>,
    },
    #[cfg(test)]
    FailNextCommit {
        reply: Reply<()>,
    },
}

/// Poignée clonable vers l'acteur écrivain unique propriétaire de SQLite.
#[derive(Debug, Clone)]
pub struct Store {
    tx: mpsc::Sender<Request>,
    data_dir: PathBuf,
    outbox_notifier: Arc<Notify>,
}

impl Store {
    /// Ouvre (ou crée) la base avec les options par défaut.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Self::open_with_options(path, StoreOptions::default())
    }

    /// Ouvre (ou crée) la base et démarre le thread écrivain dédié.
    pub fn open_with_options(
        path: impl AsRef<Path>,
        options: StoreOptions,
    ) -> Result<Self, StoreError> {
        let path = path.as_ref().to_path_buf();
        let data_dir = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        let (request_tx, request_rx) = mpsc::channel::<Request>(256);
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<Result<(), StoreError>>(1);
        let outbox_notifier = Arc::new(Notify::new());
        let writer_notifier = Arc::clone(&outbox_notifier);

        std::thread::Builder::new()
            .name("rucher-store".to_owned())
            .spawn(move || {
                let mut conn = match schema::open_connection(&path) {
                    Ok(conn) => {
                        let _ = init_tx.send(Ok(()));
                        conn
                    }
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                run_writer(&mut conn, request_rx, &options, &writer_notifier);
            })
            .map_err(StoreError::Io)?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx: request_tx,
                data_dir,
                outbox_notifier,
            }),
            Ok(Err(err)) => Err(err),
            Err(_) => Err(StoreError::Closed),
        }
    }

    /// Répertoire de données déduit du chemin de la base (parent).
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Notifieur réveillé après chaque commit réussi portant des effets
    /// outbox : un worker en attente sur `notified()` peut réclamer sans
    /// polling. `notify_waiters` réveille tous les attenteurs enregistrés
    /// (les deux voies) sans conserver de permis : l'appelant doit
    /// enregistrer son `notified()` (via `enable()`) AVANT de réclamer.
    pub fn outbox_notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.outbox_notifier)
    }

    async fn request<T>(&self, build: impl FnOnce(Reply<T>) -> Request) -> Result<T, StoreError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(build(reply_tx))
            .await
            .map_err(|_| StoreError::Closed)?;
        reply_rx.await.map_err(|_| StoreError::Closed)?
    }

    /// Commit atomique : événements + projections + effets outbox.
    pub async fn commit(&self, batch: CommitBatch) -> Result<(), StoreError> {
        self.request(|reply| Request::Commit { batch, reply }).await
    }

    /// Insère un projet (échoue si le chemin existe déjà).
    pub async fn insert_project(&self, project: Project) -> Result<(), StoreError> {
        self.request(|reply| Request::InsertProject { project, reply })
            .await
    }

    pub async fn find_project_by_path(&self, path: String) -> Result<Option<Project>, StoreError> {
        self.request(|reply| Request::FindProjectByPath { path, reply })
            .await
    }

    /// Liste tous les projets enregistrés (ordre de création).
    pub async fn list_projects(&self) -> Result<Vec<Project>, StoreError> {
        self.request(|reply| Request::ListProjects { reply }).await
    }

    /// Retourne un projet par identifiant, sans charger tout le reste des projections.
    pub async fn get_project(&self, project_id: ProjectId) -> Result<Option<Project>, StoreError> {
        self.request(|reply| Request::GetProject { project_id, reply })
            .await
    }

    pub async fn load_projections(&self) -> Result<Projections, StoreError> {
        self.request(|reply| Request::LoadProjections { reply })
            .await
    }

    pub async fn load_thread_states(&self) -> Result<Vec<ThreadState>, StoreError> {
        self.request(|reply| Request::LoadThreadStates { reply })
            .await
    }

    pub async fn load_thread_detail(
        &self,
        thread_id: ThreadId,
    ) -> Result<Option<ThreadDetail>, StoreError> {
        self.request(|reply| Request::LoadThreadDetail { thread_id, reply })
            .await
    }

    /// Résumé d'un thread par requête SQL dédiée (sans charger le détail).
    pub async fn get_thread_summary(
        &self,
        thread_id: ThreadId,
    ) -> Result<Option<ThreadSummary>, StoreError> {
        self.request(|reply| Request::GetThreadSummary { thread_id, reply })
            .await
    }

    /// Un run précis d'un thread, par requête ciblée.
    pub async fn get_run(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<Option<Run>, StoreError> {
        self.request(|reply| Request::GetRun {
            thread_id,
            run_id,
            reply,
        })
        .await
    }

    /// File d'attente du thread (`None` si le thread n'existe pas).
    pub async fn load_queue(
        &self,
        thread_id: ThreadId,
    ) -> Result<Option<Vec<QueuedTurn>>, StoreError> {
        self.request(|reply| Request::LoadQueue { thread_id, reply })
            .await
    }

    /// Checkpoints du thread (`None` si le thread n'existe pas).
    pub async fn list_checkpoints(
        &self,
        thread_id: ThreadId,
    ) -> Result<Option<Vec<Checkpoint>>, StoreError> {
        self.request(|reply| Request::ListCheckpoints { thread_id, reply })
            .await
    }

    /// Métadonnées d'atelier (table `threads` uniquement).
    pub async fn thread_workspace_info(
        &self,
        thread_id: ThreadId,
    ) -> Result<Option<ThreadWorkspaceInfo>, StoreError> {
        self.request(|reply| Request::ThreadWorkspaceInfo { thread_id, reply })
            .await
    }

    /// Métadonnées Git (table `threads` uniquement).
    pub async fn thread_git_info(
        &self,
        thread_id: ThreadId,
    ) -> Result<Option<ThreadGitInfo>, StoreError> {
        self.request(|reply| Request::ThreadGitInfo { thread_id, reply })
            .await
    }

    /// Titre + existence d'un message utilisateur (requête ciblée).
    pub async fn thread_send_info(
        &self,
        thread_id: ThreadId,
    ) -> Result<Option<ThreadSendInfo>, StoreError> {
        self.request(|reply| Request::ThreadSendInfo { thread_id, reply })
            .await
    }

    /// Passe en `cancelled` les sous-agents encore actifs d'un run arrêté/échoué.
    pub async fn cancel_subagents(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<Vec<SubagentInfo>, StoreError> {
        self.request(|reply| Request::CancelSubagents {
            thread_id,
            run_id,
            reply,
        })
        .await
    }

    /// Passe en `completed` les sous-agents encore actifs d'un run terminé.
    pub async fn complete_subagents(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<Vec<SubagentInfo>, StoreError> {
        self.request(|reply| Request::CompleteSubagents {
            thread_id,
            run_id,
            reply,
        })
        .await
    }

    /// Enregistre ou met à jour un sous-agent délégué.
    pub async fn upsert_subagent(
        &self,
        thread_id: ThreadId,
        subagent: SubagentInfo,
        now: i64,
    ) -> Result<(), StoreError> {
        self.request(|reply| Request::UpsertSubagent {
            thread_id,
            subagent,
            now,
            reply,
        })
        .await
    }

    /// Liste les résumés de threads par requête SQL dédiée ; filtres
    /// `archived` et projet appliqués en SQL, ordre `created_at, rowid`.
    pub async fn list_threads(
        &self,
        include_archived: bool,
        project_id: Option<ProjectId>,
    ) -> Result<Vec<ThreadSummary>, StoreError> {
        self.request(|reply| Request::ListThreads {
            include_archived,
            project_id,
            reply,
        })
        .await
    }

    /// Recherche plein texte (threads, branches, projets, messages).
    pub async fn search_threads(
        &self,
        query: String,
        project_id: Option<ProjectId>,
        include_archived: bool,
        limit: Option<u32>,
    ) -> Result<ThreadSearchResult, StoreError> {
        self.request(|reply| Request::SearchThreads {
            query,
            project_id,
            include_archived,
            limit,
            reply,
        })
        .await
    }

    pub async fn list_activity(
        &self,
        thread_id: Option<ThreadId>,
        limit: Option<u32>,
    ) -> Result<Vec<ActivityEntry>, StoreError> {
        self.request(|reply| Request::ListActivity {
            thread_id,
            limit,
            reply,
        })
        .await
    }

    pub async fn append_activity(&self, entry: NewActivity) -> Result<ActivityEntry, StoreError> {
        self.request(|reply| Request::AppendActivity { entry, reply })
            .await
    }

    pub async fn claim_outbox(
        &self,
        lane: Lane,
        now: i64,
        lease_ms: i64,
    ) -> Result<Option<OutboxItem>, StoreError> {
        self.request(|reply| Request::ClaimOutbox {
            lane,
            now,
            lease_ms,
            reply,
        })
        .await
    }

    pub async fn ack_outbox(&self, id: i64) -> Result<(), StoreError> {
        self.request(|reply| Request::AckOutbox { id, reply }).await
    }

    pub async fn retry_outbox(
        &self,
        id: i64,
        now: i64,
        error: String,
    ) -> Result<RetryOutcome, StoreError> {
        self.request(|reply| Request::RetryOutbox {
            id,
            now,
            error,
            reply,
        })
        .await
    }

    pub async fn discard_leased_outbox(&self) -> Result<usize, StoreError> {
        self.request(|reply| Request::DiscardLeasedOutbox { reply })
            .await
    }

    /// Retire les effets en attente ciblant un run interrompu (jamais rejoués).
    pub async fn discard_run_effects(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<usize, StoreError> {
        self.request(|reply| Request::DiscardRunEffects {
            thread_id,
            run_id,
            reply,
        })
        .await
    }

    /// Retire les effets de restauration en attente d'une restauration
    /// interrompue par un redémarrage (jamais rejoués).
    pub async fn discard_restore_effects(
        &self,
        thread_id: ThreadId,
        restore_id: RestoreId,
    ) -> Result<usize, StoreError> {
        self.request(|reply| Request::DiscardRestoreEffects {
            thread_id,
            restore_id,
            reply,
        })
        .await
    }

    /// Stocke une valeur de métadonnées serveur (upsert).
    pub async fn set_meta(&self, key: String, value: String) -> Result<(), StoreError> {
        self.request(|reply| Request::SetMeta { key, value, reply })
            .await
    }

    /// Lit une valeur de métadonnées serveur.
    pub async fn get_meta(&self, key: String) -> Result<Option<String>, StoreError> {
        self.request(|reply| Request::GetMeta { key, reply }).await
    }

    /// Supprime une métadonnée serveur.
    pub async fn delete_meta(&self, key: String) -> Result<(), StoreError> {
        self.request(|reply| Request::DeleteMeta { key, reply })
            .await
    }

    /// Supprime une projection de checkpoint (après suppression de sa ref Git).
    pub async fn delete_checkpoint(&self, id: CheckpointId) -> Result<(), StoreError> {
        self.request(|reply| Request::DeleteCheckpoint { id, reply })
            .await
    }

    /// Purge les effets outbox acquittés ou morts.
    pub async fn purge_outbox(&self) -> Result<usize, StoreError> {
        self.request(|reply| Request::PurgeOutbox { reply }).await
    }

    /// Borne le journal d'activité : conserve les `max_per_thread` dernières
    /// entrées par thread et retourne le nombre de lignes supprimées.
    pub async fn purge_activity(&self, max_per_thread: usize) -> Result<usize, StoreError> {
        self.request(|reply| Request::PurgeActivity {
            max_per_thread,
            reply,
        })
        .await
    }

    /// Test uniquement : fait échouer le prochain commit avant toute écriture.
    #[cfg(test)]
    pub(crate) async fn fail_next_commit(&self) {
        let _ = self
            .request(|reply| Request::FailNextCommit { reply })
            .await;
    }
}

fn run_writer(
    conn: &mut Connection,
    mut rx: mpsc::Receiver<Request>,
    options: &StoreOptions,
    outbox_notifier: &Notify,
) {
    let mut fail_next_commit = false;
    while let Some(request) = rx.blocking_recv() {
        handle_request(
            conn,
            request,
            options,
            &mut fail_next_commit,
            outbox_notifier,
        );
    }
}

fn handle_request(
    conn: &mut Connection,
    request: Request,
    options: &StoreOptions,
    fail_next_commit: &mut bool,
    outbox_notifier: &Notify,
) {
    match request {
        Request::Commit { batch, reply } => {
            let has_effects = !batch.effects.is_empty();
            let result = handle_commit(conn, batch, options, fail_next_commit);
            let succeeded = result.is_ok();
            let _ = reply.send(result);
            if succeeded && has_effects {
                // Réveille TOUTES les voies enregistrées (provider + vcs) :
                // chaque worker enregistre son `notified()` avant de
                // réclamer, donc aucun réveil n'est perdu entre le claim
                // à vide et l'attente.
                outbox_notifier.notify_waiters();
            }
        }
        Request::InsertProject { project, reply } => {
            let _ = reply.send(projections::insert_project(conn, &project));
        }
        Request::FindProjectByPath { path, reply } => {
            let _ = reply.send(projections::find_project_by_path(conn, &path));
        }
        Request::ListProjects { reply } => {
            let _ = reply.send(projections::load_projects(conn));
        }
        Request::GetProject { project_id, reply } => {
            let _ = reply.send(projections::get_project(conn, project_id));
        }
        Request::LoadProjections { reply } => {
            let _ = reply.send(projections::load_projections(conn));
        }
        Request::LoadThreadStates { reply } => {
            let _ = reply.send(projections::load_thread_states(conn));
        }
        Request::LoadThreadDetail { thread_id, reply } => {
            let _ = reply.send(projections::load_thread_detail(conn, thread_id));
        }
        Request::GetThreadSummary { thread_id, reply } => {
            let _ = reply.send(projections::get_thread_summary(conn, thread_id));
        }
        Request::GetRun {
            thread_id,
            run_id,
            reply,
        } => {
            let _ = reply.send(projections::load_run(conn, thread_id, run_id));
        }
        Request::LoadQueue { thread_id, reply } => {
            let _ = reply.send(projections::load_queue(conn, thread_id));
        }
        Request::ListCheckpoints { thread_id, reply } => {
            let _ = reply.send(projections::list_checkpoints(conn, thread_id));
        }
        Request::ThreadWorkspaceInfo { thread_id, reply } => {
            let _ = reply.send(projections::thread_workspace_info(conn, thread_id));
        }
        Request::ThreadGitInfo { thread_id, reply } => {
            let _ = reply.send(projections::thread_git_info(conn, thread_id));
        }
        Request::ThreadSendInfo { thread_id, reply } => {
            let _ = reply.send(projections::thread_send_info(conn, thread_id));
        }
        Request::CancelSubagents {
            thread_id,
            run_id,
            reply,
        } => {
            let _ = reply.send(projections::cancel_subagents(conn, thread_id, run_id));
        }
        Request::CompleteSubagents {
            thread_id,
            run_id,
            reply,
        } => {
            let _ = reply.send(projections::complete_subagents(conn, thread_id, run_id));
        }
        Request::UpsertSubagent {
            thread_id,
            subagent,
            now,
            reply,
        } => {
            let _ = reply.send(projections::upsert_subagent(
                conn, thread_id, &subagent, now,
            ));
        }
        Request::ListThreads {
            include_archived,
            project_id,
            reply,
        } => {
            let _ = reply.send(projections::list_thread_summaries(
                conn,
                include_archived,
                project_id,
            ));
        }
        Request::SearchThreads {
            query,
            project_id,
            include_archived,
            limit,
            reply,
        } => {
            let _ = reply.send(projections::search_threads(
                conn,
                &query,
                project_id,
                include_archived,
                limit,
            ));
        }
        Request::DeleteMeta { key, reply } => {
            let result = conn
                .execute("DELETE FROM meta WHERE key = ?1", rusqlite::params![key])
                .map(|_| ())
                .map_err(StoreError::from);
            let _ = reply.send(result);
        }
        Request::ListActivity {
            thread_id,
            limit,
            reply,
        } => {
            let _ = reply.send(projections::load_activity(conn, thread_id, limit));
        }
        Request::AppendActivity { entry, reply } => {
            let _ = reply.send(projections::append_activity(conn, &entry));
        }
        Request::ClaimOutbox {
            lane,
            now,
            lease_ms,
            reply,
        } => {
            let _ = reply.send(outbox::claim_outbox(conn, lane, now, lease_ms));
        }
        Request::AckOutbox { id, reply } => {
            let _ = reply.send(outbox::ack_outbox(conn, id));
        }
        Request::RetryOutbox {
            id,
            now,
            error,
            reply,
        } => {
            let _ = reply.send(outbox::retry_outbox(conn, id, now, &error));
        }
        Request::DiscardLeasedOutbox { reply } => {
            let _ = reply.send(outbox::discard_leased_outbox(conn));
        }
        Request::DiscardRunEffects {
            thread_id,
            run_id,
            reply,
        } => {
            let _ = reply.send(outbox::discard_run_effects(conn, thread_id, run_id));
        }
        Request::DiscardRestoreEffects {
            thread_id,
            restore_id,
            reply,
        } => {
            let _ = reply.send(outbox::discard_restore_effects(conn, thread_id, restore_id));
        }
        Request::SetMeta { key, value, reply } => {
            let result = conn
                .execute(
                    "INSERT INTO meta (key, value) VALUES (?1, ?2) \
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    rusqlite::params![key, value],
                )
                .map(|_| ())
                .map_err(StoreError::from);
            let _ = reply.send(result);
        }
        Request::GetMeta { key, reply } => {
            let result = conn
                .query_row(
                    "SELECT value FROM meta WHERE key = ?1",
                    rusqlite::params![key],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(StoreError::from);
            let _ = reply.send(result);
        }
        Request::DeleteCheckpoint { id, reply } => {
            let result = conn
                .execute(
                    "DELETE FROM checkpoints WHERE id = ?1",
                    rusqlite::params![id.to_string()],
                )
                .map(|_| ())
                .map_err(StoreError::from);
            let _ = reply.send(result);
        }
        Request::PurgeOutbox { reply } => {
            let _ = reply.send(outbox::purge_finished(conn));
        }
        Request::PurgeActivity {
            max_per_thread,
            reply,
        } => {
            let _ = reply.send(projections::purge_activity(conn, max_per_thread));
        }
        #[cfg(test)]
        Request::FailNextCommit { reply } => {
            *fail_next_commit = true;
            let _ = reply.send(Ok(()));
        }
    }
}

fn handle_commit(
    conn: &mut Connection,
    batch: CommitBatch,
    options: &StoreOptions,
    fail_next_commit: &mut bool,
) -> Result<(), StoreError> {
    if std::mem::take(fail_next_commit) {
        return Err(StoreError::InjectedFailure);
    }

    let tx = conn.transaction()?;
    let thread_id = batch.thread_id;
    let thread_key = thread_id.to_string();
    let mut seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM events WHERE thread_id = ?1",
        rusqlite::params![thread_key],
        |row| row.get(0),
    )?;

    for event in &batch.events {
        seq += 1;
        let payload = serde_json::to_string(event)?;
        tx.execute(
            "INSERT INTO events (thread_id, seq, kind, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![thread_key, seq, event.kind(), payload, event.at()],
        )?;
        projections::apply_event(&tx, thread_id, event)?;
    }

    if !batch.effects.is_empty() {
        outbox::enqueue_effects(&tx, &batch.effects, batch.now)?;
    }

    for key in &batch.meta_deletes {
        tx.execute("DELETE FROM meta WHERE key = ?1", rusqlite::params![key])?;
    }

    if options.event_retention > 0 && !batch.events.is_empty() {
        let cutoff = seq - options.event_retention;
        if cutoff > 0 {
            tx.execute(
                "DELETE FROM events WHERE thread_id = ?1 AND seq <= ?2",
                rusqlite::params![thread_key, cutoff],
            )?;
        }
    }

    tx.commit()?;
    Ok(())
}

/// Dérive les effets d'un lot d'événements (raccourci pour les appelants).
pub fn commit_effects(events: &[Event]) -> Vec<Effect> {
    rucher_core::effects_for(events)
}
