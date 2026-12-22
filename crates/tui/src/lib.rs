//! TUI terminal (ratatui/crossterm) : navigation threads, transcript streaming,
//! composer multi-ligne, permissions, diff et activité.

use std::collections::HashMap;
use std::time::Duration;

mod markdown;
mod pty;
use pty::PtySession;

use crossterm::event::{Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use futures_util::StreamExt;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use rucher_client::Client;
use rucher_protocol::{
    ActivityEntry, ActivityListResult, DeltaKind, DiffSummary, FileDiff, Method, ModelInfo,
    Notification, NotificationMethod, PermissionDecision, PermissionRequest, PermissionResolved,
    PermissionRespondParams, Project, ProviderInfo, ProviderListResult, RunCompleted, RunDelta,
    RunStarted, RuntimeMode, ThreadCreateParams, ThreadDetail, ThreadListResult, ThreadStatus,
    ThreadSummary,
};
use serde_json::{Value, json};
use tokio::sync::broadcast;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overlay {
    None,
    Help,
    NewThread,
    Permission,
    Diff,
    Activity,
    Commit,
}

struct NewThreadState {
    project: usize,
    provider: usize,
    model: usize,
    worktree: bool,
    field: usize,
}

impl Default for NewThreadState {
    fn default() -> Self {
        Self {
            project: 0,
            provider: 0,
            model: 0,
            worktree: false,
            field: 1,
        }
    }
}

/// État de l'application TUI (sans I/O pour le rendu).
pub struct App {
    providers: Vec<ProviderInfo>,
    projects: Vec<Project>,
    threads: Vec<ThreadSummary>,
    detail: Option<ThreadDetail>,
    activity: Vec<ActivityEntry>,
    diff: Option<DiffSummary>,
    selected: usize,
    streaming: HashMap<rucher_protocol::RunId, String>,
    thinking: HashMap<rucher_protocol::RunId, String>,
    pending_permission: Option<PermissionRequest>,
    overlay: Overlay,
    overlay_scroll: u16,
    new_thread: NewThreadState,
    commit_message: String,
    composer: String,
    pty: Option<PtySession>,
    pty_active: bool,
    status: String,
    connected: bool,
    quit: bool,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> Self {
        Self {
            providers: Vec::new(),
            projects: Vec::new(),
            threads: Vec::new(),
            detail: None,
            activity: Vec::new(),
            diff: None,
            selected: 0,
            streaming: HashMap::new(),
            thinking: HashMap::new(),
            pending_permission: None,
            overlay: Overlay::None,
            overlay_scroll: 0,
            new_thread: NewThreadState::default(),
            commit_message: String::new(),
            composer: String::new(),
            pty: None,
            pty_active: false,
            status: "Prêt".to_owned(),
            connected: true,
            quit: false,
        }
    }

    fn selected_thread(&self) -> Option<ThreadSummary> {
        self.threads.get(self.selected).cloned()
    }

    fn models_for_provider(&self) -> Vec<ModelInfo> {
        self.providers
            .get(self.new_thread.provider)
            .map(|provider| provider.capabilities.models.clone())
            .unwrap_or_default()
    }

    async fn reload(&mut self, client: &Client) {
        match fetch_snapshot(client).await {
            Ok((providers, projects, threads)) => {
                self.providers = providers;
                self.projects = projects;
                self.threads = threads;
                if self.selected >= self.threads.len() {
                    self.selected = self.threads.len().saturating_sub(1);
                }
                if let Some(thread) = self.selected_thread() {
                    self.load_thread(client, thread.id).await;
                } else {
                    self.detail = None;
                }
                self.connected = true;
            }
            Err(err) => {
                self.connected = false;
                self.status = format!("Erreur chargement: {err}");
            }
        }
    }

    async fn load_thread(&mut self, client: &Client, thread_id: rucher_protocol::ThreadId) {
        match client
            .call(Method::ThreadGet, Some(json!({ "threadId": thread_id })))
            .await
        {
            Ok(value) => match serde_json::from_value::<ThreadDetail>(value) {
                Ok(detail) => {
                    self.pending_permission = detail.pending_permissions.first().cloned();
                    self.detail = Some(detail);
                    if self.pending_permission.is_some()
                        && matches!(self.overlay, Overlay::None | Overlay::Permission)
                    {
                        self.overlay = Overlay::Permission;
                    }
                }
                Err(err) => self.status = format!("Thread invalide: {err}"),
            },
            Err(err) => self.status = format!("thread.get échoué: {err}"),
        }
    }
}

async fn fetch_json<T: serde::de::DeserializeOwned>(
    client: &Client,
    method: Method,
    params: Option<Value>,
) -> Result<T, String> {
    let value = client
        .call(method, params)
        .await
        .map_err(|err| err.to_string())?;
    serde_json::from_value(value).map_err(|err| err.to_string())
}

async fn fetch_snapshot(
    client: &Client,
) -> Result<(Vec<ProviderInfo>, Vec<Project>, Vec<ThreadSummary>), String> {
    let providers: ProviderListResult = fetch_json(client, Method::ProviderList, None).await?;
    let projects: rucher_protocol::ProjectListResult =
        fetch_json(client, Method::ProjectList, None).await?;
    let threads: ThreadListResult = fetch_json(client, Method::ThreadList, Some(json!({}))).await?;
    Ok((providers.providers, projects.projects, threads.threads))
}

/// Lance la TUI connectée à un serveur (bloque jusqu'à Ctrl+C).
pub async fn run_attach(addr: &str, token: &str) -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::connect(addr, token).await?;
    client.initialize().await?;
    let mut app = App::new();
    app.reload(&client).await;

    let reconnect_client = client.clone();
    tokio::spawn(async move {
        let mut state = reconnect_client.connection_state();
        loop {
            while !*state.borrow() {
                tokio::time::sleep(Duration::from_millis(800)).await;
                if reconnect_client.reconnect().await.is_ok()
                    && reconnect_client.initialize().await.is_ok()
                {
                    break;
                }
            }
            if state.changed().await.is_err() {
                break;
            }
        }
    });

    let mut terminal = ratatui::init();
    let result: Result<(), Box<dyn std::error::Error>> = async {
        let mut notifications = client.subscribe();
        let mut events = EventStream::new();
        loop {
            terminal.draw(|frame| draw(frame, &app))?;
            if app.quit {
                break Ok(());
            }
            tokio::select! {
                maybe = events.next() => {
                    if let Some(Ok(Event::Key(key))) = maybe
                        && key.kind == KeyEventKind::Press
                    {
                        handle_key(&mut app, key, &client).await;
                    }
                }
                notif = notifications.recv() => {
                    match notif {
                        Ok(notification) => handle_notification(&mut app, &client, notification).await,
                        Err(broadcast::error::RecvError::Lagged(_)) => app.reload(&client).await,
                        Err(broadcast::error::RecvError::Closed) => {}
                    }
                }
                () = tokio::time::sleep(Duration::from_millis(120)) => {
                    if let Some(pty) = app.pty.as_mut() {
                        if app.pty_active
                            && let Ok(size) = terminal.size()
                        {
                            pty.resize(
                                size.height.saturating_sub(5).max(1),
                                size.width.saturating_sub(4).max(1),
                            );
                        }
                        pty.pump();
                    }
                    let connected = client.is_connected();
                    if connected != app.connected {
                        app.connected = connected;
                        if connected {
                            app.status = "Reconnecté".to_owned();
                            let _ = client.initialize().await;
                            app.reload(&client).await;
                        } else {
                            app.status = "Déconnecté — reconnexion en cours…".to_owned();
                        }
                    }
                }
            }
        }
    }
    .await;
    ratatui::restore();
    result
}

async fn handle_key(app: &mut App, key: KeyEvent, client: &Client) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if ctrl && key.code == KeyCode::Char('c') {
        app.quit = true;
        return;
    }
    if ctrl && key.code == KeyCode::Char('t') {
        toggle_pty(app);
        return;
    }
    if app.pty_active {
        let bytes = key_to_pty_bytes(&key);
        if let Some(pty) = app.pty.as_mut() {
            pty.write_bytes(&bytes);
        }
        return;
    }
    match app.overlay {
        Overlay::Help | Overlay::Diff | Overlay::Activity => match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                app.overlay = Overlay::None;
                app.overlay_scroll = 0;
            }
            KeyCode::Up => app.overlay_scroll = app.overlay_scroll.saturating_sub(1),
            KeyCode::Down => app.overlay_scroll = app.overlay_scroll.saturating_add(1),
            KeyCode::PageUp => app.overlay_scroll = app.overlay_scroll.saturating_sub(10),
            KeyCode::PageDown => app.overlay_scroll = app.overlay_scroll.saturating_add(10),
            _ => {}
        },
        Overlay::Permission => {
            let Some(permission) = app.pending_permission.clone() else {
                app.overlay = Overlay::None;
                return;
            };
            let decision = match key.code {
                KeyCode::Char('o') | KeyCode::Enter => Some(PermissionDecision::AllowOnce),
                KeyCode::Char('s') => Some(PermissionDecision::AllowSession),
                KeyCode::Char('r') | KeyCode::Esc => Some(PermissionDecision::Deny),
                _ => None,
            };
            if let Some(decision) = decision {
                let params = PermissionRespondParams {
                    thread_id: permission.thread_id,
                    permission_id: permission.id,
                    decision,
                };
                match client
                    .call(
                        Method::PermissionRespond,
                        Some(serde_json::to_value(&params).unwrap()),
                    )
                    .await
                {
                    Ok(_) => {
                        app.overlay = Overlay::None;
                        app.pending_permission = None;
                        app.load_thread(client, permission.thread_id).await;
                    }
                    Err(err) => app.status = format!("Réponse permission échouée: {err}"),
                }
            }
            return;
        }
        Overlay::Commit => {
            match key.code {
                KeyCode::Esc => app.overlay = Overlay::None,
                KeyCode::Backspace => {
                    app.commit_message.pop();
                }
                KeyCode::Enter => {
                    let message = app.commit_message.trim().to_owned();
                    if message.is_empty() {
                        app.status = "Message de commit vide".to_owned();
                    } else if let Some(thread) = app.selected_thread() {
                        match client
                            .call(
                                Method::ThreadCommit,
                                Some(json!({ "threadId": thread.id, "message": message })),
                            )
                            .await
                        {
                            Ok(value) => {
                                app.status = format!(
                                    "Commit {} sur {}",
                                    value["commit"].as_str().unwrap_or("?"),
                                    value["branch"].as_str().unwrap_or("?")
                                );
                                app.commit_message.clear();
                                app.overlay = Overlay::None;
                            }
                            Err(err) => app.status = format!("Commit échoué: {err}"),
                        }
                    }
                }
                KeyCode::Char(ch) if !ctrl => app.commit_message.push(ch),
                _ => {}
            }
            return;
        }
        Overlay::NewThread => {
            handle_new_thread_key(app, key, client).await;
            return;
        }
        Overlay::None => {}
    }

    if ctrl && key.code == KeyCode::Char('n') {
        if app.projects.is_empty() || app.providers.is_empty() {
            app.status = "Ajoutez un projet et un provider d'abord".to_owned();
        } else {
            app.new_thread = NewThreadState::default();
            app.overlay = Overlay::NewThread;
        }
        return;
    }

    match key.code {
        KeyCode::Char('?') => app.overlay = Overlay::Help,
        KeyCode::Char('c') => {
            if app.selected_thread().is_some() {
                app.overlay = Overlay::Commit;
            } else {
                app.status = "Aucun thread sélectionné".to_owned();
            }
        }
        KeyCode::Char('p') => {
            if let Some(thread) = app.selected_thread() {
                match client
                    .call(Method::ThreadPush, Some(json!({ "threadId": thread.id })))
                    .await
                {
                    Ok(value) => {
                        app.status = format!(
                            "Poussé sur {}/{}",
                            value["remote"].as_str().unwrap_or("origin"),
                            value["branch"].as_str().unwrap_or("?")
                        );
                    }
                    Err(err) => app.status = format!("Push échoué: {err}"),
                }
            }
        }
        KeyCode::Char('P') => {
            if let Some(thread) = app.selected_thread() {
                match client
                    .call(Method::ThreadPr, Some(json!({ "threadId": thread.id })))
                    .await
                {
                    Ok(value) => {
                        app.status = format!("PR créée : {}", value["url"].as_str().unwrap_or("?"));
                    }
                    Err(err) => app.status = format!("PR échouée: {err}"),
                }
            }
        }
        KeyCode::Char('d') => {
            if let Some(thread) = app.selected_thread() {
                match client
                    .call(Method::ThreadDiff, Some(json!({ "threadId": thread.id })))
                    .await
                {
                    Ok(value) => match serde_json::from_value::<DiffSummary>(value) {
                        Ok(diff) => {
                            app.diff = Some(diff);
                            app.overlay = Overlay::Diff;
                        }
                        Err(err) => app.status = format!("Diff invalide: {err}"),
                    },
                    Err(err) => app.status = format!("Diff indisponible: {err}"),
                }
            }
        }
        KeyCode::Char('a') => {
            if let Some(thread) = app.selected_thread() {
                match client
                    .call(Method::ActivityList, Some(json!({ "threadId": thread.id })))
                    .await
                {
                    Ok(value) => match serde_json::from_value::<ActivityListResult>(value) {
                        Ok(list) => {
                            app.activity = list.entries;
                            app.overlay = Overlay::Activity;
                        }
                        Err(err) => app.status = format!("Activité invalide: {err}"),
                    },
                    Err(err) => app.status = format!("Activité indisponible: {err}"),
                }
            }
        }
        KeyCode::Up => {
            if app.selected > 0 {
                app.selected -= 1;
                if let Some(thread) = app.selected_thread() {
                    app.load_thread(client, thread.id).await;
                }
            }
        }
        KeyCode::Down => {
            if app.selected + 1 < app.threads.len() {
                app.selected += 1;
                if let Some(thread) = app.selected_thread() {
                    app.load_thread(client, thread.id).await;
                }
            }
        }
        KeyCode::Enter => {
            if alt {
                app.composer.push('\n');
            } else {
                let content = std::mem::take(&mut app.composer);
                if content.trim().is_empty() {
                    return;
                }
                let Some(thread) = app.selected_thread() else {
                    app.composer = content;
                    app.status = "Aucun thread sélectionné".to_owned();
                    return;
                };
                match client
                    .call(
                        Method::ThreadSend,
                        Some(json!({ "threadId": thread.id, "content": content })),
                    )
                    .await
                {
                    Ok(value) => {
                        let queued = value["queued"].as_bool().unwrap_or(false);
                        app.status = if queued {
                            "Message mis en file".to_owned()
                        } else {
                            "Message envoyé".to_owned()
                        };
                    }
                    Err(err) => {
                        app.composer = content;
                        app.status = format!("Envoi échoué: {err}");
                    }
                }
            }
        }
        KeyCode::Char('j') if ctrl => app.composer.push('\n'),
        KeyCode::Char(ch) => {
            if !ctrl {
                app.composer.push(ch);
            }
        }
        KeyCode::Backspace => {
            app.composer.pop();
        }
        KeyCode::Esc => app.status.clear(),
        _ => {}
    }
}

fn toggle_pty(app: &mut App) {
    if app.pty_active {
        app.pty_active = false;
        app.status = "Terminal PTY en arrière-plan (Ctrl+T rouvrir)".to_owned();
        return;
    }
    if app.pty.is_none() {
        let cwd = app
            .detail
            .as_ref()
            .and_then(|detail| detail.summary.worktree.as_ref())
            .map(|worktree| std::path::PathBuf::from(&worktree.path))
            .or_else(|| {
                app.selected_thread().and_then(|thread| {
                    app.projects
                        .iter()
                        .find(|project| project.id == thread.project_id)
                        .map(|project| std::path::PathBuf::from(&project.path))
                })
            });
        match PtySession::spawn(cwd.as_deref(), 24, 80) {
            Ok(session) => app.pty = Some(session),
            Err(err) => {
                app.status = format!("PTY indisponible: {err}");
                return;
            }
        }
    }
    app.pty_active = true;
    app.overlay = Overlay::None;
    app.status = "Terminal PTY local — Ctrl+T revenir à la TUI".to_owned();
}

fn key_to_pty_bytes(key: &KeyEvent) -> Vec<u8> {
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && let KeyCode::Char(ch) = key.code
    {
        let upper = ch.to_ascii_uppercase();
        if upper.is_ascii_alphabetic() {
            return vec![(upper as u8) - 0x40];
        }
    }
    match key.code {
        KeyCode::Char(ch) => ch.to_string().into_bytes(),
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Tab => b"\t".to_vec(),
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => b"\x1b[A".to_vec(),
        KeyCode::Down => b"\x1b[B".to_vec(),
        KeyCode::Right => b"\x1b[C".to_vec(),
        KeyCode::Left => b"\x1b[D".to_vec(),
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        _ => Vec::new(),
    }
}

async fn handle_new_thread_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Tab => app.new_thread.field = (app.new_thread.field + 1) % 4,
        KeyCode::BackTab => app.new_thread.field = (app.new_thread.field + 3) % 4,
        KeyCode::Up => app.new_thread.field = (app.new_thread.field + 3) % 4,
        KeyCode::Down => app.new_thread.field = (app.new_thread.field + 1) % 4,
        KeyCode::Left | KeyCode::Right => {
            let delta: isize = if key.code == KeyCode::Right { 1 } else { -1 };
            match app.new_thread.field {
                0 => {
                    let count = app.projects.len().max(1) as isize;
                    app.new_thread.project =
                        ((app.new_thread.project as isize + delta).rem_euclid(count)) as usize;
                }
                1 => {
                    let count = app.providers.len().max(1) as isize;
                    app.new_thread.provider =
                        ((app.new_thread.provider as isize + delta).rem_euclid(count)) as usize;
                    app.new_thread.model = 0;
                }
                2 => {
                    let count = app.models_for_provider().len().max(1) as isize;
                    app.new_thread.model =
                        ((app.new_thread.model as isize + delta).rem_euclid(count)) as usize;
                }
                _ => app.new_thread.worktree = !app.new_thread.worktree,
            }
        }
        KeyCode::Char('w') => app.new_thread.worktree = !app.new_thread.worktree,
        KeyCode::Enter => {
            let Some(project) = app.projects.get(app.new_thread.project).cloned() else {
                app.status = "Aucun projet".to_owned();
                return;
            };
            let Some(provider) = app.providers.get(app.new_thread.provider).cloned() else {
                app.status = "Aucun provider".to_owned();
                return;
            };
            if !provider.available {
                app.status = format!("Provider {} indisponible", provider.id);
                return;
            }
            let models = app.models_for_provider();
            let model_id = models
                .get(app.new_thread.model)
                .map(|model| model.id.clone())
                .unwrap_or_else(|| provider.id.clone());
            let params = ThreadCreateParams {
                project_id: project.id,
                title: Some(format!("Thread {}", app.threads.len() + 1)),
                provider_id: provider.id,
                model_id,
                runtime_mode: RuntimeMode::Auto,
                use_worktree: app.new_thread.worktree,
            };
            match client
                .call(
                    Method::ThreadCreate,
                    Some(serde_json::to_value(&params).unwrap()),
                )
                .await
            {
                Ok(value) => match serde_json::from_value::<ThreadDetail>(value) {
                    Ok(detail) => {
                        app.threads.push(detail.summary.clone());
                        app.selected = app.threads.len() - 1;
                        app.detail = Some(detail);
                        app.activity.clear();
                        app.overlay = Overlay::None;
                        app.status = "Thread créé".to_owned();
                    }
                    Err(err) => app.status = format!("Réponse invalide: {err}"),
                },
                Err(err) => app.status = format!("Création échouée: {err}"),
            }
        }
        _ => {}
    }
}

async fn handle_notification(app: &mut App, client: &Client, notification: Notification) {
    match notification.method {
        NotificationMethod::ThreadUpdated => {
            if let Ok(summary) = notification.params_as::<ThreadSummary>() {
                upsert_thread(app, summary.clone());
                if let Some(detail) = &mut app.detail
                    && detail.summary.id == summary.id
                {
                    detail.summary = summary;
                }
            }
        }
        NotificationMethod::RunStarted => {
            if let Ok(payload) = notification.params_as::<RunStarted>() {
                upsert_thread(app, payload.thread.clone());
                if app
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.id == payload.thread.id)
                {
                    app.load_thread(client, payload.thread.id).await;
                }
            }
        }
        NotificationMethod::RunDelta => {
            if let Ok(delta) = notification.params_as::<RunDelta>() {
                match delta.kind {
                    DeltaKind::Text => app
                        .streaming
                        .entry(delta.run_id)
                        .or_default()
                        .push_str(&delta.delta),
                    DeltaKind::Thinking => app
                        .thinking
                        .entry(delta.run_id)
                        .or_default()
                        .push_str(&delta.delta),
                }
            }
        }
        NotificationMethod::RunCompleted => {
            if let Ok(payload) = notification.params_as::<RunCompleted>() {
                upsert_thread(app, payload.thread.clone());
                app.streaming.remove(&payload.run.id);
                app.thinking.remove(&payload.run.id);
                if app
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.id == payload.thread.id)
                {
                    app.load_thread(client, payload.thread.id).await;
                }
            }
        }
        NotificationMethod::PermissionRequested => {
            if let Ok(permission) = notification.params_as::<PermissionRequest>()
                && app
                    .selected_thread()
                    .is_some_and(|thread| thread.id == permission.thread_id)
            {
                app.pending_permission = Some(permission);
                app.overlay = Overlay::Permission;
            }
        }
        NotificationMethod::PermissionResolved => {
            if let Ok(payload) = notification.params_as::<PermissionResolved>() {
                if app
                    .pending_permission
                    .as_ref()
                    .is_some_and(|permission| permission.id == payload.permission_id)
                {
                    app.pending_permission = None;
                    if app.overlay == Overlay::Permission {
                        app.overlay = Overlay::None;
                    }
                }
                if app
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.id == payload.thread_id)
                {
                    app.load_thread(client, payload.thread_id).await;
                }
            }
        }
        NotificationMethod::ActivityAppended => {
            if let Ok(entry) = notification.params_as::<ActivityEntry>()
                && entry.thread_id == app.selected_thread().map(|thread| thread.id)
            {
                app.activity.push(entry);
            }
        }
        NotificationMethod::ServerStopping => {
            app.status = "Serveur en cours d'arrêt…".to_owned();
        }
        NotificationMethod::Unknown(_) => {}
    }
}

fn upsert_thread(app: &mut App, summary: ThreadSummary) {
    if let Some(existing) = app
        .threads
        .iter_mut()
        .find(|thread| thread.id == summary.id)
    {
        *existing = summary;
    } else {
        app.threads.push(summary);
    }
}

fn draw(frame: &mut Frame, app: &App) {
    let area = frame.area();
    if area.width < 48 || area.height < 12 {
        frame.render_widget(Paragraph::new("Fenêtre trop petite"), area);
        return;
    }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(5),
            Constraint::Length(1),
            Constraint::Length(3),
        ])
        .split(area);
    if app.pty_active
        && let Some(pty) = &app.pty
    {
        frame.render_widget(
            Paragraph::new(pty.render_lines())
                .block(Block::bordered().title(" Terminal PTY local (Ctrl+T revenir) ")),
            chunks[0],
        );
        frame.render_widget(Paragraph::new(app.status.clone()), chunks[1]);
        frame.render_widget(
            Paragraph::new("Terminal PTY actif — les touches vont au shell ; Ctrl+T revenir, Ctrl+C quitter Rucher.")
                .block(Block::bordered().title(" Terminal PTY ")),
            chunks[2],
        );
        return;
    }
    let main = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(30), Constraint::Percentage(70)])
        .split(chunks[0]);

    // Sidebar
    let mut sidebar: Vec<Line> = Vec::new();
    for (index, thread) in app.threads.iter().enumerate() {
        let marker = if index == app.selected { "> " } else { "  " };
        let badge = match thread.status {
            ThreadStatus::Running => "[run]",
            ThreadStatus::WaitingPermission => "[perm]",
            ThreadStatus::Idle => "[idle]",
        };
        let style = if index == app.selected {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        sidebar.push(Line::from(Span::styled(
            format!("{marker}{badge} {}", thread.title),
            style,
        )));
    }
    if sidebar.is_empty() {
        sidebar.push(Line::from("Aucun thread (Ctrl+N)"));
    }
    frame.render_widget(
        Paragraph::new(sidebar).block(Block::bordered().title("Threads")),
        main[0],
    );

    // Transcript
    let mut transcript: Vec<Line> = Vec::new();
    if let Some(detail) = &app.detail {
        for message in &detail.messages {
            let (label, color) = match message.role {
                rucher_protocol::MessageRole::User => ("Vous", Color::Cyan),
                rucher_protocol::MessageRole::Assistant => ("Assistant", Color::Green),
                rucher_protocol::MessageRole::System => ("Système", Color::Gray),
            };
            transcript.push(Line::from(Span::styled(
                format!("{label}:"),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            )));
            transcript.extend(markdown::render_markdown(&message.content));
        }
        for run in &detail.runs {
            if let Some(text) = app.streaming.get(&run.id)
                && !text.is_empty()
            {
                transcript.push(Line::from(Span::styled(
                    "Assistant (streaming):",
                    Style::default()
                        .fg(Color::LightGreen)
                        .add_modifier(Modifier::BOLD),
                )));
                transcript.extend(markdown::render_markdown(text));
            }
            if let Some(thought) = app.thinking.get(&run.id)
                && !thought.is_empty()
            {
                transcript.push(Line::from(Span::styled(
                    format!("Réflexion: {}", thought.lines().next().unwrap_or("")),
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::ITALIC),
                )));
            }
            if let Some(error) = &run.error {
                transcript.push(Line::from(Span::styled(
                    format!("Run échoué: {error}"),
                    Style::default().fg(Color::Red),
                )));
            }
        }
    } else {
        transcript.push(Line::from(
            "Aucun thread sélectionné. Ctrl+N pour créer, ? pour l'aide.",
        ));
    }
    let title = app
        .detail
        .as_ref()
        .map(|detail| format!(" {} ", detail.summary.title))
        .unwrap_or_else(|| " Transcript ".to_owned());
    frame.render_widget(
        Paragraph::new(transcript)
            .block(Block::bordered().title(title))
            .wrap(Wrap { trim: false }),
        main[1],
    );

    // Status bar
    let status = format!(
        "{} | {} | ? aide · Ctrl+N nouveau · d diff · a activité · c commit · p push · P PR · Ctrl+C quitter",
        if app.connected {
            "● connecté"
        } else {
            "○ déconnecté"
        },
        app.status
    );
    frame.render_widget(Paragraph::new(status), chunks[1]);

    // Composer
    frame.render_widget(
        Paragraph::new(app.composer.clone())
            .block(
                Block::bordered()
                    .title("Message (Entrée envoyer, Ctrl+J/Alt+Entrée nouvelle ligne)"),
            )
            .wrap(Wrap { trim: false }),
        chunks[2],
    );

    if app.overlay != Overlay::None {
        draw_overlay(frame, app);
    }
}

fn draw_overlay(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let popup = Rect {
        x: area.x + area.width / 10,
        y: area.y + area.height / 10,
        width: area.width.saturating_sub(area.width / 5).max(1),
        height: area.height.saturating_sub(area.height / 5).max(1),
    };
    frame.render_widget(Clear, popup);
    let (title, content): (&str, String) = match app.overlay {
        Overlay::Help => (
            " Aide ",
            [
                "Navigation",
                "  ↑/↓        sélectionner un thread",
                "  Entrée     envoyer le message",
                "  Ctrl+J / Alt+Entrée  nouvelle ligne",
                "  Ctrl+N     nouveau thread",
                "  Ctrl+T     terminal PTY local (ouvrir / revenir)",
                "  d          diff du worktree",
                "  a          activité du thread",
                "  c          committer toutes les modifications (message)",
                "  p          git push -u origin <branche>",
                "  P          créer une PR via gh (--fill)",
                "  ?          cette aide",
                "  Échap      fermer / effacer le statut",
                "  Ctrl+C     quitter",
                "",
                "Permissions : o/Entrée autoriser une fois, s toujours (session), r/Échap refuser.",
            ]
            .join("\n"),
        ),
        Overlay::Permission => match &app.pending_permission {
            Some(permission) => (
                " Permission requise ",
                format!(
                    "Thread : {}\nOutil  : {}\nDétail : {}\nRisque : {}\n\n[o] Autoriser une fois   [s] Toujours (session)   [r] Refuser",
                    permission.thread_id,
                    permission.tool,
                    permission.detail,
                    permission.risk.as_deref().unwrap_or("n/a")
                ),
            ),
            None => (" Permission ", "Aucune permission en attente".to_owned()),
        },
        Overlay::Commit => (
            " Commit ",
            format!(
                "Message de commit pour « {} » :\n\n{}▌\n\nEntrée valider · Échap annuler",
                app.detail
                    .as_ref()
                    .map(|detail| detail.summary.title.as_str())
                    .unwrap_or("thread"),
                app.commit_message
            ),
        ),
        Overlay::Diff => (
            " Diff ",
            match &app.diff {
                Some(diff) => format_diff(diff),
                None => "Aucun diff".to_owned(),
            },
        ),
        Overlay::Activity => (
            " Activité ",
            if app.activity.is_empty() {
                "Aucune activité".to_owned()
            } else {
                app.activity
                    .iter()
                    .map(|entry| format!("[{:?}] {}", entry.kind, entry.message))
                    .collect::<Vec<_>>()
                    .join("\n")
            },
        ),
        Overlay::NewThread => {
            let project = app
                .projects
                .get(app.new_thread.project)
                .map(|project| project.name.clone())
                .unwrap_or_else(|| "—".to_owned());
            let provider = app
                .providers
                .get(app.new_thread.provider)
                .map(|provider| provider.id.clone())
                .unwrap_or_else(|| "—".to_owned());
            let models = app.models_for_provider();
            let model = models
                .get(app.new_thread.model)
                .map(|model| model.id.clone())
                .unwrap_or_else(|| "defaut".to_owned());
            let marker = |field: usize| {
                if app.new_thread.field == field {
                    ">"
                } else {
                    " "
                }
            };
            (
                " Nouveau thread ",
                format!(
                    "{} Projet   : {}\n{} Provider : {}\n{} Modèle   : {}\n{} Worktree : {}\n\nTab/↑↓ champ · ←→ valeur · w worktree · Entrée créer · Échap annuler",
                    marker(0),
                    project,
                    marker(1),
                    provider,
                    marker(2),
                    model,
                    marker(3),
                    if app.new_thread.worktree {
                        "oui"
                    } else {
                        "non"
                    }
                ),
            )
        }
        Overlay::None => ("", String::new()),
    };
    frame.render_widget(
        Paragraph::new(content)
            .block(Block::bordered().title(title))
            .wrap(Wrap { trim: false })
            .scroll((app.overlay_scroll, 0)),
        popup,
    );
}

fn format_diff(diff: &DiffSummary) -> String {
    if diff.files.is_empty() {
        return "Aucune modification".to_owned();
    }
    let mut out = format!(
        "{} fichier(s), +{} / -{}\n\n",
        diff.files.len(),
        diff.total_additions,
        diff.total_deletions
    );
    for file in &diff.files {
        out.push_str(&format_file_diff(file));
    }
    out
}

fn format_file_diff(file: &FileDiff) -> String {
    let mut out = format!(
        "{} [{:?}] +{} -{}{}\n",
        file.path,
        file.status,
        file.additions,
        file.deletions,
        if file.truncated { " (tronqué)" } else { "" }
    );
    if file.binary {
        out.push_str("  (binaire)\n");
    } else if let Some(patch) = &file.patch {
        for line in patch.lines().take(40) {
            out.push_str(&format!("  {line}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_main_layout_and_overlays_without_panic() {
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut app = App::new();
        terminal.draw(|frame| draw(frame, &app)).unwrap();
        for overlay in [
            Overlay::Help,
            Overlay::NewThread,
            Overlay::Permission,
            Overlay::Diff,
            Overlay::Activity,
            Overlay::Commit,
        ] {
            app.overlay = overlay;
            terminal.draw(|frame| draw(frame, &app)).unwrap();
        }
        // Très petite taille : pas de panic.
        let mut tiny = Terminal::new(TestBackend::new(20, 5)).unwrap();
        tiny.draw(|frame| draw(frame, &app)).unwrap();
    }
}
