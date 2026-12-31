//! Export d'un thread en Markdown ou JSON (`thread.export`).

use rucher_protocol::{
    ActivityEntry, ActivityKind, ExportFormat, MessageAttachment, MessageRole, PlanEntryStatus,
    Project, RunStatus, ThreadDetail, ThreadExportResult,
};

use crate::now_ms;

/// Export complet d'un thread, avec nom de fichier dérivé du titre.
pub fn export_thread(
    detail: &ThreadDetail,
    project: Option<&Project>,
    activity: &[ActivityEntry],
    format: ExportFormat,
) -> ThreadExportResult {
    let ext = match format {
        ExportFormat::Markdown => "md",
        ExportFormat::Json => "json",
    };
    let filename = format!(
        "{}.{}",
        export_slug(&detail.summary.title, &detail.summary.id.to_string()),
        ext
    );
    let content = match format {
        ExportFormat::Markdown => export_markdown(detail, project, activity),
        ExportFormat::Json => export_json(detail, project, activity),
    };
    ThreadExportResult {
        format,
        filename,
        content,
    }
}

/// Slug de fichier depuis le titre : minuscules ASCII alphanumériques et
/// tirets, max 60 caractères ; repli `thread-<8 premiers caractères de l'id>`.
fn export_slug(title: &str, thread_id: &str) -> String {
    let mut slug = String::new();
    let mut last_was_dash = true; // évite un tiret initial
    for ch in title.chars() {
        let lowered = ch.to_ascii_lowercase();
        if lowered.is_ascii_alphanumeric() {
            slug.push(lowered);
            last_was_dash = false;
        } else if !last_was_dash {
            slug.push('-');
            last_was_dash = true;
        }
        if slug.chars().count() >= 60 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        let short: String = thread_id.chars().take(8).collect();
        format!("thread-{short}")
    } else {
        slug.to_owned()
    }
}

/// Convertit une époque en millisecondes UTC en date lisible
/// `AAAA-MM-JJ HH:MM:SS UTC` sans dépendance externe.
fn format_epoch_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    let (hour, minute, second) = (day_secs / 3600, (day_secs % 3600) / 60, day_secs % 60);
    // Algorithme civil depuis les jours (Howard Hinnant), époque 1970-01-01.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

fn role_label(role: MessageRole) -> &'static str {
    match role {
        MessageRole::User => "Utilisateur",
        MessageRole::Assistant => "Assistant",
        MessageRole::System => "Système",
    }
}

fn run_status_label(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Queued => "en file",
        RunStatus::Running => "en cours",
        RunStatus::WaitingPermission => "en attente de permission",
        RunStatus::Completed => "terminé",
        RunStatus::Failed => "échoué",
        RunStatus::Cancelled => "annulé",
        RunStatus::Interrupted => "interrompu",
    }
}

fn activity_kind_label(kind: ActivityKind) -> &'static str {
    match kind {
        ActivityKind::Info => "info",
        ActivityKind::ProviderStderr => "provider(stderr)",
        ActivityKind::Effect => "effet",
        ActivityKind::Checkpoint => "checkpoint",
        ActivityKind::Git => "git",
        ActivityKind::Permission => "permission",
        ActivityKind::Tool => "outil",
        ActivityKind::Error => "erreur",
    }
}

fn attachment_summary(attachment: &MessageAttachment) -> String {
    match attachment {
        MessageAttachment::File { path, label } => match label {
            Some(label) => format!("fichier : {path} ({label})"),
            None => format!("fichier : {path}"),
        },
        MessageAttachment::Quote {
            path,
            start_line,
            end_line,
            comment,
            ..
        } => match comment {
            Some(comment) => format!("citation : {path}:{start_line}-{end_line} ({comment})"),
            None => format!("citation : {path}:{start_line}-{end_line}"),
        },
        MessageAttachment::Thread { thread_id, title } => {
            format!("thread : {title} ({thread_id})")
        }
        MessageAttachment::Model {
            provider_id,
            model_id,
        } => format!("modèle : {provider_id}/{model_id}"),
        MessageAttachment::Project {
            project_id,
            name,
            path,
        } => format!("projet : {name} ({path}, {project_id})"),
        MessageAttachment::PullRequest { reference } => format!("pull request : {reference}"),
        MessageAttachment::Image {
            mime_type,
            label,
            size,
            ..
        } => format!(
            "image : {} ({mime_type}, {size} octets)",
            label.as_deref().unwrap_or("image")
        ),
    }
}

fn short_id(id: &str) -> String {
    id.chars().take(8).collect()
}

fn export_markdown(
    detail: &ThreadDetail,
    project: Option<&Project>,
    activity: &[ActivityEntry],
) -> String {
    let summary = &detail.summary;
    let mut out = String::new();
    out.push_str(&format!("# {}\n\n", summary.title));
    out.push_str("## Métadonnées\n\n");
    out.push_str(&format!("- Identifiant : `{}`\n", summary.id));
    match project {
        Some(project) => {
            out.push_str(&format!("- Projet : {} ({})\n", project.name, project.path));
        }
        None => out.push_str("- Projet : (inconnu)\n"),
    }
    out.push_str(&format!(
        "- Provider / modèle{variant} : {}/{}\n",
        summary.provider_id,
        summary.model_id,
        variant = summary
            .model_variant
            .as_deref()
            .map(|variant| format!(" ({variant})"))
            .unwrap_or_default()
    ));
    if let Some(agent_id) = &summary.agent_id {
        out.push_str(&format!("- Agent : {agent_id}\n"));
    }
    out.push_str(&format!("- Mode : {:?}\n", summary.runtime_mode));
    match &summary.worktree {
        Some(worktree) => {
            out.push_str(&format!(
                "- Worktree : {} (branche {})\n",
                worktree.path, worktree.branch
            ));
        }
        None => out.push_str("- Worktree : aucun\n"),
    }
    out.push_str(&format!("- Statut : {:?}\n", summary.status));
    out.push_str(&format!(
        "- Créé le : {}\n",
        format_epoch_ms(summary.created_at)
    ));
    out.push_str(&format!(
        "- Mis à jour le : {}\n",
        format_epoch_ms(summary.updated_at)
    ));
    out.push('\n');

    if !detail.runs.is_empty() {
        out.push_str("## Runs\n\n");
        out.push_str("| Run | Statut | Durée | Tokens | Erreur |\n");
        out.push_str("| --- | --- | --- | --- | --- |\n");
        for run in &detail.runs {
            let duration = match (run.started_at, run.finished_at) {
                (Some(start), Some(finish)) => {
                    let secs = (finish - start).max(0) / 1000;
                    format!("{secs}s")
                }
                _ => "—".to_owned(),
            };
            let tokens = match run.usage {
                Some(usage) => format!("{}", usage.input_tokens + usage.output_tokens),
                None => "—".to_owned(),
            };
            let error = run.error.as_deref().unwrap_or("—").replace('|', "\\|");
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                short_id(&run.id.to_string()),
                run_status_label(run.status),
                duration,
                tokens,
                error
            ));
        }
        out.push('\n');
    }

    if !detail.plan.is_empty() {
        out.push_str("## Plan\n\n");
        for entry in &detail.plan {
            let mark = match entry.status {
                PlanEntryStatus::Completed => "x",
                PlanEntryStatus::InProgress => "~",
                PlanEntryStatus::Pending => " ",
            };
            match &entry.priority {
                Some(priority) => {
                    out.push_str(&format!("- [{mark}] {} ({priority})\n", entry.content));
                }
                None => out.push_str(&format!("- [{mark}] {}\n", entry.content)),
            }
        }
        out.push('\n');
    }

    out.push_str("## Messages\n\n");
    if detail.messages.is_empty() {
        out.push_str("_(aucun message)_\n\n");
    }
    for message in &detail.messages {
        out.push_str(&format!(
            "### {} — {}\n\n",
            role_label(message.role),
            format_epoch_ms(message.created_at)
        ));
        out.push_str(&message.content);
        out.push_str("\n\n");
        if !message.attachments.is_empty() {
            out.push_str("Pièces jointes :\n\n");
            for attachment in &message.attachments {
                out.push_str(&format!("- {}\n", attachment_summary(attachment)));
            }
            out.push('\n');
        }
    }

    if !detail.subagents.is_empty() {
        out.push_str("## Sous-agents\n\n");
        for subagent in &detail.subagents {
            out.push_str(&format!(
                "- {} ({}) : {:?}",
                subagent.name, subagent.id, subagent.status
            ));
            if let Some(summary_text) = &subagent.summary {
                out.push_str(&format!(" — {summary_text}"));
            }
            out.push('\n');
        }
        out.push('\n');
    }

    if !detail.checkpoints.is_empty() {
        out.push_str("## Checkpoints\n\n");
        for checkpoint in &detail.checkpoints {
            out.push_str(&format!(
                "- {} — commit `{}` ({})\n",
                format_epoch_ms(checkpoint.created_at),
                checkpoint.commit,
                checkpoint.git_ref
            ));
        }
        out.push('\n');
    }

    if !activity.is_empty() {
        out.push_str("## Activité\n\n");
        for entry in activity {
            out.push_str(&format!(
                "- {} [{}] {}\n",
                format_epoch_ms(entry.created_at),
                activity_kind_label(entry.kind),
                entry.message
            ));
        }
        out.push('\n');
    }

    out
}

fn export_json(
    detail: &ThreadDetail,
    project: Option<&Project>,
    activity: &[ActivityEntry],
) -> String {
    let value = serde_json::json!({
        "exportedAt": now_ms(),
        "project": project,
        "thread": detail,
        "activity": activity,
    });
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rucher_protocol::{
        ActivityKind, Checkpoint, CheckpointId, Message, MessageId, MessageRole, PlanEntry,
        PlanEntryStatus, ProjectId, ProviderCommand, Run, RunId, RunStatus, RuntimeMode, ThreadId,
        ThreadStatus, ThreadSummary, Usage, WorktreeInfo,
    };

    fn detail() -> ThreadDetail {
        let thread_id = ThreadId::new();
        let run_id = RunId::new();
        ThreadDetail {
            summary: ThreadSummary {
                id: thread_id,
                project_id: ProjectId::new(),
                title: "Corriger le parseur !".to_owned(),
                provider_id: "fake".to_owned(),
                model_id: "fake-fast".to_owned(),
                model_variant: Some("high".to_owned()),
                agent_id: None,
                runtime_mode: RuntimeMode::Auto,
                status: ThreadStatus::Idle,
                worktree: Some(WorktreeInfo {
                    path: "/worktrees/demo".to_owned(),
                    branch: "rucher/demo".to_owned(),
                }),
                active_run: None,
                pinned: false,
                settled: false,
                snoozed_until: None,
                unread: false,
                archived: false,
                last_read_at: None,
                total_usage: None,
                pending_restore: None,
                created_at: 1_700_000_000_000,
                updated_at: 1_700_000_060_000,
            },
            messages: vec![
                Message {
                    id: MessageId::new(),
                    thread_id,
                    run_id: Some(run_id),
                    role: MessageRole::User,
                    content: "Corrige le parseur".to_owned(),
                    usage: None,
                    attachments: vec![MessageAttachment::File {
                        path: "src/lib.rs".to_owned(),
                        label: None,
                    }],
                    created_at: 1_700_000_001_000,
                },
                Message {
                    id: MessageId::new(),
                    thread_id,
                    run_id: Some(run_id),
                    role: MessageRole::Assistant,
                    content: "C'est corrigé.".to_owned(),
                    usage: Some(Usage {
                        input_tokens: 10,
                        output_tokens: 5,
                    }),
                    attachments: Vec::new(),
                    created_at: 1_700_000_005_000,
                },
            ],
            runs: vec![Run {
                id: run_id,
                thread_id,
                status: RunStatus::Completed,
                error: None,
                usage: Some(Usage {
                    input_tokens: 10,
                    output_tokens: 5,
                }),
                diff_stats: None,
                created_at: 1_700_000_001_000,
                started_at: Some(1_700_000_001_000),
                finished_at: Some(1_700_000_005_000),
            }],
            pending_permissions: Vec::new(),
            checkpoints: vec![Checkpoint {
                id: CheckpointId::new(),
                thread_id,
                run_id,
                git_ref: "refs/rucher/checkpoints/demo/run".to_owned(),
                commit: "abc123".to_owned(),
                created_at: 1_700_000_005_000,
            }],
            queue: Vec::new(),
            subagents: Vec::new(),
            plan: vec![
                PlanEntry {
                    content: "Analyser".to_owned(),
                    status: PlanEntryStatus::Completed,
                    priority: None,
                },
                PlanEntry {
                    content: "Corriger".to_owned(),
                    status: PlanEntryStatus::InProgress,
                    priority: Some("high".to_owned()),
                },
                PlanEntry {
                    content: "Tester".to_owned(),
                    status: PlanEntryStatus::Pending,
                    priority: None,
                },
            ],
            available_commands: vec![ProviderCommand {
                name: "help".to_owned(),
                description: "Aide".to_owned(),
                input_hint: None,
            }],
        }
    }

    fn project() -> Project {
        Project {
            id: ProjectId::new(),
            name: "demo".to_owned(),
            path: "/repos/demo".to_owned(),
            created_at: 1_700_000_000_000,
            is_git: true,
        }
    }

    #[test]
    fn markdown_export_contains_title_messages_plan_and_slug() {
        let detail = detail();
        let activity = vec![ActivityEntry {
            id: 1,
            thread_id: Some(detail.summary.id),
            run_id: None,
            kind: ActivityKind::Info,
            message: "démarré".to_owned(),
            created_at: 1_700_000_001_000,
        }];
        let result = export_thread(&detail, Some(&project()), &activity, ExportFormat::Markdown);
        assert!(result.content.starts_with("# Corriger le parseur !"));
        assert!(result.content.contains("Corrige le parseur"));
        assert!(result.content.contains("C'est corrigé."));
        assert!(result.content.contains("- [x] Analyser"));
        assert!(result.content.contains("- [~] Corriger (high)"));
        assert!(result.content.contains("- [ ] Tester"));
        assert!(result.content.contains("fichier : src/lib.rs"));
        assert!(result.content.contains("## Activité"));
        assert!(result.content.contains("abc123"));
        assert_eq!(result.filename, "corriger-le-parseur.md");
        assert_eq!(result.format, ExportFormat::Markdown);
    }

    #[test]
    fn json_export_is_parseable_and_complete() {
        let detail = detail();
        let result = export_thread(&detail, Some(&project()), &[], ExportFormat::Json);
        let value: serde_json::Value = serde_json::from_str(&result.content).unwrap();
        assert!(value["exportedAt"].as_i64().unwrap() > 0);
        assert_eq!(value["project"]["name"], "demo");
        assert_eq!(value["thread"]["title"], "Corriger le parseur !");
        assert_eq!(value["thread"]["plan"][0]["status"], "completed");
        assert_eq!(value["activity"], serde_json::json!([]));
        assert!(result.filename.ends_with(".json"));
    }

    #[test]
    fn slug_falls_back_to_thread_prefix_and_truncates() {
        assert_eq!(export_slug("!!!", "12345678-abcd"), "thread-12345678");
        assert_eq!(export_slug("", "12345678"), "thread-12345678");
        assert_eq!(export_slug("  Hello   World  ", "x"), "hello-world");
        let long = "a".repeat(80);
        assert_eq!(export_slug(&long, "x").chars().count(), 60);
        // Accents : caractères non ASCII ignorés comme séparateurs.
        assert_eq!(export_slug("café résumé", "x"), "caf-r-sum");
    }

    #[test]
    fn epoch_ms_formats_utc_dates() {
        assert_eq!(format_epoch_ms(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(
            format_epoch_ms(1_700_000_000_000),
            "2023-11-14 22:13:20 UTC"
        );
    }
}
