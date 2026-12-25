//! TUI terminal (ratatui/crossterm) : navigation threads, transcript streaming,
//! composer multi-ligne, permissions, diff, fichiers, activité, terminaux serveur,
//! palette de commandes, recherche, organisation et paramètres.

mod commands;
mod effects;
mod keymap;
mod markdown;
mod render;
mod state;
mod theme;
mod transcript;
mod update;

use std::time::Duration;

use crossterm::event::{Event, EventStream, KeyEventKind};
use futures_util::StreamExt;
use rucher_client::Client;
use tokio::sync::{broadcast, mpsc};

use crate::state::{App, CatalogFetch};
use crate::update::{Action, reduce};

/// Lance la TUI connectée à un serveur (bloque jusqu'à Ctrl+C).
pub async fn run_attach(addr: &str, token: &str) -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::connect(addr, token).await?;
    client.initialize().await?;
    let mut app = App::new();
    let (catalog_tx, mut catalog_rx) = mpsc::unbounded_channel::<CatalogFetch>();
    app.catalog_tx = Some(catalog_tx);
    effects::reload(&mut app, &client).await;
    effects::load_settings(&mut app, &client).await;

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
    // Souris : clic pour changer de thread / focus, molette pour défiler.
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::EnableMouseCapture);
    // Protocole clavier progressif Kitty (Linux/macOS, y compris via tmux/SSH) :
    // permet de distinguer Maj+Entrée et Ctrl+Entrée d'Entrée. Sur Windows natif,
    // crossterm lit ReadConsoleInputW qui rapporte déjà les modificateurs sur VK_RETURN.
    #[cfg(not(windows))]
    {
        use crossterm::event::{KeyboardEnhancementFlags, PushKeyboardEnhancementFlags};
        let _ = crossterm::execute!(
            std::io::stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );
    }
    let result: Result<(), Box<dyn std::error::Error>> = async {
        let mut notifications = client.subscribe();
        let mut events = EventStream::new();
        loop {
            terminal.draw(|frame| render::draw(frame, &mut app))?;
            if app.quit {
                break Ok(());
            }
            tokio::select! {
                maybe = events.next() => {
                    if let Some(Ok(event)) = maybe {
                        match event {
                            Event::Key(key) if key.kind == KeyEventKind::Press => {
                                let effects = reduce(&mut app, Action::Key(key));
                                effects::execute_effects(&mut app, effects, &client).await;
                            }
                            Event::Mouse(mouse) => {
                                effects::handle_mouse(&mut app, mouse, &client).await;
                            }
                            _ => {}
                        }
                    }
                }
                notif = notifications.recv() => {
                    match notif {
                        Ok(notification) => {
                            let effects = reduce(&mut app, Action::Notification(notification));
                            effects::execute_effects(&mut app, effects, &client).await;
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => effects::reload(&mut app, &client).await,
                        Err(broadcast::error::RecvError::Closed) => {}
                    }
                }
                Some(fetched) = catalog_rx.recv() => {
                    let effects = reduce(&mut app, Action::Catalog(fetched));
                    effects::execute_effects(&mut app, effects, &client).await;
                }
                () = tokio::time::sleep(Duration::from_millis(120)) => {
                    let effects = reduce(&mut app, Action::Tick);
                    effects::execute_effects(&mut app, effects, &client).await;
                    let connected = client.is_connected();
                    if connected != app.connected {
                        app.connected = connected;
                        if connected {
                            app.success("Reconnecté");
                            let _ = client.initialize().await;
                            effects::reload(&mut app, &client).await;
                            effects::load_settings(&mut app, &client).await;
                        } else {
                            app.error("Déconnecté - reconnexion en cours.");
                        }
                    }
                }
            }
        }
    }
    .await;
    #[cfg(not(windows))]
    {
        let _ = crossterm::execute!(
            std::io::stdout(),
            crossterm::event::PopKeyboardEnhancementFlags
        );
    }
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableMouseCapture);
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::{Action, Keymap};
    use crate::state::{Focus, Overlay, PaletteMode, Panel};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use rucher_protocol::{
        ModelInfo, ModelVariant, Project, ProjectId, ProviderCapabilities, ProviderInfo,
        RuntimeMode, ThreadDetail, ThreadId, ThreadStatus, ThreadSummary,
    };

    fn rendered_text(terminal: &Terminal<TestBackend>) -> String {
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn sample_app() -> App {
        let mut app = App::new();
        app.providers.push(ProviderInfo {
            id: "fake".to_owned(),
            name: "Fake".to_owned(),
            available: true,
            detail: None,
            capabilities: ProviderCapabilities {
                models: vec![ModelInfo::new("fake-fast", "Fake Fast").with_variants(vec![
                    ModelVariant::new("low", "Low"),
                    ModelVariant::new("high", "High"),
                ])],
                resume: true,
                permission_modes: vec![RuntimeMode::ReadOnly, RuntimeMode::Auto],
                steering: true,
                conversation_rollback: true,
                subagents: false,
            },
        });
        app.projects.push(Project {
            id: ProjectId::new(),
            name: "demo".to_owned(),
            path: "D:\\demo".to_owned(),
            created_at: 0,
            is_git: true,
        });
        let thread_id = ThreadId::new();
        let summary = ThreadSummary {
            id: thread_id,
            project_id: app.projects[0].id,
            title: "Thread de test".to_owned(),
            provider_id: "fake".to_owned(),
            model_id: "fake-fast".to_owned(),
            model_variant: None,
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
            created_at: 0,
            updated_at: 0,
        };
        app.threads.push(summary.clone());
        app.detail = Some(ThreadDetail {
            summary,
            messages: Vec::new(),
            runs: Vec::new(),
            pending_permissions: Vec::new(),
            checkpoints: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
        });
        app
    }

    #[test]
    fn runtime_mode_cycles_and_labels() {
        assert_eq!(
            effects::cycle_runtime_mode(RuntimeMode::Auto, 1),
            RuntimeMode::FullAccess
        );
        assert_eq!(
            effects::cycle_runtime_mode(RuntimeMode::ReadOnly, -1),
            RuntimeMode::FullAccess
        );
        assert!(update::runtime_mode_label(RuntimeMode::FullAccess).contains("fullAccess"));
    }

    #[test]
    fn renders_main_layout_and_panels_without_panic() {
        let mut terminal = Terminal::new(TestBackend::new(140, 40)).unwrap();
        let mut app = sample_app();
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains("Threads"));
        assert!(text.contains("Thread de test"));
        assert!(text.contains("Message"));

        for panel in Panel::ALL {
            app.panel = panel;
            app.focus = Focus::Panel;
            terminal
                .draw(|frame| render::draw(frame, &mut app))
                .unwrap();
        }
        app.panel = Panel::None;
        app.focus = Focus::Composer;
        for overlay in [
            Overlay::Help,
            Overlay::NewThread,
            Overlay::Permission,
            Overlay::Commit,
            Overlay::AddProject,
            Overlay::Palette,
            Overlay::Queue,
            Overlay::ThreadSettings,
            Overlay::MessageActions,
            Overlay::Rename,
            Overlay::Confirm,
            Overlay::ReviewComment,
            Overlay::DiffFind,
            Overlay::TranscriptSearch,
        ] {
            app.overlay = overlay;
            terminal
                .draw(|frame| render::draw(frame, &mut app))
                .unwrap();
        }
        let mut tiny = Terminal::new(TestBackend::new(20, 5)).unwrap();
        tiny.draw(|frame| render::draw(frame, &mut app)).unwrap();
    }

    #[test]
    fn palette_lists_commands_and_filters() {
        let mut app = sample_app();
        app.overlay = Overlay::Palette;
        app.palette.mode = PaletteMode::Commands;
        app.palette.query = "diff".to_owned();
        let items = commands::palette_items(&app);
        assert!(items.iter().any(|item| item.label.contains("Diff")));
        app.palette.query = "zzzz-introuvable".to_owned();
        let items = commands::palette_items(&app);
        assert!(
            items
                .iter()
                .any(|item| item.label.contains("Rechercher dans tous"))
        );
    }

    #[test]
    fn keymap_defaults_and_remap() {
        let keymap = Keymap::load_default();
        assert!(keymap.matches(
            Action::Palette,
            KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL)
        ));
        assert!(keymap.matches(
            Action::NewThread,
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL)
        ));
    }

    #[test]
    fn composer_height_grows_and_caps() {
        let mut app = App::new();
        app.composer.text = "a\nb\nc".to_owned();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();
        app.composer.text = "ligne\n".repeat(40);
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();
    }

    #[test]
    fn thread_statuses_and_multiline_composer_render_cleanly() {
        let mut app = sample_app();
        let mut running = app.threads[0].clone();
        running.id = ThreadId::new();
        running.title = "Thread en cours".to_owned();
        running.status = ThreadStatus::Running;
        let mut perm = app.threads[0].clone();
        perm.id = ThreadId::new();
        perm.title = "Thread permission".to_owned();
        perm.status = ThreadStatus::WaitingPermission;
        perm.pinned = true;
        app.threads.push(running);
        app.threads.push(perm);

        app.focus = Focus::Composer;
        app.composer.set_text("Bonjour\nle monde");
        app.composer.move_up();
        app.composer.move_end();
        let mut terminal = Terminal::new(TestBackend::new(120, 32)).unwrap();
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();
        let text = rendered_text(&terminal);
        assert!(text.contains("Thread en cours"));
        assert!(text.contains("Épinglés"));
        assert!(text.contains("Maj+Entrée"));
        assert!(text.contains("ÉDITION"));
    }

    fn rich_app() -> App {
        use rucher_protocol::{
            ActivityEntry, ActivityKind, Checkpoint, DiffSummary, FileContent, FileDiff, FileEntry,
            FileStatus, FollowUpMode, Message, MessageRole, QueuedTurn, Run, RunId, RunStatus,
            SettingsDefaults, SettingsResult, SubagentInfo, SubagentStatus, TerminalInfo, Usage,
        };
        let mut app = sample_app();
        let thread_id = app.threads[0].id;
        let run_id: RunId = "0190a5c0-0000-7000-8000-000000000003".parse().unwrap();
        let now = 1_780_000_000_000i64;
        let summary = app.threads[0].clone();
        let messages = vec![
            Message {
                id: "0190a5c0-0000-7000-8000-000000000004".parse().unwrap(),
                thread_id,
                run_id: Some(run_id),
                role: MessageRole::User,
                content: "Ajoute un test".to_owned(),
                usage: None,
                attachments: Vec::new(),
                created_at: now,
            },
            Message {
                id: "0190a5c0-0000-7000-8000-000000000005".parse().unwrap(),
                thread_id,
                run_id: Some(run_id),
                role: MessageRole::Assistant,
                content: "Test ajouté.\n\n```rust\nassert!(true);\n```".to_owned(),
                usage: Some(Usage {
                    input_tokens: 120,
                    output_tokens: 48,
                }),
                attachments: Vec::new(),
                created_at: now + 1000,
            },
        ];
        let run = Run {
            id: run_id,
            thread_id,
            status: RunStatus::Completed,
            error: None,
            usage: Some(Usage {
                input_tokens: 120,
                output_tokens: 48,
            }),
            diff_stats: None,
            created_at: now,
            started_at: Some(now),
            finished_at: Some(now + 1000),
        };
        let checkpoint = Checkpoint {
            id: "0190a5c0-0000-7000-8000-000000000007".parse().unwrap(),
            thread_id,
            run_id,
            git_ref: "refs/rucher/checkpoints/t/r".to_owned(),
            commit: "4f2c1d9a8b7e6f5a4c3b2a190807f6e5d4c3b2a1".to_owned(),
            created_at: now + 1000,
        };
        let queued_run = Run {
            id: "0190a5c0-0000-7000-8000-000000000006".parse().unwrap(),
            thread_id,
            status: RunStatus::Queued,
            error: None,
            usage: None,
            diff_stats: None,
            created_at: now + 2000,
            started_at: None,
            finished_at: None,
        };
        let queued = QueuedTurn {
            run: queued_run,
            message: Message {
                id: "0190a5c0-0000-7000-8000-000000000008".parse().unwrap(),
                thread_id,
                run_id: None,
                role: MessageRole::User,
                content: "Question en file".to_owned(),
                usage: None,
                attachments: Vec::new(),
                created_at: now + 2000,
            },
        };
        let subagent = SubagentInfo {
            id: "sub-1".to_owned(),
            parent_run_id: Some(run_id),
            name: "explorer".to_owned(),
            status: SubagentStatus::Completed,
            summary: Some("analyse terminée".to_owned()),
            transcript: Vec::new(),
        };
        app.detail = Some(ThreadDetail {
            summary: summary.clone(),
            messages,
            runs: vec![run],
            pending_permissions: Vec::new(),
            checkpoints: vec![checkpoint.clone()],
            queue: vec![queued.clone()],
            subagents: vec![subagent.clone()],
        });
        app.queue = vec![queued];
        app.activity.entries = vec![
            ActivityEntry {
                id: 1,
                thread_id: Some(thread_id),
                run_id: Some(run_id),
                kind: ActivityKind::Tool,
                message: "outil edit_file (call-1) démarré : src/lib.rs".to_owned(),
                created_at: now,
            },
            ActivityEntry {
                id: 2,
                thread_id: Some(thread_id),
                run_id: Some(run_id),
                kind: ActivityKind::Error,
                message: "erreur simulée".to_owned(),
                created_at: now + 1,
            },
            ActivityEntry {
                id: 3,
                thread_id: Some(thread_id),
                run_id: Some(run_id),
                kind: ActivityKind::Checkpoint,
                message: "Checkpoint enregistré".to_owned(),
                created_at: now + 2,
            },
        ];
        app.diff.summary = Some(DiffSummary {
            files: vec![FileDiff {
                path: "src/lib.rs".to_owned(),
                old_path: None,
                status: FileStatus::Modified,
                additions: 2,
                deletions: 1,
                binary: false,
                patch: Some("@@ -1,2 +1,3 @@\n-old\n+new\n+added".to_owned()),
                truncated: false,
            }],
            total_additions: 2,
            total_deletions: 1,
        });
        app.files.entries = vec![FileEntry {
            name: "lib.rs".to_owned(),
            path: "src/lib.rs".to_owned(),
            is_dir: false,
            size: 42,
            ignored: false,
        }];
        app.files.path = Some("src/lib.rs".to_owned());
        app.files.content = Some(FileContent {
            path: "src/lib.rs".to_owned(),
            content: "fn main() {}\n".to_owned(),
            truncated: false,
            binary: false,
            hash: Some("abc".to_owned()),
        });
        app.files.edit = Some("fn main() {}\n".to_owned());
        app.terminals.terminals = vec![TerminalInfo {
            id: "t1".to_owned(),
            thread_id,
            title: "terminal 1".to_owned(),
            cols: 80,
            rows: 24,
            alive: true,
        }];
        app.terminals.active = Some("t1".to_owned());
        let mut parser = vt100::Parser::new(24.try_into().unwrap(), 80.try_into().unwrap(), 100);
        parser.process(b"hello terminal\r\n");
        app.terminals.parsers.insert("t1".to_owned(), parser);
        app.settings.result = Some(SettingsResult {
            defaults: SettingsDefaults {
                provider_id: Some("fake".to_owned()),
                model_id: Some("fake-fast".to_owned()),
                model_variant: None,
                runtime_mode: RuntimeMode::Auto,
                use_worktree: false,
                follow_up_mode: FollowUpMode::Queue,
            },
            providers: app.providers.clone(),
            data_dir: "C:\\Users\\demo\\.rucher".to_owned(),
            config_path: "C:\\Users\\demo\\.config\\rucher\\config.toml".to_owned(),
        });
        app
    }

    fn render_snapshot(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        terminal.draw(|frame| render::draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        let width = (buffer.area.width as usize).max(1);
        buffer
            .content
            .chunks(width)
            .map(|row| {
                let line: String = row.iter().map(|cell| cell.symbol()).collect();
                line.trim_end().to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn thread_settings_surfaces_catalog_error() {
        let mut app = sample_app();
        app.overlay = Overlay::ThreadSettings;
        app.thread_settings = crate::state::ThreadSettingsState {
            field: 1,
            provider: 0,
            model: 0,
            variant: 0,
            runtime_mode: RuntimeMode::Auto,
            models: app.providers[0].capabilities.models.clone(),
            loading: false,
            request_id: 0,
            catalog_error: Some(
                "Catalogue modèles indisponible : répertoire du projet introuvable".to_owned(),
            ),
        };
        let snapshot = render_snapshot(&mut app);
        assert!(snapshot.contains("Catalogue"), "snapshot:\n{snapshot}");
        assert!(snapshot.contains("répertoire"), "snapshot:\n{snapshot}");
        assert!(snapshot.contains("introuvable"), "snapshot:\n{snapshot}");

        app.overlay = Overlay::NewThread;
        app.new_thread.catalog_error = Some("Catalogue modèles indisponible : test".to_owned());
        let snapshot = render_snapshot(&mut app);
        assert!(snapshot.contains("Catalogue"), "snapshot:\n{snapshot}");
        assert!(snapshot.contains("test"), "snapshot:\n{snapshot}");
    }

    #[test]
    fn new_thread_overlay_shows_selected_project() {
        let mut app = sample_app();
        app.projects.push(Project {
            id: ProjectId::new(),
            name: "my-app".to_owned(),
            path: "D:\\Projects\\test\\my-app".to_owned(),
            created_at: 1,
            is_git: false,
        });
        app.overlay = Overlay::NewThread;
        app.new_thread = crate::state::NewThreadState {
            project: 1,
            field: 0,
            ..Default::default()
        };
        let snapshot = render_snapshot(&mut app);
        assert!(snapshot.contains("my-app"), "snapshot:\n{snapshot}");
        assert!(snapshot.contains("Projet"), "snapshot:\n{snapshot}");
    }

    #[test]
    fn snapshots_new_screens() {
        let mut app = rich_app();
        insta::assert_snapshot!("tui_main_screen", render_snapshot(&mut app));

        app.panel = Panel::Diff;
        app.focus = Focus::Panel;
        insta::assert_snapshot!("tui_panel_diff", render_snapshot(&mut app));

        app.panel = Panel::Files;
        insta::assert_snapshot!("tui_panel_files", render_snapshot(&mut app));

        app.panel = Panel::Activity;
        insta::assert_snapshot!("tui_panel_activity", render_snapshot(&mut app));

        app.panel = Panel::Terminal;
        insta::assert_snapshot!("tui_panel_terminal", render_snapshot(&mut app));
        assert!(app.terminal_desired.0 >= 20 && app.terminal_desired.1 >= 5);

        app.panel = Panel::Subagents;
        insta::assert_snapshot!("tui_panel_subagents", render_snapshot(&mut app));

        app.panel = Panel::Checkpoints;
        insta::assert_snapshot!("tui_panel_checkpoints", render_snapshot(&mut app));

        app.panel = Panel::Settings;
        insta::assert_snapshot!("tui_panel_settings", render_snapshot(&mut app));

        app.panel = Panel::None;
        app.focus = Focus::Composer;
        app.overlay = Overlay::Palette;
        app.palette.mode = PaletteMode::Commands;
        app.palette.query = "diff".to_owned();
        insta::assert_snapshot!("tui_overlay_palette", render_snapshot(&mut app));

        app.overlay = Overlay::Queue;
        insta::assert_snapshot!("tui_overlay_queue", render_snapshot(&mut app));

        app.overlay = Overlay::ThreadSettings;
        app.thread_settings = crate::state::ThreadSettingsState {
            field: 1,
            provider: 0,
            model: 0,
            variant: 0,
            runtime_mode: RuntimeMode::Auto,
            models: app.providers[0].capabilities.models.clone(),
            loading: false,
            request_id: 0,
            catalog_error: None,
        };
        insta::assert_snapshot!("tui_overlay_thread_settings", render_snapshot(&mut app));

        app.overlay = Overlay::ReviewComment;
        app.review_comment = Some(crate::state::ReviewCommentState {
            field: 2,
            path: "src/lib.rs".to_owned(),
            start_line: 2,
            end_line: 4,
            snippet: "+nouvelle ligne".to_owned(),
            comment: "à revoir".to_owned(),
        });
        insta::assert_snapshot!("tui_overlay_review_comment", render_snapshot(&mut app));

        app.overlay = Overlay::MessageActions;
        app.message_actions = Default::default();
        insta::assert_snapshot!("tui_overlay_message_actions", render_snapshot(&mut app));
    }

    #[test]
    fn mouse_layout_maps_clicks_to_threads_and_regions() {
        let mut app = sample_app();
        let mut second = app.threads[0].clone();
        second.id = ThreadId::new();
        second.title = "Second thread".to_owned();
        let mut third = app.threads[0].clone();
        third.id = ThreadId::new();
        third.title = "Troisième thread".to_owned();
        app.threads.push(second);
        app.threads.push(third);

        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();

        let layout = &app.layout;
        let inner = layout.sidebar_inner;
        assert!(inner.height > 0);
        let row_for_second = layout
            .sidebar_rows
            .iter()
            .position(|row| *row == Some(1))
            .expect("le deuxième thread doit être listé");
        let click_row = inner.y + (row_for_second - layout.sidebar_offset) as u16;
        assert_eq!(layout.thread_at(inner.x, click_row), Some(1));
        assert_eq!(layout.thread_at(inner.x, inner.y), None);

        assert_eq!(
            effects::mouse_region(&app, inner.x, click_row),
            effects::MouseRegion::Sidebar
        );
        assert_eq!(
            effects::mouse_region(&app, app.layout.transcript.x, app.layout.transcript.y),
            effects::MouseRegion::Transcript
        );
        assert_eq!(
            effects::mouse_region(&app, app.layout.composer.x, app.layout.composer.y),
            effects::MouseRegion::Composer
        );
        assert_eq!(
            effects::mouse_region(&app, 119, 35),
            effects::MouseRegion::None
        );

        app.panel = Panel::Diff;
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();
        let panel = app.layout.panel.expect("panneau visible");
        assert_eq!(
            effects::mouse_region(&app, panel.x, panel.y),
            effects::MouseRegion::Panel
        );
    }

    #[test]
    fn mouse_wheel_scrolls_transcript_and_tracks_follow() {
        let mut app = sample_app();
        app.transcript.max_scroll = 40;
        app.transcript.follow = true;
        effects::scroll_transcript_by(&mut app, -3);
        assert!(!app.transcript.follow);
        assert_eq!(app.transcript.scroll, 37);

        effects::scroll_transcript_by(&mut app, 3);
        assert!(app.transcript.follow);
        assert_eq!(app.transcript.scroll, 0);

        effects::scroll_transcript_by(&mut app, -3);
        effects::scroll_transcript_by(&mut app, 1);
        assert!(!app.transcript.follow);
        assert_eq!(app.transcript.scroll, 38);

        app.transcript.max_scroll = 0;
        effects::scroll_transcript_by(&mut app, -3);
        assert!(app.transcript.follow);
        assert_eq!(app.transcript.scroll, 0);
    }

    #[test]
    fn transcript_render_is_cached_and_bounded() {
        let mut app = sample_app();
        let big = (0..2000)
            .map(|index| format!("ligne {index} {}", "texte ".repeat(6)))
            .collect::<Vec<_>>()
            .join("\n");
        let thread_id = app.threads[0].id;
        app.detail
            .as_mut()
            .unwrap()
            .messages
            .push(rucher_protocol::Message {
                id: rucher_protocol::MessageId::new(),
                thread_id,
                run_id: None,
                role: rucher_protocol::MessageRole::Assistant,
                content: big,
                usage: None,
                attachments: Vec::new(),
                created_at: 0,
            });
        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        let started = std::time::Instant::now();
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();
        assert!(started.elapsed().as_secs() < 5);
        assert_eq!(app.render_cache.len(), 1);
        let text = rendered_text(&terminal);
        assert!(
            text.contains("1999"),
            "le dernier message doit être visible"
        );
        assert!(app.transcript.max_scroll > 100);
    }

    #[test]
    fn streaming_deltas_are_batched_until_tick_and_cached() {
        use rucher_protocol::{DeltaKind, Run, RunId, RunStatus};

        let mut app = sample_app();
        let thread_id = app.threads[0].id;
        let run_id = RunId::new();
        app.detail.as_mut().unwrap().runs.push(Run {
            id: run_id,
            thread_id,
            status: RunStatus::Running,
            error: None,
            usage: None,
            diff_stats: None,
            created_at: 0,
            started_at: None,
            finished_at: None,
        });

        app.push_delta(run_id, DeltaKind::Text, "Bon");
        app.push_delta(run_id, DeltaKind::Text, "jour");
        assert!(
            !app.streaming.contains_key(&run_id),
            "les deltas doivent rester bufferisés jusqu'au tick"
        );
        assert_eq!(
            app.pending_streaming.get(&run_id).map(String::as_str),
            Some("Bonjour")
        );
        let _ = crate::update::reduce(&mut app, crate::update::Action::Tick);
        assert_eq!(
            app.streaming.get(&run_id).map(String::as_str),
            Some("Bonjour")
        );
        assert!(app.pending_streaming.is_empty());

        let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();
        assert_eq!(
            app.stream_render_cache.get(&run_id).map(|(len, _)| *len),
            Some("Bonjour".len())
        );
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();
        assert!(rendered_text(&terminal).contains("Bonjour"));

        app.push_delta(run_id, DeltaKind::Text, " !");
        assert_eq!(
            app.streaming.get(&run_id).map(String::as_str),
            Some("Bonjour"),
            "pas de mise à jour visible avant le tick suivant"
        );
        let _ = crate::update::reduce(&mut app, crate::update::Action::Tick);
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();
        assert_eq!(
            app.stream_render_cache.get(&run_id).map(|(len, _)| *len),
            Some("Bonjour !".len())
        );
        assert!(rendered_text(&terminal).contains("Bonjour !"));
    }

    #[test]
    fn transcript_hides_tool_calls_by_default_and_can_show_them() {
        let mut app = rich_app();
        assert!(!app.show_tool_calls);
        let snapshot = render_snapshot(&mut app);
        assert!(
            !snapshot.contains("outil edit_file"),
            "snapshot:\n{snapshot}"
        );

        app.show_tool_calls = true;
        let snapshot = render_snapshot(&mut app);
        assert!(
            snapshot.contains("outil edit_file"),
            "snapshot:\n{snapshot}"
        );
    }

    #[test]
    fn transcript_hides_thinking_by_default_and_can_show_it() {
        use rucher_protocol::{DeltaKind, Run, RunId, RunStatus};

        let mut app = sample_app();
        let thread_id = app.threads[0].id;
        let run_id = RunId::new();
        app.detail.as_mut().unwrap().runs.push(Run {
            id: run_id,
            thread_id,
            status: RunStatus::Running,
            error: None,
            usage: None,
            diff_stats: None,
            created_at: 0,
            started_at: None,
            finished_at: None,
        });
        app.push_delta(run_id, DeltaKind::Thinking, "RAISON_SECRETE");
        app.push_delta(run_id, DeltaKind::Text, "REPONSE_VISIBLE");
        let _ = crate::update::reduce(&mut app, crate::update::Action::Tick);

        assert!(!app.show_thinking);
        let snapshot = render_snapshot(&mut app);
        assert!(
            snapshot.contains("REPONSE_VISIBLE"),
            "snapshot:\n{snapshot}"
        );
        assert!(
            !snapshot.contains("RAISON_SECRETE"),
            "snapshot:\n{snapshot}"
        );

        app.show_thinking = true;
        let snapshot = render_snapshot(&mut app);
        assert!(snapshot.contains("RAISON_SECRETE"), "snapshot:\n{snapshot}");
    }

    #[test]
    fn transcript_orders_run_content_and_tool_calls_chronologically() {
        use rucher_protocol::{
            ActivityEntry, ActivityKind, DeltaKind, Message, MessageId, MessageRole, Run, RunId,
            RunStatus,
        };

        let mut app = sample_app();
        let thread_id = app.threads[0].id;
        let run1 = RunId::new();
        let run2 = RunId::new();
        let message = |run_id: RunId, role: MessageRole, content: &str, at: i64| Message {
            id: MessageId::new(),
            thread_id,
            run_id: Some(run_id),
            role,
            content: content.to_owned(),
            usage: None,
            attachments: Vec::new(),
            created_at: at,
        };
        let run = |id: RunId, status: RunStatus, at: i64| Run {
            id,
            thread_id,
            status,
            error: None,
            usage: None,
            diff_stats: None,
            created_at: at,
            started_at: None,
            finished_at: None,
        };
        let detail = app.detail.as_mut().unwrap();
        detail.messages = vec![
            message(run1, MessageRole::User, "PROMPT_UN", 100),
            message(run1, MessageRole::Assistant, "REPONSE_UN", 200),
            message(run2, MessageRole::User, "PROMPT_DEUX", 300),
            message(run2, MessageRole::Assistant, "REPONSE_DEUX", 400),
        ];
        detail.runs = vec![
            run(run1, RunStatus::Completed, 100),
            run(run2, RunStatus::Completed, 300),
        ];
        app.activity.entries = vec![
            ActivityEntry {
                id: 1,
                thread_id: Some(thread_id),
                run_id: Some(run1),
                kind: ActivityKind::Tool,
                message: "OUTIL_RUN1".to_owned(),
                created_at: 110,
            },
            ActivityEntry {
                id: 2,
                thread_id: Some(thread_id),
                run_id: Some(run2),
                kind: ActivityKind::Tool,
                message: "OUTIL_RUN2".to_owned(),
                created_at: 310,
            },
        ];
        app.show_tool_calls = true;
        let snapshot = render_snapshot(&mut app);
        let position = |needle: &str| {
            snapshot
                .find(needle)
                .unwrap_or_else(|| panic!("{needle} absent:\n{snapshot}"))
        };
        assert!(position("PROMPT_UN") < position("OUTIL_RUN1"));
        assert!(position("OUTIL_RUN1") < position("REPONSE_UN"));
        assert!(position("REPONSE_UN") < position("PROMPT_DEUX"));
        assert!(position("PROMPT_DEUX") < position("OUTIL_RUN2"));
        assert!(position("OUTIL_RUN2") < position("REPONSE_DEUX"));

        // Un message en file pendant qu'un run streamé reste sous le streaming actif.
        let run3 = RunId::new();
        let run4 = RunId::new();
        let detail = app.detail.as_mut().unwrap();
        detail
            .messages
            .push(message(run3, MessageRole::User, "PROMPT_TROIS", 500));
        detail
            .messages
            .push(message(run4, MessageRole::User, "PROMPT_QUATRE", 600));
        detail.runs.push(run(run3, RunStatus::Running, 500));
        detail.runs.push(run(run4, RunStatus::Queued, 600));
        app.push_delta(run3, DeltaKind::Text, "STREAM_TROIS");
        let _ = crate::update::reduce(&mut app, crate::update::Action::Tick);
        let snapshot = render_snapshot(&mut app);
        let position = |needle: &str| {
            snapshot
                .find(needle)
                .unwrap_or_else(|| panic!("{needle} absent:\n{snapshot}"))
        };
        assert!(position("PROMPT_TROIS") < position("STREAM_TROIS"));
        assert!(position("STREAM_TROIS") < position("PROMPT_QUATRE"));
    }

    #[test]
    fn external_open_rejects_traversal_and_absolute_paths() {
        let root = std::path::Path::new("D:\\demo");
        assert!(effects::panels::safe_join(root, "../secret.txt").is_err());
        assert!(effects::panels::safe_join(root, "/etc/passwd").is_err());
        assert!(effects::panels::safe_join(root, "..\\secret.txt").is_err());
    }
}
