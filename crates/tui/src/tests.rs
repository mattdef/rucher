use super::*;
use crate::keymap::{Action, Keymap};
use crate::state::{FilePromptAction, FilePromptState, Focus, Overlay, PaletteMode, Panel};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use rucher_protocol::{
    AgentInfo, ModelInfo, ModelVariant, Project, ProjectId, ProviderCapabilities, ProviderInfo,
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
    app.current_project_id = Some(app.projects[0].id);
    let thread_id = ThreadId::new();
    let summary = ThreadSummary {
        id: thread_id,
        project_id: app.projects[0].id,
        title: "Thread de test".to_owned(),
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
        plan: Vec::new(),
        available_commands: Vec::new(),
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
    app.file_prompt = Some(FilePromptState {
        action: FilePromptAction::NewFolder,
        input: "nouveau-dossier".to_owned(),
    });
    for overlay in [
        Overlay::Help,
        Overlay::NewThread,
        Overlay::Permission,
        Overlay::Commit,
        Overlay::AddProject,
        Overlay::Projects,
        Overlay::Palette,
        Overlay::Queue,
        Overlay::ThreadSettings,
        Overlay::MessageActions,
        Overlay::Rename,
        Overlay::Confirm,
        Overlay::ReviewComment,
        Overlay::DiffFind,
        Overlay::TranscriptSearch,
        Overlay::FilePrompt,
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
fn files_panel_search_shows_matches() {
    use rucher_protocol::FileSearchMatch;

    let mut app = sample_app();
    app.panel = Panel::Files;
    app.focus = Focus::Panel;
    app.files.search_active = true;
    app.files.search_editing = false;
    app.files.search_input = "needle".to_owned();
    app.files.search_files_scanned = 3;
    app.files.search_results = vec![FileSearchMatch {
        path: "src/lib.rs".to_owned(),
        line_number: 42,
        column: 5,
        line: "fn needle() {}".to_owned(),
    }];
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("src/lib.rs"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("42"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("needle"), "snapshot:\n{snapshot}");
}

#[test]
fn file_prompt_overlay_renders_new_folder() {
    let mut app = sample_app();
    app.overlay = Overlay::FilePrompt;
    app.file_prompt = Some(FilePromptState {
        action: FilePromptAction::NewFolder,
        input: "src/nouveau".to_owned(),
    });
    let snapshot = render_snapshot(&mut app);
    assert!(
        snapshot.contains("Nouveau dossier"),
        "snapshot:\n{snapshot}"
    );
    assert!(snapshot.contains("src/nouveau"), "snapshot:\n{snapshot}");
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
            .any(|item| item.label.contains("Rechercher dans tous les projets"))
    );
}

#[test]
fn slash_suggestions_merge_templates_and_provider_commands_with_priority() {
    use rucher_protocol::ProviderCommand;
    use std::path::PathBuf;

    let mut app = sample_app();
    app.templates = vec![
        crate::templates::PromptTemplate {
            name: "review".to_owned(),
            description: "Relire le code".to_owned(),
            argument_hint: Some("<fichier>".to_owned()),
            body: "Relis $1".to_owned(),
            path: PathBuf::from("review.md"),
        },
        crate::templates::PromptTemplate {
            name: "diff".to_owned(),
            description: "Gabarit homonyme du builtin".to_owned(),
            argument_hint: None,
            body: "corps".to_owned(),
            path: PathBuf::from("diff.md"),
        },
    ];
    app.provider_commands = vec![
        ProviderCommand {
            name: "compact".to_owned(),
            description: "Résumer la conversation".to_owned(),
            input_hint: Some("<instructions>".to_owned()),
        },
        ProviderCommand {
            name: "review".to_owned(),
            description: "Commande provider homonyme".to_owned(),
            input_hint: None,
        },
    ];

    let all = commands::slash_suggestions(&app, "");
    let by_name = |name: &str| {
        all.iter()
            .find(|suggestion| suggestion.name == name)
            .unwrap_or_else(|| panic!("suggestion {name} absente"))
    };
    assert_eq!(by_name("review").source, commands::SlashSource::Template);
    assert_eq!(by_name("review").args.as_deref(), Some("<fichier>"));
    assert_eq!(by_name("compact").source, commands::SlashSource::Provider);
    assert_eq!(by_name("compact").args.as_deref(), Some("<instructions>"));
    // Déduplication : le builtin « diff » prime sur le gabarit homonyme,
    // et une seule suggestion porte chaque nom.
    assert_eq!(by_name("diff").source, commands::SlashSource::Builtin);
    assert_eq!(
        all.iter()
            .filter(|suggestion| suggestion.name == "diff")
            .count(),
        1
    );
    assert_eq!(
        all.iter()
            .filter(|suggestion| suggestion.name == "review")
            .count(),
        1
    );

    assert_eq!(
        commands::find_template(&app, "/REVIEW").map(|template| template.name.as_str()),
        Some("review")
    );
    assert!(commands::find_template(&app, "inconnu").is_none());
    assert_eq!(
        commands::find_provider_command(&app, "Compact").map(|command| command.name.as_str()),
        Some("compact")
    );
    assert!(commands::find_provider_command(&app, "/inconnu").is_none());
}

#[test]
fn plan_block_renders_checklist_counter_and_overflow() {
    use rucher_protocol::{PlanEntry, PlanEntryStatus};

    let mut app = sample_app();
    let empty_snapshot = render_snapshot(&mut app);
    assert!(
        !empty_snapshot.contains("[x]"),
        "snapshot:\n{empty_snapshot}"
    );

    app.plan = vec![
        PlanEntry {
            content: "Étape faite".to_owned(),
            status: PlanEntryStatus::Completed,
            priority: None,
        },
        PlanEntry {
            content: "Étape en cours".to_owned(),
            status: PlanEntryStatus::InProgress,
            priority: None,
        },
        PlanEntry {
            content: "Étape à faire".to_owned(),
            status: PlanEntryStatus::Pending,
            priority: None,
        },
        PlanEntry {
            content: "Quatrième étape".to_owned(),
            status: PlanEntryStatus::Pending,
            priority: None,
        },
        PlanEntry {
            content: "Cinquième étape".to_owned(),
            status: PlanEntryStatus::Completed,
            priority: None,
        },
    ];
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Plan"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("2/5"), "compteur:\n{snapshot}");
    assert!(snapshot.contains("[x]"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("[~]"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("[ ]"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("Étape faite"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("… +2 autre(s)"), "snapshot:\n{snapshot}");
    assert!(
        !snapshot.contains("Cinquième étape"),
        "au-delà de l'aperçu:\n{snapshot}"
    );
}

#[test]
fn palette_search_shows_other_project_hit_and_thread_with_project_name() {
    use rucher_protocol::{SearchHit, SearchHitKind, ThreadSearchResult};

    let mut app = sample_app();
    let other_project_id = ProjectId::new();
    app.projects.push(Project {
        id: other_project_id,
        name: "beta-app".to_owned(),
        path: "D:\\Projects\\beta-app".to_owned(),
        created_at: 1,
        is_git: false,
    });
    // Thread d'un autre projet, présent uniquement dans le résultat de recherche.
    let mut hit_thread = app.threads[0].clone();
    hit_thread.id = ThreadId::new();
    hit_thread.project_id = other_project_id;
    hit_thread.title = "Thread distant".to_owned();
    let mut other_thread = hit_thread.clone();
    other_thread.id = ThreadId::new();
    other_thread.title = "Autre thread distant".to_owned();

    app.palette.mode = PaletteMode::Search;
    app.search_result = Some(ThreadSearchResult {
        threads: vec![hit_thread.clone(), other_thread.clone()],
        hits: vec![SearchHit {
            thread_id: hit_thread.id,
            message_id: None,
            kind: SearchHitKind::Message,
            snippet: "extrait intéressant".to_owned(),
        }],
    });

    let items = commands::palette_items(&app);
    let hit_item = items
        .iter()
        .find(|item| matches!(item.kind, crate::state::PaletteItemKind::SearchHit(id, _) if id == hit_thread.id))
        .expect("hit du projet distant");
    assert!(
        hit_item.label.contains("Thread distant"),
        "titre résolu depuis result.threads : {}",
        hit_item.label
    );
    assert!(
        hit_item.detail.contains("beta-app"),
        "nom du projet dans le détail du hit : {}",
        hit_item.detail
    );
    let thread_item = items
        .iter()
        .find(|item| matches!(item.kind, crate::state::PaletteItemKind::Thread(id) if id == other_thread.id))
        .expect("thread du projet distant");
    assert_eq!(thread_item.label, "Autre thread distant");
    assert!(
        thread_item.detail.contains("beta-app"),
        "nom du projet dans le détail du thread : {}",
        thread_item.detail
    );
}

#[test]
fn slash_command_catalog_filters_and_resolves_aliases() {
    assert_eq!(commands::slash_query("/di"), Some("di"));
    assert_eq!(commands::slash_query("/"), Some(""));
    assert_eq!(commands::slash_query("/diff turn"), None);
    assert_eq!(commands::slash_query("bonjour /diff"), None);

    let app = sample_app();
    let all = commands::slash_suggestions(&app, "");
    assert!(all.iter().any(|command| command.name == "help"));
    let filtered = commands::slash_suggestions(&app, "di");
    assert_eq!(
        filtered.first().map(|command| command.name.as_str()),
        Some("diff")
    );
    let thinking = commands::slash_suggestions(&app, "reflexion");
    assert!(thinking.iter().any(|command| command.name == "thinking"));
    assert!(commands::slash_suggestions(&app, "zzzz").is_empty());

    assert_eq!(
        commands::find_slash_command("projects").map(|command| command.name),
        Some("projet")
    );
    assert_eq!(
        commands::find_slash_command("réflexion").map(|command| command.name),
        Some("thinking")
    );
    assert!(commands::find_slash_command("nope").is_none());
}

#[test]
fn composer_slash_menu_overlay_appears_and_filters() {
    let mut app = sample_app();
    app.focus = Focus::Composer;
    app.composer.set_text("/");
    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let text = rendered_text(&terminal);
    assert!(text.contains("Commandes ("), "snapshot:\n{text}");
    assert!(text.contains("/help"), "snapshot:\n{text}");
    assert!(text.contains("/diff"), "snapshot:\n{text}");
    assert!(text.contains("Ouvrir le panneau Diff"), "snapshot:\n{text}");

    app.composer.set_text("/di");
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let text = rendered_text(&terminal);
    assert!(text.contains("/diff"), "snapshot:\n{text}");
    assert!(text.contains("/di"), "snapshot:\n{text}");
    assert!(!text.contains("/help"), "snapshot:\n{text}");

    app.composer.set_text("/diff turn");
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let text = rendered_text(&terminal);
    assert!(
        !text.contains("Ouvrir le panneau Diff"),
        "snapshot:\n{text}"
    );
    assert!(!text.contains("/help"), "snapshot:\n{text}");
}

#[test]
fn palette_lists_projects_and_marks_current() {
    let mut app = sample_app();
    let other_id = ProjectId::new();
    app.projects.push(Project {
        id: other_id,
        name: "other-app".to_owned(),
        path: "D:\\Projects\\other-app".to_owned(),
        created_at: 1,
        is_git: false,
    });
    app.palette.query = "projet".to_owned();
    let items = commands::palette_items(&app);
    assert!(
        items
            .iter()
            .any(|item| item.label.contains("demo") && item.label.contains("(courant)"))
    );
    assert!(items.iter().any(|item| item.label.contains("other-app")));

    app.palette.query = "other-app".to_owned();
    let items = commands::palette_items(&app);
    assert!(items.iter().any(
        |item| matches!(item.kind, crate::state::PaletteItemKind::Project(id) if id == other_id)
    ));
    assert!(
        !items
            .iter()
            .any(|item| matches!(item.kind, crate::state::PaletteItemKind::Thread(_))),
        "le thread du projet courant ne doit pas correspondre à la requête"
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
    assert!(keymap.matches(
        Action::SwitchProject,
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL)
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
        plan: Vec::new(),
        available_commands: Vec::new(),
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
        agent: 0,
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
fn new_thread_overlay_shows_selected_agent() {
    let mut app = sample_app();
    app.agents = vec![AgentInfo {
        id: "orchestrator".to_owned(),
        name: "Orchestrator".to_owned(),
        description: "Agent de base".to_owned(),
        provider_id: None,
        model_id: None,
        model_variant: None,
        runtime_mode: None,
        delegates: true,
    }];
    app.overlay = Overlay::NewThread;
    app.new_thread.agent = 0;
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Agent"), "snapshot:\n{snapshot}");
    assert!(
        snapshot.contains("Orchestrator (orchestrator)"),
        "snapshot:\n{snapshot}"
    );

    // Réglages du thread : même libellé d'agent en premier champ.
    app.overlay = Overlay::ThreadSettings;
    app.thread_settings.agent = 0;
    let snapshot = render_snapshot(&mut app);
    assert!(
        snapshot.contains("Orchestrator (orchestrator)"),
        "snapshot:\n{snapshot}"
    );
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
        agent: 0,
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

    app.overlay = Overlay::Projects;
    app.projects.push(Project {
        id: ProjectId::new(),
        name: "my-app".to_owned(),
        path: "D:\\Projects\\my-app".to_owned(),
        created_at: 1,
        is_git: false,
    });
    app.project_selection = 1;
    insta::assert_snapshot!("tui_overlay_projects", render_snapshot(&mut app));
}

#[test]
fn help_overlay_shows_contextual_hints_for_current_focus() {
    let mut app = sample_app();
    app.overlay = Overlay::Help;
    app.overlay_scroll = 0;

    app.panel = Panel::Files;
    app.focus = Focus::Panel;
    let snapshot = render_snapshot(&mut app);
    assert!(
        snapshot.contains("Contexte actuel"),
        "snapshot:\n{snapshot}"
    );
    assert!(
        snapshot.contains("panneau Fichiers"),
        "snapshot:\n{snapshot}"
    );
    assert!(snapshot.contains("ouvrir"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("éditer"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("recherche"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("Overlay :"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("fermer"), "snapshot:\n{snapshot}");

    app.panel = Panel::None;
    app.focus = Focus::Sidebar;
    let snapshot = render_snapshot(&mut app);
    assert!(
        snapshot.contains("liste des threads"),
        "snapshot:\n{snapshot}"
    );
    assert!(snapshot.contains("sélectionner"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("nouveau thread"), "snapshot:\n{snapshot}");

    app.focus = Focus::Transcript;
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("transcript"), "snapshot:\n{snapshot}");
    assert!(
        snapshot.contains("appels d'outils"),
        "snapshot:\n{snapshot}"
    );
    assert!(snapshot.contains("réflexion"), "snapshot:\n{snapshot}");

    app.focus = Focus::Composer;
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("composer"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("envoyer"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("@fichier"), "snapshot:\n{snapshot}");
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
fn mouse_targets_diff_files_and_scope() {
    use crate::state::PanelTarget;
    use rucher_protocol::{FileDiff, FileStatus};

    let mut app = rich_app();
    app.diff.summary.as_mut().unwrap().files.push(FileDiff {
        path: "src/main.rs".to_owned(),
        old_path: None,
        status: FileStatus::Added,
        additions: 4,
        deletions: 0,
        binary: false,
        patch: Some("@@ -0,0 +1,4 @@\n+fn main() {}".to_owned()),
        truncated: false,
    });
    app.diff.selected_file = 0;
    app.panel = Panel::Diff;
    app.focus = Focus::Panel;

    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let inner = app.layout.panel_inner.expect("panneau visible");
    let rect_for = |app: &App, target: PanelTarget| {
        app.layout
            .panel_targets
            .iter()
            .find(|(_, candidate)| *candidate == target)
            .map(|(rect, _)| *rect)
            .expect("cible cliquable")
    };

    let second = rect_for(&app, PanelTarget::DiffFile(1));
    assert!(second.y > inner.y);
    assert_eq!(
        app.layout.panel_target_at(second.x, second.y),
        Some(PanelTarget::DiffFile(1))
    );
    let target = app.layout.panel_target_at(second.x, second.y).unwrap();
    assert_eq!(
        effects::apply_panel_target(&mut app, target),
        effects::PanelMouseAction::None
    );
    assert_eq!(app.diff.selected_file, 1);

    let scope = rect_for(&app, PanelTarget::DiffScope);
    assert_eq!(scope.y, inner.y);
    let target = app.layout.panel_target_at(scope.x, scope.y).unwrap();
    assert_eq!(
        effects::apply_panel_target(&mut app, target),
        effects::PanelMouseAction::CycleDiffScope
    );

    assert!(
        !app.layout
            .panel_targets
            .iter()
            .any(|(rect, target)| *target == PanelTarget::DiffFile(0) && rect.height == 0)
    );
    effects::scroll_diff_by(&mut app, 4);
    assert_eq!(app.diff.scroll, 4);
    effects::scroll_diff_by(&mut app, -10);
    assert_eq!(app.diff.scroll, 0);
}

#[test]
fn mouse_targets_file_entries_and_scrolls_content() {
    use crate::state::PanelTarget;
    use rucher_protocol::{FileContent, FileEntry};

    let mut app = rich_app();
    app.files = Default::default();
    app.files.entries = vec![
        FileEntry {
            name: "src".to_owned(),
            path: "src".to_owned(),
            is_dir: true,
            size: 0,
            ignored: false,
        },
        FileEntry {
            name: "README.md".to_owned(),
            path: "README.md".to_owned(),
            is_dir: false,
            size: 12,
            ignored: false,
        },
    ];
    app.panel = Panel::Files;
    app.focus = Focus::Panel;

    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let readme = app
        .layout
        .panel_targets
        .iter()
        .find(|(_, target)| *target == PanelTarget::FilesEntry(1))
        .map(|(rect, _)| *rect)
        .expect("cible du fichier README");
    assert_eq!(
        app.layout.panel_target_at(readme.x, readme.y),
        Some(PanelTarget::FilesEntry(1))
    );
    let target = app.layout.panel_target_at(readme.x, readme.y).unwrap();
    assert_eq!(
        effects::apply_panel_target(&mut app, target),
        effects::PanelMouseAction::OpenFile(1)
    );
    assert_eq!(app.files.selected, 1);

    effects::handle_panel_scroll(&mut app, -3);
    assert_eq!(app.files.selected, 0);
    effects::handle_panel_scroll(&mut app, 3);
    assert_eq!(app.files.selected, 1);

    app.files.path = Some("README.md".to_owned());
    app.files.content = Some(FileContent {
        path: "README.md".to_owned(),
        content: "ligne\n".repeat(60),
        truncated: false,
        binary: false,
        hash: None,
    });
    app.files.edit = Some("ligne\n".repeat(60));
    effects::handle_panel_scroll(&mut app, 3);
    assert_eq!(app.files.scroll, 3);
    effects::scroll_files_by(&mut app, -1);
    assert_eq!(app.files.scroll, 2);
    effects::handle_panel_scroll(&mut app, -10);
    assert_eq!(app.files.scroll, 0);
}

#[test]
fn mouse_targets_activity_tabs_and_entries() {
    use crate::state::{ActivityFilter, PanelTarget};

    let mut app = rich_app();
    app.activity.entries[0].message = "outil très long ".repeat(40);
    app.panel = Panel::Activity;
    app.focus = Focus::Panel;

    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let rect_for = |app: &App, target: PanelTarget| {
        app.layout
            .panel_targets
            .iter()
            .find(|(_, candidate)| *candidate == target)
            .map(|(rect, _)| *rect)
            .expect("cible cliquable")
    };

    for filter in [
        ActivityFilter::All,
        ActivityFilter::Tools,
        ActivityFilter::Errors,
    ] {
        let rect = rect_for(&app, PanelTarget::ActivityTab(filter));
        assert!(rect.width > 0);
        assert_eq!(
            app.layout.panel_target_at(rect.x, rect.y),
            Some(PanelTarget::ActivityTab(filter))
        );
    }

    let tools = rect_for(&app, PanelTarget::ActivityTab(ActivityFilter::Tools));
    let target = app.layout.panel_target_at(tools.x, tools.y).unwrap();
    assert_eq!(
        effects::apply_panel_target(&mut app, target),
        effects::PanelMouseAction::None
    );
    assert_eq!(app.activity.filter, ActivityFilter::Tools);
    assert_eq!(app.activity.selected, 0);
    // Seule l'entrée Tool reste visible avec ce filtre.
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let entry_targets: Vec<_> = app
        .layout
        .panel_targets
        .iter()
        .filter(|(_, target)| matches!(target, PanelTarget::ActivityEntry(_)))
        .collect();
    assert_eq!(entry_targets.len(), 1);
    assert_eq!(entry_targets[0].1, PanelTarget::ActivityEntry(0));

    let errors = rect_for(&app, PanelTarget::ActivityTab(ActivityFilter::Errors));
    let target = app.layout.panel_target_at(errors.x, errors.y).unwrap();
    effects::apply_panel_target(&mut app, target);
    assert_eq!(app.activity.filter, ActivityFilter::Errors);
    assert_eq!(app.activity.selected, 1);

    // Retour à "Tout" : la ligne longue de l'entrée 0 occupe plusieurs lignes
    // visuelles et les cibles des lignes suivantes restent alignées.
    let all = rect_for(&app, PanelTarget::ActivityTab(ActivityFilter::All));
    let target = app.layout.panel_target_at(all.x, all.y).unwrap();
    effects::apply_panel_target(&mut app, target);
    app.activity.selected = 0;
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let entry0 = rect_for(&app, PanelTarget::ActivityEntry(0));
    let entry1 = rect_for(&app, PanelTarget::ActivityEntry(1));
    assert!(entry0.height > 1, "le message long doit se replier");
    assert_eq!(
        app.layout.panel_target_at(entry0.x, entry0.y + 1),
        Some(PanelTarget::ActivityEntry(0))
    );
    assert_eq!(entry1.y, entry0.y + entry0.height);
    let target = app.layout.panel_target_at(entry1.x, entry1.y).unwrap();
    assert_eq!(
        effects::apply_panel_target(&mut app, target),
        effects::PanelMouseAction::ActivateActivity(1)
    );
    assert_eq!(app.activity.selected, 1);

    effects::handle_panel_scroll(&mut app, 3);
    assert_eq!(app.activity.selected, 2);
    effects::handle_panel_scroll(&mut app, -3);
    assert_eq!(app.activity.selected, 1);
}

#[test]
fn rendered_selection_extracts_transcript_and_composer_text() {
    use crate::selection::{CellPos, SelectionArea, TextSelection};

    let mut app = rich_app();
    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();

    let transcript = &app.layout.transcript_text;
    let needle: Vec<char> = "Test ajouté.".chars().collect();
    let (row_index, start_col) = transcript
        .rows
        .iter()
        .enumerate()
        .find_map(|(row_index, row)| {
            row.chars
                .windows(needle.len())
                .position(|window| window == needle.as_slice())
                .map(|col| (row_index, col))
        })
        .expect("ligne du message assistant");
    app.selection = Some(TextSelection {
        area: SelectionArea::Transcript,
        anchor: CellPos {
            row: row_index as u16,
            col: start_col as u16,
        },
        cursor: CellPos {
            row: row_index as u16,
            col: (start_col + needle.len() - 1) as u16,
        },
    });
    assert_eq!(app.selected_text().as_deref(), Some("Test ajouté."));
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();

    app.composer.set_text("Bonjour\nle monde");
    app.focus = Focus::Composer;
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let composer = &app.layout.composer_text;
    assert!(composer.rows.len() >= 2);
    assert_eq!(composer.rows[0].chars.iter().collect::<String>(), "Bonjour");
    assert_eq!(
        composer.rows[1].chars.iter().collect::<String>(),
        "le monde"
    );
    app.selection = Some(TextSelection {
        area: SelectionArea::Composer,
        anchor: CellPos { row: 0, col: 0 },
        cursor: CellPos {
            row: 1,
            col: composer.rows[1].display_width() - 1,
        },
    });
    assert_eq!(app.selected_text().as_deref(), Some("Bonjour\nle monde"));
}

#[test]
fn ctrl_c_copies_active_selection_instead_of_quitting() {
    use crate::selection::{CellPos, RenderedRow, RenderedTextArea, SelectionArea, TextSelection};
    use ratatui::layout::Rect;

    let mut app = sample_app();
    app.layout.transcript_text = RenderedTextArea {
        rect: Rect::new(0, 0, 20, 1),
        rows: vec![RenderedRow {
            chars: "hello".chars().collect(),
            prefix_cols: 0,
            separator_before: String::new(),
        }],
    };
    app.selection = Some(TextSelection {
        area: SelectionArea::Transcript,
        anchor: CellPos { row: 0, col: 0 },
        cursor: CellPos { row: 0, col: 4 },
    });
    let effects = crate::update::reduce(
        &mut app,
        crate::update::Action::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
    );
    assert!(!app.quit);
    assert!(matches!(
        effects.as_slice(),
        [crate::update::Effect::CopyText(text)] if text == "hello"
    ));

    app.selection = None;
    let effects = crate::update::reduce(
        &mut app,
        crate::update::Action::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
    );
    assert!(app.quit);
    assert!(effects.is_empty());
}

#[test]
fn ctrl_c_with_click_without_selection_quits() {
    use crate::selection::{CellPos, RenderedRow, RenderedTextArea, SelectionArea, TextSelection};
    use ratatui::layout::Rect;

    let mut app = sample_app();
    app.layout.transcript_text = RenderedTextArea {
        rect: Rect::new(0, 0, 20, 1),
        rows: vec![RenderedRow {
            chars: "hello".chars().collect(),
            prefix_cols: 0,
            separator_before: String::new(),
        }],
    };
    app.selection = Some(TextSelection {
        area: SelectionArea::Transcript,
        anchor: CellPos { row: 0, col: 1 },
        cursor: CellPos { row: 0, col: 1 },
    });
    let effects = crate::update::reduce(
        &mut app,
        crate::update::Action::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
    );
    assert!(app.quit);
    assert!(effects.is_empty());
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
fn transcript_shows_subagent_calls_by_default() {
    let mut app = rich_app();
    assert!(!app.show_tool_calls);
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Sous-agents"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("explorer"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("terminé"), "snapshot:\n{snapshot}");
    assert!(
        snapshot.contains("analyse terminée"),
        "snapshot:\n{snapshot}"
    );
    assert!(
        snapshot.contains("explorer  terminé — analyse terminée"),
        "snapshot:\n{snapshot}"
    );
    assert!(
        !snapshot.contains("outil edit_file"),
        "snapshot:\n{snapshot}"
    );

    app.show_tool_calls = true;
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Sous-agents"), "snapshot:\n{snapshot}");
    assert!(
        snapshot.contains("outil edit_file"),
        "snapshot:\n{snapshot}"
    );
}

#[test]
fn transcript_shows_running_subagent_by_run_and_hides_in_zen() {
    use rucher_protocol::{
        Message, MessageId, MessageRole, Run, RunId, RunStatus, SubagentInfo, SubagentStatus,
    };

    let mut app = sample_app();
    let thread_id = app.threads[0].id;
    let run_id = RunId::new();
    let other_run_id = RunId::new();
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
        message(run_id, MessageRole::User, "PROMPT_ACTIF", 100),
        message(other_run_id, MessageRole::User, "PROMPT_AUTRE", 300),
    ];
    detail.runs = vec![
        run(run_id, RunStatus::Running, 100),
        run(other_run_id, RunStatus::Completed, 300),
    ];
    detail.subagents = vec![
        SubagentInfo {
            id: "sub-actif".to_owned(),
            parent_run_id: Some(run_id),
            name: "explorer-actif".to_owned(),
            status: SubagentStatus::Running,
            summary: Some("TACHE_EN_COURS".to_owned()),
            transcript: Vec::new(),
        },
        SubagentInfo {
            id: "sub-autre".to_owned(),
            parent_run_id: Some(other_run_id),
            name: "agent-autre".to_owned(),
            status: SubagentStatus::Completed,
            summary: Some("TACHE_AUTRE_RUN".to_owned()),
            transcript: Vec::new(),
        },
    ];

    assert!(!app.show_tool_calls);
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Sous-agents"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("en cours"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("TACHE_EN_COURS"), "snapshot:\n{snapshot}");
    assert!(
        snapshot.contains("explorer-actif  en cours — TACHE_EN_COURS"),
        "snapshot:\n{snapshot}"
    );
    assert!(snapshot.contains("agent-autre"), "snapshot:\n{snapshot}");
    let position = |needle: &str| {
        snapshot
            .find(needle)
            .unwrap_or_else(|| panic!("{needle} absent:\n{snapshot}"))
    };
    assert!(position("PROMPT_ACTIF") < position("TACHE_EN_COURS"));
    assert!(
        position("TACHE_EN_COURS") < position("PROMPT_AUTRE"),
        "le sous-agent du run actif doit rester sous son run:\n{snapshot}"
    );
    assert!(position("PROMPT_AUTRE") < position("agent-autre"));
    assert!(position("agent-autre") < position("TACHE_AUTRE_RUN"));

    let subagent = &mut app.detail.as_mut().unwrap().subagents[0];
    subagent.status = SubagentStatus::Completed;
    subagent.summary = Some("RESULTAT_TERMINE".to_owned());
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("terminé"), "snapshot:\n{snapshot}");
    assert!(
        snapshot.contains("RESULTAT_TERMINE"),
        "snapshot:\n{snapshot}"
    );
    assert!(
        snapshot.contains("explorer-actif  terminé — RESULTAT_TERMINE"),
        "snapshot:\n{snapshot}"
    );

    app.zen_mode = true;
    let snapshot = render_snapshot(&mut app);
    assert!(!snapshot.contains("Sous-agents"), "snapshot:\n{snapshot}");
    assert!(
        !snapshot.contains("RESULTAT_TERMINE"),
        "snapshot:\n{snapshot}"
    );
    assert!(!snapshot.contains("agent-autre"), "snapshot:\n{snapshot}");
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

#[test]
fn activity_state_caps_entries_and_keeps_the_newest() {
    use crate::state::{ActivityState, MAX_ACTIVITY_ENTRIES};
    use rucher_protocol::{ActivityEntry, ActivityKind};
    let thread_id = ThreadId::new();
    let mut state = ActivityState::default();
    for index in 0..(MAX_ACTIVITY_ENTRIES + 25) {
        state.push(ActivityEntry {
            id: index as i64,
            thread_id: Some(thread_id),
            run_id: None,
            kind: ActivityKind::Tool,
            message: format!("entrée-{index}"),
            created_at: index as i64,
        });
    }
    assert_eq!(state.entries.len(), MAX_ACTIVITY_ENTRIES);
    assert_eq!(state.entries.first().unwrap().message, "entrée-25");
    assert_eq!(
        state.entries.last().unwrap().message,
        format!("entrée-{}", MAX_ACTIVITY_ENTRIES + 24)
    );

    state.set_entries(
        (0..(MAX_ACTIVITY_ENTRIES + 7))
            .map(|index| ActivityEntry {
                id: index as i64,
                thread_id: Some(thread_id),
                run_id: None,
                kind: ActivityKind::Tool,
                message: format!("chargée-{index}"),
                created_at: index as i64,
            })
            .collect(),
    );
    assert_eq!(state.entries.len(), MAX_ACTIVITY_ENTRIES);
    assert_eq!(state.entries.first().unwrap().message, "chargée-7");
}
