//! Notifications serveur par webhooks (Slack, Discord, Telegram, ntfy) pour
//! les fins de runs longs et les demandes de permission.

use std::time::Duration;

use rucher_protocol::{
    Message, MessageRole, NotificationMethod, PermissionRequest, Run, RunCompleted, RunStatus,
    ThreadSummary,
};
use rucher_store::Store;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::Orchestrator;

/// Configuration de la section `[notifications]` de `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct NotificationsConfig {
    /// Notifications bureau (utilisées côté TUI, parsées ici aussi).
    pub desktop: bool,
    /// Seuil (secondes) au-delà duquel la fin d'un run est notifiée ; `0` = tous les runs.
    pub long_run_seconds: u64,
    /// Notifier les demandes de permission.
    pub notify_permission: bool,
    pub slack_url: Option<String>,
    pub discord_url: Option<String>,
    pub telegram_bot_token: Option<String>,
    pub telegram_chat_id: Option<String>,
    /// Base ntfy ; défaut `https://ntfy.sh` si un topic est présent.
    pub ntfy_url: Option<String>,
    pub ntfy_topic: Option<String>,
    /// Jeton ntfy optionnel (`Authorization: Bearer …`).
    pub ntfy_token: Option<String>,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            desktop: true,
            long_run_seconds: 30,
            notify_permission: true,
            slack_url: None,
            discord_url: None,
            telegram_bot_token: None,
            telegram_chat_id: None,
            ntfy_url: None,
            ntfy_topic: None,
            ntfy_token: None,
        }
    }
}

/// Wrapper de désérialisation : seule la section `[notifications]` est lue,
/// les autres sections du fichier sont ignorées par serde.
#[derive(Debug, Default, serde::Deserialize)]
struct FileConfig {
    #[serde(default)]
    notifications: NotificationsConfig,
}

impl NotificationsConfig {
    /// Parse la section `[notifications]` d'un `config.toml` complet.
    pub fn from_toml_str(source: &str) -> Result<Self, String> {
        let parsed: FileConfig = toml::from_str(source).map_err(|err| err.to_string())?;
        Ok(parsed.notifications)
    }

    /// Vrai si au moins un webhook est configuré.
    pub fn has_webhooks(&self) -> bool {
        non_empty(&self.slack_url)
            || non_empty(&self.discord_url)
            || (non_empty(&self.telegram_bot_token) && non_empty(&self.telegram_chat_id))
            || non_empty(&self.ntfy_topic)
    }
}

fn non_empty(value: &Option<String>) -> bool {
    value
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
}

fn non_empty_str(value: &str) -> bool {
    !value.trim().is_empty()
}

/// Durée d'un run en millisecondes : `finished_at - started_at`, avec repli
/// sur `created_at` pour le début et sur `now_ms` pour la fin.
pub(crate) fn run_duration_ms(run: &Run, now_ms: i64) -> i64 {
    let end = run.finished_at.unwrap_or(now_ms);
    let start = run.started_at.unwrap_or(run.created_at);
    (end - start).max(0)
}

/// Vrai si la fin d'un run doit être notifiée : run terminal et durée au
/// moins égale au seuil (`0` = toujours notifier).
pub(crate) fn should_notify_run(
    long_run_seconds: u64,
    duration_ms: i64,
    status: RunStatus,
) -> bool {
    if !status.is_terminal() {
        return false;
    }
    if long_run_seconds == 0 {
        return true;
    }
    i128::from(duration_ms.max(0)) >= i128::from(long_run_seconds).saturating_mul(1_000)
}

fn format_duration_ms(duration_ms: i64) -> String {
    let total_seconds = u64::try_from(duration_ms.max(0) / 1_000).unwrap_or(0);
    if total_seconds < 60 {
        format!("{total_seconds} s")
    } else {
        let minutes = total_seconds / 60;
        let seconds = total_seconds % 60;
        if seconds == 0 {
            format!("{minutes} min")
        } else {
            format!("{minutes} min {seconds} s")
        }
    }
}

fn run_status_label(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Queued => "en attente",
        RunStatus::Running => "en cours",
        RunStatus::WaitingPermission => "en attente de permission",
        RunStatus::Completed => "terminé",
        RunStatus::Failed => "échoué",
        RunStatus::Cancelled => "annulé",
        RunStatus::Interrupted => "interrompu",
    }
}

/// Tronque à `max` caractères (frontières unicode respectées).
fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Extrait une ligne : retours à la ligne remplacés par des espaces, extrémités
/// rognées, tronquée à 200 caractères.
fn single_line_excerpt(text: &str, max: usize) -> String {
    let flattened: String = text
        .chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .collect();
    truncate_chars(flattened.trim(), max)
}

fn thread_title(summary: &ThreadSummary) -> String {
    if non_empty_str(&summary.title) {
        summary.title.trim().to_owned()
    } else {
        summary.id.to_string()
    }
}

/// Message texte pour la fin d'un run.
pub(crate) fn format_run_message(
    thread: &ThreadSummary,
    run: &Run,
    message: Option<&Message>,
) -> String {
    let duration = format_duration_ms(run_duration_ms(run, crate::now_ms()));
    let mut text = format!(
        "Rucher — run terminé : « {} » ({}, {})",
        thread_title(thread),
        run_status_label(run.status),
        duration,
    );
    if let Some(message) = message
        && message.role == MessageRole::Assistant
    {
        let excerpt = single_line_excerpt(&message.content, 200);
        if !excerpt.is_empty() {
            text.push('\n');
            text.push_str(&excerpt);
        }
    }
    if run.status == RunStatus::Failed
        && let Some(error) = run.error.as_deref()
    {
        let excerpt = single_line_excerpt(error, 200);
        if !excerpt.is_empty() {
            text.push_str("\nErreur : ");
            text.push_str(&excerpt);
        }
    }
    text
}

/// Message texte pour une demande de permission.
pub(crate) fn format_permission_message(
    thread_title: &str,
    permission: &PermissionRequest,
) -> String {
    let title = if non_empty_str(thread_title) {
        thread_title.trim()
    } else {
        // Titre inconnu : repli sur l'identifiant du thread dans le formatage ci-dessous.
        ""
    };
    let mut text = if title.is_empty() {
        format!(
            "Rucher — permission requise : {} dans « {} »",
            permission.tool.trim(),
            permission.thread_id
        )
    } else {
        format!(
            "Rucher — permission requise : {} dans « {} »",
            permission.tool.trim(),
            title
        )
    };
    let detail = single_line_excerpt(&permission.detail, 200);
    if !detail.is_empty() {
        text.push('\n');
        text.push_str(&detail);
    }
    text
}

/// Payload Slack : `{ "text": message }`.
pub(crate) fn slack_payload(message: &str) -> Value {
    json!({ "text": message })
}

/// Payload Discord : `{ "content": message }`.
pub(crate) fn discord_payload(message: &str) -> Value {
    json!({ "content": message })
}

/// Payload Telegram : `{ "chat_id": …, "text": message }`.
pub(crate) fn telegram_payload(chat_id: &str, message: &str) -> Value {
    json!({ "chat_id": chat_id, "text": message })
}

/// URL de l'API Telegram `sendMessage` pour un jeton de bot donné. Le jeton
/// ne doit jamais être journalisé.
pub(crate) fn telegram_url(bot_token: &str) -> String {
    format!(
        "https://api.telegram.org/bot{}/sendMessage",
        bot_token.trim()
    )
}

/// URL complète ntfy : `{base}/{topic}`, base par défaut `https://ntfy.sh`.
pub(crate) fn ntfy_url(base: Option<&str>, topic: &str) -> String {
    let base = match base {
        Some(base) if non_empty_str(base) => base.trim().trim_end_matches('/'),
        _ => "https://ntfy.sh",
    };
    let topic = topic.trim().trim_matches('/');
    format!("{base}/{topic}")
}

/// Résultat d'envoi : `Err(Some(code))` pour un statut HTTP d'échec,
/// `Err(None)` pour une erreur de transport (sans jamais exposer l'URL).
type SendOutcome = Result<(), Option<u16>>;

async fn check_response(response: reqwest::Response) -> SendOutcome {
    let status = response.status();
    if status.is_success() {
        Ok(())
    } else {
        Err(Some(status.as_u16()))
    }
}

async fn send_slack(client: &reqwest::Client, url: &str, message: &str) -> SendOutcome {
    let response = client
        .post(url.trim())
        .json(&slack_payload(message))
        .send()
        .await
        .map_err(|_| None)?;
    check_response(response).await
}

async fn send_discord(client: &reqwest::Client, url: &str, message: &str) -> SendOutcome {
    let response = client
        .post(url.trim())
        .json(&discord_payload(message))
        .send()
        .await
        .map_err(|_| None)?;
    check_response(response).await
}

async fn send_telegram(
    client: &reqwest::Client,
    bot_token: &str,
    chat_id: &str,
    message: &str,
) -> SendOutcome {
    let response = client
        .post(telegram_url(bot_token))
        .json(&telegram_payload(chat_id.trim(), message))
        .send()
        .await
        .map_err(|_| None)?;
    check_response(response).await
}

async fn send_ntfy(
    client: &reqwest::Client,
    config: &NotificationsConfig,
    message: &str,
) -> SendOutcome {
    let Some(topic) = config.ntfy_topic.as_deref() else {
        return Ok(());
    };
    let url = ntfy_url(config.ntfy_url.as_deref(), topic);
    let mut request = client
        .post(&url)
        .header("Title", "Rucher")
        .header("Priority", "default")
        .body(message.to_owned());
    if let Some(token) = config.ntfy_token.as_deref()
        && non_empty_str(token)
    {
        request = request.header("Authorization", format!("Bearer {}", token.trim()));
    }
    let response = request.send().await.map_err(|_| None)?;
    check_response(response).await
}

fn log_send_failure(kind: &str, outcome: &SendOutcome) {
    // Ne jamais journaliser l'URL ni le jeton : seul le type de webhook et,
    // le cas échéant, le code de statut HTTP sont loggés.
    match outcome {
        Err(Some(status)) => {
            tracing::warn!(webhook = kind, status, "échec de l'envoi du webhook");
        }
        Err(None) => {
            tracing::warn!(webhook = kind, "échec de l'envoi du webhook");
        }
        Ok(()) => {}
    }
}

/// Envoie un message vers chaque webhook configuré, dans des tâches séparées
/// pour ne pas bloquer la boucle de dispatch.
fn dispatch_message(client: reqwest::Client, config: NotificationsConfig, message: String) {
    if non_empty(&config.slack_url) {
        let Some(url) = config.slack_url.clone() else {
            return;
        };
        let client = client.clone();
        let message = message.clone();
        tokio::spawn(async move {
            let outcome = send_slack(&client, &url, &message).await;
            log_send_failure("slack", &outcome);
        });
    }
    if non_empty(&config.discord_url) {
        let Some(url) = config.discord_url.clone() else {
            return;
        };
        let client = client.clone();
        let message = message.clone();
        tokio::spawn(async move {
            let outcome = send_discord(&client, &url, &message).await;
            log_send_failure("discord", &outcome);
        });
    }
    if non_empty(&config.telegram_bot_token) && non_empty(&config.telegram_chat_id) {
        let (Some(token), Some(chat_id)) = (
            config.telegram_bot_token.clone(),
            config.telegram_chat_id.clone(),
        ) else {
            return;
        };
        let client = client.clone();
        let message = message.clone();
        tokio::spawn(async move {
            let outcome = send_telegram(&client, &token, &chat_id, &message).await;
            log_send_failure("telegram", &outcome);
        });
    }
    if non_empty(&config.ntfy_topic) {
        let client = client.clone();
        let config = config.clone();
        let message = message.clone();
        tokio::spawn(async move {
            let outcome = send_ntfy(&client, &config, &message).await;
            log_send_failure("ntfy", &outcome);
        });
    }
}

/// Lance la tâche de dispatch des webhooks : abonnée aux notifications de
/// l'orchestrateur, elle notifie les fins de runs longs et les demandes de
/// permission. Retourne `None` si aucun webhook n'est configuré.
pub fn spawn_webhook_dispatcher(
    orchestrator: Orchestrator,
    store: Store,
    config: NotificationsConfig,
) -> Option<tokio::task::JoinHandle<()>> {
    if !config.has_webhooks() {
        return None;
    }
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
    {
        Ok(client) => client,
        Err(_) => {
            tracing::warn!("webhooks : création du client HTTP impossible");
            return None;
        }
    };
    let mut rx = orchestrator.subscribe();
    Some(tokio::spawn(async move {
        loop {
            let notification = match rx.recv().await {
                Ok(notification) => notification,
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(skipped, "webhooks : notifications perdues (retard)");
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            };
            match notification.method {
                NotificationMethod::RunCompleted => {
                    let payload: RunCompleted = match notification.params_as() {
                        Ok(payload) => payload,
                        Err(_) => {
                            tracing::warn!("webhooks : notification run.completed illisible");
                            continue;
                        }
                    };
                    let duration = run_duration_ms(&payload.run, crate::now_ms());
                    if !should_notify_run(config.long_run_seconds, duration, payload.run.status) {
                        continue;
                    }
                    let message =
                        format_run_message(&payload.thread, &payload.run, payload.message.as_ref());
                    dispatch_message(client.clone(), config.clone(), message);
                }
                NotificationMethod::PermissionRequested => {
                    if !config.notify_permission {
                        continue;
                    }
                    let permission: PermissionRequest = match notification.params_as() {
                        Ok(permission) => permission,
                        Err(_) => {
                            tracing::warn!(
                                "webhooks : notification permission.requested illisible"
                            );
                            continue;
                        }
                    };
                    let thread_title = match store.load_thread_detail(permission.thread_id).await {
                        Ok(Some(detail)) => detail.summary.title,
                        _ => permission.thread_id.to_string(),
                    };
                    let message = format_permission_message(&thread_title, &permission);
                    dispatch_message(client.clone(), config.clone(), message);
                }
                _ => {}
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rucher_protocol::{
        MessageId, PermissionId, ProjectId, RunId, RuntimeMode, ThreadId, ThreadStatus,
    };

    fn thread_summary(title: &str) -> ThreadSummary {
        ThreadSummary {
            id: ThreadId::new(),
            project_id: ProjectId::new(),
            title: title.to_owned(),
            provider_id: "fake".to_owned(),
            model_id: "fake-fast".to_owned(),
            model_variant: None,
            agent_id: None,
            runtime_mode: RuntimeMode::Auto,
            status: ThreadStatus::Idle,
            worktree: None,
            active_run: None,
            pinned: false,
            settled: false,
            snoozed_until: None,
            unread: false,
            archived: false,
            last_read_at: None,
            total_usage: None,
            pending_restore: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn run(
        status: RunStatus,
        created_at: i64,
        started_at: Option<i64>,
        finished_at: Option<i64>,
        error: Option<&str>,
    ) -> Run {
        Run {
            id: RunId::new(),
            thread_id: ThreadId::new(),
            status,
            error: error.map(ToOwned::to_owned),
            usage: None,
            diff_stats: None,
            created_at,
            started_at,
            finished_at,
        }
    }

    fn assistant_message(content: &str) -> Message {
        Message {
            id: MessageId::new(),
            thread_id: ThreadId::new(),
            run_id: None,
            role: MessageRole::Assistant,
            content: content.to_owned(),
            usage: None,
            attachments: Vec::new(),
            created_at: 0,
        }
    }

    fn permission(tool: &str, detail: &str) -> PermissionRequest {
        PermissionRequest {
            id: PermissionId::new(),
            thread_id: ThreadId::new(),
            run_id: RunId::new(),
            tool: tool.to_owned(),
            detail: detail.to_owned(),
            risk: None,
            created_at: 0,
        }
    }

    #[test]
    fn default_config_values() {
        let config = NotificationsConfig::default();
        assert!(config.desktop);
        assert_eq!(config.long_run_seconds, 30);
        assert!(config.notify_permission);
        assert_eq!(config.slack_url, None);
        assert_eq!(config.discord_url, None);
        assert_eq!(config.telegram_bot_token, None);
        assert_eq!(config.telegram_chat_id, None);
        assert_eq!(config.ntfy_url, None);
        assert_eq!(config.ntfy_topic, None);
        assert_eq!(config.ntfy_token, None);
        assert!(!config.has_webhooks());
    }

    #[test]
    fn parse_partial_notifications_ignores_other_sections() {
        let source = "\
[server]\nhost = \"127.0.0.1\"\nport = 7878\n\n\
[providers.fake]\nenabled = true\n\n\
[notifications]\nslack_url = \"https://hooks.slack.com/services/xxx\"\n";
        let config = NotificationsConfig::from_toml_str(source).unwrap();
        assert!(config.desktop);
        assert_eq!(config.long_run_seconds, 30);
        assert!(config.notify_permission);
        assert_eq!(
            config.slack_url.as_deref(),
            Some("https://hooks.slack.com/services/xxx")
        );
        assert_eq!(config.discord_url, None);
        assert!(config.has_webhooks());
    }

    #[test]
    fn parse_complete_notifications() {
        let source = "\
[notifications]\ndesktop = false\nlong_run_seconds = 0\nnotify_permission = false\n\
slack_url = \"https://slack.example/hook\"\ndiscord_url = \"https://discord.example/hook\"\n\
telegram_bot_token = \"123:abc\"\ntelegram_chat_id = \"42\"\n\
ntfy_url = \"https://ntfy.example/\"\nntfy_topic = \"rucher-alerts\"\nntfy_token = \"tk_secret\"\n";
        let config = NotificationsConfig::from_toml_str(source).unwrap();
        assert!(!config.desktop);
        assert_eq!(config.long_run_seconds, 0);
        assert!(!config.notify_permission);
        assert_eq!(
            config.slack_url.as_deref(),
            Some("https://slack.example/hook")
        );
        assert_eq!(
            config.discord_url.as_deref(),
            Some("https://discord.example/hook")
        );
        assert_eq!(config.telegram_bot_token.as_deref(), Some("123:abc"));
        assert_eq!(config.telegram_chat_id.as_deref(), Some("42"));
        assert_eq!(config.ntfy_url.as_deref(), Some("https://ntfy.example/"));
        assert_eq!(config.ntfy_topic.as_deref(), Some("rucher-alerts"));
        assert_eq!(config.ntfy_token.as_deref(), Some("tk_secret"));
        assert!(config.has_webhooks());
    }

    #[test]
    fn parse_without_notifications_section_uses_defaults() {
        let config = NotificationsConfig::from_toml_str("[server]\nport = 7878\n").unwrap();
        assert_eq!(config, NotificationsConfig::default());
        let empty = NotificationsConfig::from_toml_str("").unwrap();
        assert_eq!(empty, NotificationsConfig::default());
    }

    #[test]
    fn parse_invalid_toml_is_an_error() {
        assert!(NotificationsConfig::from_toml_str("[notifications\n").is_err());
    }

    #[test]
    fn has_webhooks_cases() {
        let mut config = NotificationsConfig::default();
        assert!(!config.has_webhooks());

        config.slack_url = Some(String::new());
        assert!(!config.has_webhooks());
        config.slack_url = Some("  ".to_owned());
        assert!(!config.has_webhooks());
        config.slack_url = Some("https://slack.example/hook".to_owned());
        assert!(config.has_webhooks());
        config.slack_url = None;

        config.discord_url = Some("https://discord.example/hook".to_owned());
        assert!(config.has_webhooks());
        config.discord_url = None;

        // Telegram exige le jeton ET le chat_id.
        config.telegram_bot_token = Some("123:abc".to_owned());
        assert!(!config.has_webhooks());
        config.telegram_chat_id = Some("42".to_owned());
        assert!(config.has_webhooks());
        config.telegram_bot_token = None;
        assert!(!config.has_webhooks());
        config.telegram_chat_id = None;

        // ntfy exige un topic (l'URL seule ne suffit pas).
        config.ntfy_url = Some("https://ntfy.example".to_owned());
        assert!(!config.has_webhooks());
        config.ntfy_topic = Some("rucher-alerts".to_owned());
        assert!(config.has_webhooks());
    }

    #[test]
    fn format_run_message_completed_with_excerpt() {
        let thread = thread_summary("Corriger le parseur");
        let run = run(RunStatus::Completed, 0, Some(1_000), Some(46_000), None);
        let message = assistant_message("C'est corrigé.\nDeuxième ligne.");
        let text = format_run_message(&thread, &run, Some(&message));
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some("Rucher — run terminé : « Corriger le parseur » (terminé, 45 s)")
        );
        assert_eq!(lines.next(), Some("C'est corrigé. Deuxième ligne."));
    }

    #[test]
    fn format_run_message_failed_includes_error() {
        let thread = thread_summary("Corriger le parseur");
        let run = run(
            RunStatus::Failed,
            0,
            Some(0),
            Some(90_000),
            Some("boom\npanique"),
        );
        let text = format_run_message(&thread, &run, None);
        assert!(text.contains("(échoué, 1 min 30 s)"), "{text}");
        assert!(text.contains("Erreur : boom panique"), "{text}");
    }

    #[test]
    fn format_run_message_truncates_excerpt_to_200_chars() {
        let thread = thread_summary("Titre");
        let run = run(RunStatus::Completed, 0, Some(0), Some(60_000), None);
        let long = "a".repeat(250);
        let message = assistant_message(&long);
        let text = format_run_message(&thread, &run, Some(&message));
        assert!(text.contains(&"a".repeat(200)), "{text}");
        assert!(!text.contains(&"a".repeat(201)), "{text}");
    }

    #[test]
    fn format_run_message_ignores_non_assistant_message() {
        let thread = thread_summary("Titre");
        let run = run(RunStatus::Completed, 0, Some(0), Some(60_000), None);
        let mut message = assistant_message("extrait");
        message.role = MessageRole::User;
        let text = format_run_message(&thread, &run, Some(&message));
        assert!(!text.contains("extrait"), "{text}");
    }

    #[test]
    fn format_run_message_falls_back_to_thread_id_without_title() {
        let thread = thread_summary("");
        let run = run(RunStatus::Completed, 0, Some(0), Some(5_000), None);
        let text = format_run_message(&thread, &run, None);
        assert!(text.contains(&thread.id.to_string()), "{text}");
    }

    #[test]
    fn format_permission_message_includes_tool_title_and_detail() {
        let permission = permission("shell", "cargo test -p rucher-server");
        let text = format_permission_message("Corriger le parseur", &permission);
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some("Rucher — permission requise : shell dans « Corriger le parseur »")
        );
        assert_eq!(lines.next(), Some("cargo test -p rucher-server"));
    }

    #[test]
    fn format_permission_message_truncates_detail_and_falls_back_to_id() {
        let permission = permission("fs_write", &"b".repeat(250));
        let text = format_permission_message("", &permission);
        assert!(text.contains(&permission.thread_id.to_string()), "{text}");
        assert!(text.contains(&"b".repeat(200)), "{text}");
        assert!(!text.contains(&"b".repeat(201)), "{text}");
    }

    #[test]
    fn run_duration_fallbacks() {
        // started_at absent → created_at ; finished_at absent → now_ms fourni.
        let running = run(RunStatus::Running, 10_000, None, None, None);
        assert_eq!(run_duration_ms(&running, 70_000), 60_000);
        // finished_at présent prime sur now_ms.
        let completed = run(RunStatus::Completed, 0, Some(2_000), Some(12_000), None);
        assert_eq!(run_duration_ms(&completed, 999_000), 10_000);
        // Durée négative bornée à 0.
        let backwards = run(RunStatus::Completed, 0, Some(5_000), Some(1_000), None);
        assert_eq!(run_duration_ms(&backwards, 0), 0);
    }

    #[test]
    fn should_notify_run_threshold() {
        // Seuil 0 : tous les runs terminaux, même instantanés.
        assert!(should_notify_run(0, 0, RunStatus::Completed));
        assert!(should_notify_run(0, 1, RunStatus::Failed));
        // Seuil > 0 : durée au moins égale au seuil.
        assert!(!should_notify_run(30, 29_999, RunStatus::Completed));
        assert!(should_notify_run(30, 30_000, RunStatus::Completed));
        assert!(should_notify_run(30, 31_000, RunStatus::Cancelled));
        // Runs non terminaux : jamais.
        assert!(!should_notify_run(0, 999_999, RunStatus::Running));
        assert!(!should_notify_run(0, 999_999, RunStatus::WaitingPermission));
        assert!(!should_notify_run(30, 999_999, RunStatus::Queued));
    }

    #[test]
    fn webhook_payloads() {
        assert_eq!(slack_payload("bonjour"), json!({ "text": "bonjour" }));
        assert_eq!(discord_payload("bonjour"), json!({ "content": "bonjour" }));
        assert_eq!(
            telegram_payload("42", "bonjour"),
            json!({ "chat_id": "42", "text": "bonjour" })
        );
        assert_eq!(
            telegram_url("123:abc"),
            "https://api.telegram.org/bot123:abc/sendMessage"
        );
    }

    #[test]
    fn ntfy_url_cases() {
        assert_eq!(ntfy_url(None, "rucher"), "https://ntfy.sh/rucher");
        assert_eq!(ntfy_url(Some(""), "rucher"), "https://ntfy.sh/rucher");
        assert_eq!(
            ntfy_url(Some("https://ntfy.example/"), "rucher"),
            "https://ntfy.example/rucher"
        );
        assert_eq!(
            ntfy_url(Some("https://ntfy.example"), "rucher"),
            "https://ntfy.example/rucher"
        );
    }

    #[tokio::test]
    async fn slack_post_reaches_local_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel::<String>();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let mut received = Vec::new();
            loop {
                let n = socket.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&received).into_owned();
                if let Some((headers, body)) = text.split_once("\r\n\r\n") {
                    let content_length: usize = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.trim()
                                .eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if body.len() >= content_length {
                        break;
                    }
                }
            }
            let request = String::from_utf8_lossy(&received).into_owned();
            let _ = tx.send(request);
            let _ = socket
                .write_all(
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
        });

        let url = format!("http://{addr}/hook");
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let outcome = tokio::time::timeout(
            Duration::from_secs(5),
            send_slack(&client, &url, "Rucher — run terminé"),
        )
        .await
        .expect("envoi webhook dans les délais");
        assert_eq!(outcome, Ok(()));

        let request = tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .expect("requête reçue dans les délais")
            .unwrap();
        assert!(request.starts_with("POST /hook"), "{request}");
        assert!(request.contains("\"text\""), "{request}");
        assert!(request.contains("run terminé"), "{request}");
        let _ = server.await;
    }
}
