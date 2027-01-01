use super::*;
use crate::keymap::{Action, Keymap};
use crate::state::{
    FileNav, FilePromptAction, FilePromptState, FileState, Focus, Overlay, PaletteMode, Panel,
    SetupEditor, SetupTab,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use rucher_protocol::{
    AgentConfigSnapshot, AgentInfo, ConfigSnapshot, ModelInfo, ModelVariant, NotificationsConfig,
    Project, ProjectId, ProviderCapabilities, ProviderConfigSnapshot, ProviderInfo, RuntimeMode,
    ThreadDetail, ThreadId, ThreadStatus, ThreadSummary,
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

fn setup_sample_snapshot() -> ConfigSnapshot {
    ConfigSnapshot {
        path: "/home/dev/.config/rucher/config.toml".to_owned(),
        exists: true,
        parse_error: None,
        providers: vec![
            ProviderConfigSnapshot {
                id: "codex".to_owned(),
                label: "Codex CLI".to_owned(),
                description: "Codex app-server".to_owned(),
                enabled: true,
                command: None,
                args: Vec::new(),
                default_args: vec!["app-server".to_owned()],
                detected_program: Some("/usr/bin/codex".to_owned()),
                detected_source: Some("path".to_owned()),
                available: true,
                models: vec![ModelInfo::new("codex-1", "Codex 1").with_variants(vec![
                    ModelVariant::new("low", "Low"),
                    ModelVariant::new("high", "High"),
                ])],
            },
            ProviderConfigSnapshot {
                id: "opencode".to_owned(),
                label: "OpenCode".to_owned(),
                description: "OpenCode ACP (opencode acp)".to_owned(),
                enabled: false,
                command: None,
                args: Vec::new(),
                default_args: vec!["acp".to_owned()],
                detected_program: None,
                detected_source: None,
                available: false,
                models: Vec::new(),
            },
        ],
        agents: vec![
            AgentConfigSnapshot {
                id: "coder".to_owned(),
                name: "Coder".to_owned(),
                built_in: true,
                enabled: true,
                provider_id: Some("fake".to_owned()),
                model_id: Some("fake-fast".to_owned()),
                model_variant: Some("high".to_owned()),
                runtime_mode: Some(RuntimeMode::Auto),
            },
            AgentConfigSnapshot {
                id: "explorer".to_owned(),
                name: "Explorer".to_owned(),
                built_in: true,
                enabled: true,
                provider_id: None,
                model_id: None,
                model_variant: None,
                runtime_mode: Some(RuntimeMode::ReadOnly),
            },
        ],
        notifications: NotificationsConfig {
            desktop: false,
            long_run_seconds: 9,
            notify_permission: false,
            ..NotificationsConfig::default()
        },
    }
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
        pending_restore: None,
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
    app.setup.snapshot = Some(setup_sample_snapshot());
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
        Overlay::Setup,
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
    let items = commands::palette_items(&mut app);
    assert!(items.iter().any(|item| item.label.contains("Diff")));
    app.palette.query = "zzzz-introuvable".to_owned();
    let items = commands::palette_items(&mut app);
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

    let items = commands::palette_items(&mut app);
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
    let exit = commands::find_slash_command("exit").expect("commande /exit");
    assert_eq!(exit.name, "exit");
    assert_eq!(exit.action, commands::SlashAction::Command("quit"));
    assert_eq!(
        commands::find_slash_command("quit").map(|command| command.name),
        Some("exit")
    );
    assert_eq!(
        commands::find_slash_command("quit").map(|command| command.action),
        Some(commands::SlashAction::Command("quit"))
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
fn mention_query_detects_token_at_cursor() {
    use crate::commands::mention_query_at;

    // Début de texte, curseur en fin de token.
    let query = mention_query_at("@lib", 4).unwrap();
    assert_eq!(
        (query.query, query.token_start, query.token_end),
        ("lib", 0, 4)
    );
    // Juste après le `@` : requête vide, fin de token complète.
    let query = mention_query_at("@lib", 1).unwrap();
    assert_eq!(
        (query.query, query.token_start, query.token_end),
        ("", 0, 4)
    );
    // Milieu de token : requête jusqu'au curseur, remplacement jusqu'à la fin.
    let query = mention_query_at("@lib", 3).unwrap();
    assert_eq!(
        (query.query, query.token_start, query.token_end),
        ("li", 0, 4)
    );

    // Après un blanc, curseur au milieu du token.
    let text = "bonjour @src/li monde";
    let query = mention_query_at(text, "bonjour @src".len()).unwrap();
    assert_eq!(
        (query.query, query.token_start, query.token_end),
        ("src", 8, 15)
    );

    // Un `@` au milieu d'un mot ne déclenche rien.
    assert!(mention_query_at("foo@bar", 7).is_none());
    assert!(mention_query_at("foo@bar", 4).is_none());
    // Ni un curseur sur/s après un blanc, ni un texte vide.
    assert!(mention_query_at("bonjour ", 8).is_none());
    assert!(mention_query_at("", 0).is_none());
    assert!(mention_query_at("@lib suite", 5).is_none());

    // Token sur une ligne suivante d'un composer multi-ligne.
    let text = "première ligne\nvoir @guide.md la suite";
    let at = text.find("@guide").unwrap();
    let query = mention_query_at(text, at + 4).unwrap();
    assert_eq!(
        (query.query, query.token_start, query.token_end),
        ("gui", at, at + "@guide.md".len())
    );
}

#[test]
fn mention_suggestions_rank_exact_name_path_then_fuzzy() {
    let files: Vec<String> = [
        "src/libleak.txt",
        "libre/alpha.txt",
        "src/xlib.rs",
        "lxxixxb.txt",
        "docs/LIB",
        "unrelated.txt",
        "lib",
        "src/zzlibzz.txt",
    ]
    .iter()
    .map(|path| path.to_string())
    .collect();

    // Requête vide : tous les fichiers, dans l'ordre reçu.
    assert_eq!(
        commands::mention_suggestions(&files, ""),
        files.iter().map(String::as_str).collect::<Vec<_>>()
    );

    // Exact (nom) > nom préfixe > chemin préfixe > nom contient > fuzzy,
    // tri stable par (rang, ordre d'origine), insensible à la casse.
    let expected = vec![
        "docs/LIB",
        "lib",
        "src/libleak.txt",
        "libre/alpha.txt",
        "src/xlib.rs",
        "src/zzlibzz.txt",
        "lxxixxb.txt",
    ];
    assert_eq!(commands::mention_suggestions(&files, "lib"), expected);
    assert_eq!(commands::mention_suggestions(&files, "LIB"), expected);
    assert!(commands::mention_suggestions(&files, "qqqq").is_empty());
}

#[test]
fn composer_mention_menu_overlay_filters_files() {
    let mut app = sample_app();
    app.focus = Focus::Composer;
    app.mention_files.thread_id = Some(app.threads[0].id);
    app.mention_files.files = vec![
        "src/lib.rs".to_owned(),
        "src/main.rs".to_owned(),
        "docs/guide.md".to_owned(),
    ];
    app.composer.set_text("regarde @lib");
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Fichiers ("), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("src/lib.rs"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("@src/lib.rs"), "snapshot:\n{snapshot}");
    assert!(
        !snapshot.contains("docs/guide.md"),
        "fichier non correspondant visible:\n{snapshot}"
    );
    assert!(
        !snapshot.contains("src/main.rs"),
        "fichier non correspondant visible:\n{snapshot}"
    );

    app.composer.set_text("regarde @zzzz");
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Fichiers (0)"), "snapshot:\n{snapshot}");
    assert!(
        snapshot.contains("Aucun fichier correspondant"),
        "snapshot:\n{snapshot}"
    );

    // `foo@bar` ne déclenche pas le menu.
    app.composer.set_text("foo@bar");
    let snapshot = render_snapshot(&mut app);
    assert!(
        !snapshot.contains("Fichiers ("),
        "menu ouvert pour foo@bar:\n{snapshot}"
    );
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
    let items = commands::palette_items(&mut app);
    assert!(
        items
            .iter()
            .any(|item| item.label.contains("demo") && item.label.contains("(courant)"))
    );
    assert!(items.iter().any(|item| item.label.contains("other-app")));

    app.palette.query = "other-app".to_owned();
    let items = commands::palette_items(&mut app);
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
    app.queue_state.turns = vec![queued];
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
fn setup_overlay_renders_providers_agents_editors_and_inline_messages() {
    let mut app = sample_app();
    app.overlay = Overlay::Setup;
    app.setup.snapshot = Some(setup_sample_snapshot());

    // Onglet Providers : labels, CLI et état de détection.
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Configuration"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("[Providers]"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("Codex CLI"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("détecté:"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("non détecté"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("OpenCode"), "snapshot:\n{snapshot}");

    // Onglet Agents : id et résumé provider/modèle/variant.
    app.setup.tab = SetupTab::Agents;
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("[Agents]"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("coder"), "snapshot:\n{snapshot}");
    assert!(
        snapshot.contains("fake / fake-fast / high"),
        "snapshot:\n{snapshot}"
    );
    assert!(
        snapshot.contains("défaut du thread"),
        "snapshot:\n{snapshot}"
    );

    // Sous-éditeur CLI en saisie.
    app.setup.tab = SetupTab::Providers;
    app.setup.editor = Some(SetupEditor::ProviderCli {
        provider: 0,
        field: 1,
        input: Some("app-server --x".to_owned()),
    });
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Command"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("Args"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("app-server --x"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("valider"), "snapshot:\n{snapshot}");

    // Sous-éditeur agent avec chargement du catalogue et erreur inline.
    app.setup.editor = Some(SetupEditor::Agent {
        agent: 0,
        field: 1,
        input: None,
    });
    app.setup.catalog_loading_provider = Some("fake".to_owned());
    app.setup.catalog_error = Some("Catalogue modèles indisponible : test catalogue".to_owned());
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Provider"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("Modèle"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("Variant"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("Valider"), "snapshot:\n{snapshot}");
    assert!(snapshot.contains("chargement"), "snapshot:\n{snapshot}");
    assert!(
        snapshot.contains("Catalogue modèles indisponible"),
        "snapshot:\n{snapshot}"
    );

    // Messages inline de succès et d'erreur dans la liste.
    app.setup.editor = None;
    app.setup.catalog_error = None;
    app.setup.dirty = true;
    app.setup.message = Some("Configuration enregistrée".to_owned());
    app.setup.error = Some("Erreur inline de test".to_owned());
    let snapshot = render_snapshot(&mut app);
    assert!(
        snapshot.contains("Configuration enregistrée"),
        "snapshot:\n{snapshot}"
    );
    assert!(
        snapshot.contains("Erreur inline de test"),
        "snapshot:\n{snapshot}"
    );
    assert!(
        snapshot.contains("non enregistré"),
        "suffixe brouillon dans le titre:\n{snapshot}"
    );

    // Snapshot absent : affichage dégradé sans panic.
    app.setup.snapshot = None;
    app.setup.message = None;
    app.setup.error = None;
    app.setup.tab = SetupTab::Providers;
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Chargement"), "snapshot:\n{snapshot}");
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
    assert!(app.terminals.desired.0 >= 20 && app.terminals.desired.1 >= 5);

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

    // Panneau Diff avec beaucoup de fichiers : liste fenêtrée autour de la
    // sélection, indicateurs de débordement et patch visible sans défilement.
    use rucher_protocol::{DiffSummary, FileDiff, FileStatus};
    app.overlay = Overlay::None;
    app.panel = Panel::Diff;
    app.focus = Focus::Panel;
    app.diff.summary = Some(DiffSummary {
        files: (0..12)
            .map(|index| FileDiff {
                path: format!("crates/tui/src/render/panels/module_{index:02}.rs"),
                old_path: None,
                status: FileStatus::Modified,
                additions: 3,
                deletions: 1,
                binary: false,
                patch: Some(format!(
                    "@@ -12,7 +12,9 @@ fn exemple()\n contexte {index}\n-ancienne ligne\n+nouvelle ligne"
                )),
                truncated: false,
            })
            .collect(),
        total_additions: 36,
        total_deletions: 12,
    });
    app.diff.selected_file = 5;
    insta::assert_snapshot!("tui_panel_diff_window", render_snapshot(&mut app));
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
    // Changer de fichier remet le défilement du patch à zéro.
    app.diff.scroll = 6;
    assert_eq!(
        effects::apply_panel_target(&mut app, target),
        effects::PanelMouseAction::None
    );
    assert_eq!(app.diff.selected_file, 1);
    assert_eq!(app.diff.scroll, 0);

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

    // Le défilement du patch est indépendant de la liste et borné par le contenu.
    effects::scroll_diff_by(&mut app, 4);
    assert_eq!(app.diff.scroll, 4);
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    assert_eq!(app.diff.scroll, 0, "patch court : défilement borné");
    effects::scroll_diff_by(&mut app, -10);
    assert_eq!(app.diff.scroll, 0);

    // Avec un filtre, seules les cibles des fichiers visibles subsistent et une
    // cible masquée n'est jamais appliquée.
    app.diff.set_find(Some("main".to_owned()));
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let file_targets: Vec<_> = app
        .layout
        .panel_targets
        .iter()
        .filter(|(_, target)| matches!(target, PanelTarget::DiffFile(_)))
        .map(|(_, target)| *target)
        .collect();
    assert_eq!(file_targets, vec![PanelTarget::DiffFile(1)]);
    assert_eq!(
        effects::apply_panel_target(&mut app, PanelTarget::DiffFile(0)),
        effects::PanelMouseAction::None
    );
    assert_eq!(app.diff.selected_file, 1);
}

#[test]
fn diff_selection_follows_visible_files_and_resets_patch_scroll() {
    use crate::state::DiffState;
    use rucher_protocol::{DiffSummary, FileDiff, FileStatus};

    let file = |path: &str| FileDiff {
        path: path.to_owned(),
        old_path: None,
        status: FileStatus::Modified,
        additions: 1,
        deletions: 0,
        binary: false,
        patch: Some("@@ -1 +1 @@\n-avant\n+après".to_owned()),
        truncated: false,
    };
    let mut state = DiffState::default();
    state.set_summary(DiffSummary {
        files: vec![
            file("src/lib.rs"),
            file("docs/guide.md"),
            file("src/main.rs"),
        ],
        total_additions: 3,
        total_deletions: 3,
    });
    assert_eq!(state.selected_file, 0);
    assert_eq!(state.visible_indices(), vec![0, 1, 2]);

    // La navigation parcourt les fichiers visibles.
    assert!(state.move_selection(true));
    assert_eq!(state.selected_file, 1);
    state.scroll = 12;
    // Changer de fichier repart du début du patch.
    assert!(state.move_selection(true));
    assert_eq!(state.selected_file, 2);
    assert_eq!(state.scroll, 0);
    // Borne de liste : la sélection ne bouge plus.
    assert!(!state.move_selection(true));
    assert_eq!(state.selected_file, 2);
    assert!(state.move_selection(false));
    assert_eq!(state.selected_file, 1);

    // Un filtre qui masque la sélection la recale sur le premier fichier visible.
    state.set_find(Some("lib".to_owned()));
    assert_eq!(state.visible_indices(), vec![0]);
    assert_eq!(state.selected_file, 0);
    assert!(state.selected_file_entry().is_some());

    // Un fichier masqué ne peut pas être sélectionné (cible souris obsolète).
    assert!(!state.select_file(2));
    assert_eq!(state.selected_file, 0);

    // Filtre sans résultat : aucune sélection valide.
    state.set_find(Some("zzz".to_owned()));
    assert!(state.visible_indices().is_empty());
    assert_eq!(state.selected_file, 0);
    assert!(state.selected_file_entry().is_none());

    // Filtre vidé : tous les fichiers redeviennent visibles.
    state.set_find(None);
    assert_eq!(state.visible_indices(), vec![0, 1, 2]);

    // Un rechargement conserve le fichier sélectionné s'il existe encore.
    state.select_file(2);
    state.set_summary(DiffSummary {
        files: vec![file("docs/guide.md"), file("src/main.rs")],
        total_additions: 2,
        total_deletions: 0,
    });
    assert_eq!(state.selected_file, 1);
    state.set_summary(DiffSummary {
        files: vec![file("autre.rs")],
        total_additions: 1,
        total_deletions: 0,
    });
    assert_eq!(state.selected_file, 0);
}

#[test]
fn diff_state_keeps_commit_hash_and_reload_target() {
    use crate::state::{DiffReload, DiffState};
    use rucher_protocol::{CheckpointId, DiffScope};

    let mut state = DiffState::default();
    assert_eq!(
        state.reload_target(),
        DiffReload::Scope(DiffScope::Uncommitted)
    );

    // Le commit affiché est mémorisé : `r` recharge ce commit précis.
    state.scope = DiffScope::Commit;
    state.commit = Some("4f2c1d9a8b7e6f5a".to_owned());
    assert_eq!(
        state.reload_target(),
        DiffReload::Commit("4f2c1d9a8b7e6f5a".to_owned())
    );

    // Sans hash mémorisé, le rechargement repasse par la liste des commits.
    state.commit = None;
    assert_eq!(state.reload_target(), DiffReload::Commits);
    state.commit = Some(String::new());
    assert_eq!(state.reload_target(), DiffReload::Commits);

    // Un diff de checkpoint garde son contexte au rechargement.
    let checkpoint = CheckpointId::new();
    state.checkpoint = Some(checkpoint);
    assert_eq!(state.reload_target(), DiffReload::Checkpoint(checkpoint));
}

#[test]
fn next_diff_scope_skips_turn_without_checkpoint() {
    use crate::state::{DiffScopeStep, next_diff_scope};
    use rucher_protocol::DiffScope;

    assert_eq!(
        next_diff_scope(DiffScope::Uncommitted, true),
        DiffScopeStep {
            scope: DiffScope::Turn,
            skipped: None
        }
    );
    // Sans checkpoint, « dernier tour » est sauté sans bloquer le cycle.
    assert_eq!(
        next_diff_scope(DiffScope::Uncommitted, false),
        DiffScopeStep {
            scope: DiffScope::Branch,
            skipped: Some(DiffScope::Turn)
        }
    );
    assert_eq!(
        next_diff_scope(DiffScope::Turn, true).scope,
        DiffScope::Branch
    );
    assert_eq!(
        next_diff_scope(DiffScope::Branch, false).scope,
        DiffScope::Commit
    );
    // Le cycle repart toujours du diff non commité après un commit.
    assert_eq!(
        next_diff_scope(DiffScope::Commit, false),
        DiffScopeStep {
            scope: DiffScope::Uncommitted,
            skipped: None
        }
    );
}

#[test]
fn diff_panel_keeps_selected_patch_visible_with_many_files() {
    use crate::state::PanelTarget;
    use rucher_protocol::{DiffSummary, FileDiff, FileStatus};

    let mut app = rich_app();
    let files: Vec<FileDiff> = (0..40)
        .map(|index| FileDiff {
            path: format!("src/module_{index:02}.rs"),
            old_path: None,
            status: FileStatus::Modified,
            additions: 1,
            deletions: 1,
            binary: false,
            patch: Some(format!("@@ -1 +1 @@\n-avant {index}\n+après {index}")),
            truncated: false,
        })
        .collect();
    app.diff.summary = Some(DiffSummary {
        files,
        total_additions: 40,
        total_deletions: 40,
    });
    app.diff.selected_file = 20;
    app.panel = Panel::Diff;
    app.focus = Focus::Panel;

    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let inner = app.layout.panel_inner.expect("zone interne du panneau");
    let text = rendered_text(&terminal);

    // La liste est bornée : le patch du fichier sélectionné est visible sans
    // défilement, sous la liste.
    assert_eq!(app.diff.scroll, 0);
    assert!(
        text.contains("+après 20"),
        "patch du fichier sélectionné visible:\n{text}"
    );
    let file_rects: Vec<_> = app
        .layout
        .panel_targets
        .iter()
        .filter(|(_, target)| matches!(target, PanelTarget::DiffFile(_)))
        .map(|(rect, target)| (*rect, *target))
        .collect();
    assert!(file_rects.len() <= 8, "liste bornée : {file_rects:?}");
    let selected_rect = file_rects
        .iter()
        .find(|(_, target)| *target == PanelTarget::DiffFile(20))
        .map(|(rect, _)| *rect)
        .expect("fichier sélectionné dans la fenêtre");
    assert!(selected_rect.y >= inner.y && selected_rect.bottom() <= inner.bottom());
    let list_bottom = file_rects
        .iter()
        .map(|(rect, _)| rect.bottom())
        .max()
        .unwrap_or(inner.y);
    assert!(
        list_bottom < inner.bottom(),
        "le patch doit disposer d'une zone sous la liste"
    );
    // Indicateurs discrets de débordement.
    assert!(
        text.contains('↑') || text.contains('↓'),
        "snapshot:\n{text}"
    );

    // La molette fait défiler le patch, pas la liste : la sélection reste visible.
    effects::handle_panel_scroll(&mut app, 3);
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let selected_rect = app
        .layout
        .panel_targets
        .iter()
        .find(|(_, target)| *target == PanelTarget::DiffFile(20))
        .map(|(rect, _)| *rect)
        .expect("fichier sélectionné toujours listé");
    assert!(selected_rect.y >= inner.y && selected_rect.bottom() <= inner.bottom());

    // Panneau étroit et peu haut : la liste se réduit, la sélection reste dans
    // la fenêtre et le rendu ne déborde pas.
    let mut narrow = Terminal::new(TestBackend::new(76, 18)).unwrap();
    narrow.draw(|frame| render::draw(frame, &mut app)).unwrap();
    let narrow_inner = app.layout.panel_inner.expect("zone interne du panneau");
    let narrow_selected = app
        .layout
        .panel_targets
        .iter()
        .find(|(_, target)| *target == PanelTarget::DiffFile(20))
        .map(|(rect, _)| *rect)
        .expect("fichier sélectionné listé dans le panneau étroit");
    assert!(
        narrow_selected.y >= narrow_inner.y && narrow_selected.bottom() <= narrow_inner.bottom(),
        "rect {narrow_selected:?} hors de {narrow_inner:?}"
    );
    assert!(rendered_text(&narrow).contains("non commité"));
}

#[test]
fn diff_panel_reports_filter_without_match() {
    use rucher_protocol::DiffSummary;

    let mut app = rich_app();
    app.diff.summary = Some(DiffSummary {
        files: app.diff.summary.take().unwrap().files,
        total_additions: 2,
        total_deletions: 1,
    });
    app.diff.set_find(Some("introuvable".to_owned()));
    app.panel = Panel::Diff;
    app.focus = Focus::Panel;

    let snapshot = render_snapshot(&mut app);
    assert!(
        snapshot.contains("Aucun fichier ne correspond au filtre"),
        "snapshot:\n{snapshot}"
    );
    assert!(snapshot.contains("0/1 fichiers"), "snapshot:\n{snapshot}");
}

#[test]
fn selected_project_git_flag_drives_git_operations() {
    let mut app = sample_app();
    assert!(app.selected_project_is_git());
    app.projects[0].is_git = false;
    assert!(!app.selected_project_is_git());
    // Projet introuvable : le serveur reste seul juge.
    app.projects.clear();
    assert!(app.selected_project_is_git());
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
    // À la racine (`dir = None`), `Répertoire racine` occupe la ligne 0,
    // `src` la ligne 1 et `README.md` la ligne 2.
    let root = app
        .layout
        .panel_targets
        .iter()
        .find(|(_, target)| *target == PanelTarget::FilesEntry(0))
        .map(|(rect, _)| *rect)
        .expect("cible de la racine");
    let readme = app
        .layout
        .panel_targets
        .iter()
        .find(|(_, target)| *target == PanelTarget::FilesEntry(2))
        .map(|(rect, _)| *rect)
        .expect("cible du fichier README");
    assert!(root.y < readme.y);
    assert_eq!(
        app.layout.panel_target_at(readme.x, readme.y),
        Some(PanelTarget::FilesEntry(2))
    );
    let target = app.layout.panel_target_at(readme.x, readme.y).unwrap();
    assert_eq!(
        effects::apply_panel_target(&mut app, target),
        effects::PanelMouseAction::OpenFile(2)
    );
    assert_eq!(app.files.selected, 2);

    effects::handle_panel_scroll(&mut app, -3);
    assert_eq!(app.files.selected, 1);
    effects::handle_panel_scroll(&mut app, 3);
    assert_eq!(app.files.selected, 2);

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
fn file_state_navigation_helpers() {
    use rucher_protocol::FileEntry;

    fn entry(path: &str) -> FileEntry {
        FileEntry {
            name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            path: path.to_owned(),
            is_dir: false,
            size: 0,
            ignored: false,
        }
    }

    let mut files = FileState {
        entries: vec![entry("src/lib.rs"), entry("README.md")],
        ..Default::default()
    };

    // Racine : seul `Répertoire racine` est proposé.
    assert_eq!(files.dir, None);
    assert_eq!(files.parent_dir(), None);
    assert!(!files.has_parent());
    assert_eq!(files.nav_count(), 1);
    assert_eq!(files.nav_entry(0), Some(FileNav::Root));
    assert_eq!(FileNav::Root.label(), "Répertoire racine");
    assert_eq!(files.nav_entry(1), None);
    assert_eq!(files.total_rows(), 3);
    assert_eq!(files.entry_at(0), None);
    assert_eq!(
        files.entry_at(1).map(|entry| entry.path.as_str()),
        Some("src/lib.rs")
    );
    assert_eq!(
        files.entry_at(2).map(|entry| entry.path.as_str()),
        Some("README.md")
    );
    assert_eq!(files.entry_at(3), None);
    files.selected = 0;
    assert_eq!(files.selected_entry(), None);
    files.selected = 2;
    assert_eq!(
        files.selected_entry().map(|entry| entry.path.as_str()),
        Some("README.md")
    );

    // Répertoire vide : assimilé à la racine.
    files.dir = Some(String::new());
    assert_eq!(files.parent_dir(), None);
    assert_eq!(files.nav_count(), 1);

    // Premier niveau : le parent est la racine (`Some("")`).
    files.dir = Some("src".to_owned());
    assert_eq!(files.parent_dir().as_deref(), Some(""));
    assert!(files.has_parent());
    assert_eq!(files.nav_count(), 2);
    assert_eq!(files.nav_entry(1), Some(FileNav::Parent));
    assert_eq!(FileNav::Parent.label(), "Répertoire précédent");
    assert_eq!(files.total_rows(), 4);
    assert_eq!(files.entry_at(1), None);
    assert_eq!(
        files.entry_at(2).map(|entry| entry.path.as_str()),
        Some("src/lib.rs")
    );
    files.selected = 1;
    assert_eq!(files.selected_entry(), None);

    // Sous-dossier : le parent est le dossier précédent.
    files.dir = Some("src/sub".to_owned());
    assert_eq!(files.parent_dir().as_deref(), Some("src"));
    assert_eq!(files.nav_count(), 2);
}

#[test]
fn files_panel_lists_navigation_entries_at_top() {
    use rucher_protocol::FileEntry;

    let mut app = rich_app();
    app.files = Default::default();
    app.files.entries = vec![FileEntry {
        name: "lib.rs".to_owned(),
        path: "src/sub/lib.rs".to_owned(),
        is_dir: false,
        size: 0,
        ignored: false,
    }];
    app.files.dir = Some("src/sub".to_owned());
    app.panel = Panel::Files;
    app.focus = Focus::Panel;

    let snapshot = render_snapshot(&mut app);
    let root = snapshot
        .find("Répertoire racine")
        .expect("entrée racine en tête de liste");
    let parent = snapshot
        .find("Répertoire précédent")
        .expect("entrée parent en tête de liste");
    let file = snapshot.find("src/sub/lib.rs").expect("fichier listé");
    assert!(root < parent, "snapshot:\n{snapshot}");
    assert!(parent < file, "snapshot:\n{snapshot}");

    // À la racine, `Répertoire précédent` n'apparaît pas.
    app.files.dir = None;
    let snapshot = render_snapshot(&mut app);
    assert!(
        snapshot.contains("Répertoire racine"),
        "snapshot:\n{snapshot}"
    );
    assert!(
        !snapshot.contains("Répertoire précédent"),
        "snapshot:\n{snapshot}"
    );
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

    // Une cible devenue obsolète (entrée masquée par le filtre) n'active rien.
    app.activity.filter = ActivityFilter::Tools;
    assert_eq!(
        effects::apply_panel_target(&mut app, PanelTarget::ActivityEntry(2)),
        effects::PanelMouseAction::None
    );
    assert_eq!(app.activity.selected, 0);
}

#[test]
fn activity_icons_and_glyphs_are_single_width() {
    use unicode_width::UnicodeWidthStr;
    for glyph in ["▎", "⚙", "✕", "⚠", "✓", "◆", "●", "✦", "•", "…", "─", "↵"]
    {
        assert_eq!(
            UnicodeWidthStr::width(glyph),
            1,
            "le glyphe {glyph} doit occuper une colonne"
        );
    }
}

#[test]
fn activity_panel_keeps_selection_visible_while_navigating() {
    use crate::state::PanelTarget;
    use rucher_protocol::{ActivityEntry, ActivityKind};

    let mut app = rich_app();
    let thread_id = app.threads[0].id;
    app.activity.entries = (0..60)
        .map(|index| ActivityEntry {
            id: index as i64 + 1000,
            thread_id: Some(thread_id),
            run_id: None,
            kind: ActivityKind::Tool,
            message: format!("outil {index} sur src/fichier_{index}.rs"),
            created_at: index as i64,
        })
        .collect();
    app.activity.selected = 0;
    app.panel = Panel::Activity;
    app.focus = Focus::Panel;

    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let inner = app.layout.panel_inner.expect("zone interne du panneau");
    let selected_rect = |app: &App| {
        app.layout
            .panel_targets
            .iter()
            .find(|(_, target)| *target == PanelTarget::ActivityEntry(app.activity.selected))
            .map(|(rect, _)| *rect)
            .unwrap_or_else(|| panic!("entrée {} sans cible", app.activity.selected))
    };

    // La molette descend d'une entrée à la fois : la sélection reste visible.
    for expected in 1..60 {
        effects::handle_panel_scroll(&mut app, 3);
        assert_eq!(app.activity.selected, expected);
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();
        let rect = selected_rect(&app);
        assert!(
            rect.y >= inner.y && rect.bottom() <= inner.bottom(),
            "entrée {expected} hors du panneau (rect {rect:?}, zone {inner:?})"
        );
    }
    assert!(app.activity.scroll > 0, "la liste doit avoir défilée");
    assert!(rendered_text(&terminal).contains("src/fichier_59.rs"));

    // Remontée : la sélection reste visible et le défilement suit.
    for _ in 0..59 {
        effects::handle_panel_scroll(&mut app, -3);
        terminal
            .draw(|frame| render::draw(frame, &mut app))
            .unwrap();
        let rect = selected_rect(&app);
        assert!(rect.y >= inner.y && rect.bottom() <= inner.bottom());
    }
    assert_eq!(app.activity.selected, 0);
    assert_eq!(app.activity.scroll, 0);
}

#[test]
fn activity_selection_is_normalized_after_filter_reload_and_push() {
    use crate::state::{ActivityFilter, ActivityState};
    use rucher_protocol::{ActivityEntry, ActivityKind};

    let thread_id = ThreadId::new();
    let entry = |id: i64, kind: ActivityKind| ActivityEntry {
        id,
        thread_id: Some(thread_id),
        run_id: None,
        kind,
        message: format!("entrée {id}"),
        created_at: id,
    };

    let mut state = ActivityState::default();
    state.set_entries(vec![
        entry(1, ActivityKind::Tool),
        entry(2, ActivityKind::Error),
        entry(3, ActivityKind::Checkpoint),
        entry(4, ActivityKind::ProviderStderr),
    ]);
    // Au chargement, la plus récente entrée visible est sélectionnée.
    assert_eq!(state.selected, 3);

    // Changement de filtre : une sélection masquée est recalée sur la première visible.
    state.filter = ActivityFilter::Tools;
    state.normalize_selection();
    assert_eq!(state.selected, 0);
    state.filter = ActivityFilter::Errors;
    state.normalize_selection();
    assert_eq!(state.selected, 1);
    assert!(state.selected_entry().is_some());

    // Ajout en queue de liste : la sélection suit si elle y était déjà.
    state.filter = ActivityFilter::All;
    state.selected = 3;
    state.push(entry(5, ActivityKind::Tool));
    assert_eq!(state.selected, 4);

    // Ajout alors que l'utilisateur a quitté la queue : la sélection ne bouge pas.
    state.selected = 1;
    state.push(entry(6, ActivityKind::Info));
    assert_eq!(state.selected, 1);

    // Rechargement : l'entrée sélectionnée est conservée si elle existe encore.
    state.selected = 5; // entrée 6
    state.set_entries(vec![
        entry(2, ActivityKind::Error),
        entry(6, ActivityKind::Info),
        entry(7, ActivityKind::Tool),
    ]);
    assert_eq!(state.selected, 1);

    // Sinon, la plus récente entrée visible est sélectionnée.
    state.set_entries(vec![entry(10, ActivityKind::Tool)]);
    assert_eq!(state.selected, 0);

    // Une sélection hors bornes ne casse rien.
    state.selected = 99;
    state.normalize_selection();
    assert_eq!(state.selected, 0);
}

#[test]
fn activity_errors_filter_includes_provider_stderr() {
    use crate::state::{ActivityFilter, PanelTarget};
    use rucher_protocol::{ActivityEntry, ActivityKind};

    let mut app = rich_app();
    let thread_id = app.threads[0].id;
    app.activity.entries = vec![
        ActivityEntry {
            id: 1,
            thread_id: Some(thread_id),
            run_id: None,
            kind: ActivityKind::Tool,
            message: "outil lecture".to_owned(),
            created_at: 1,
        },
        ActivityEntry {
            id: 2,
            thread_id: Some(thread_id),
            run_id: None,
            kind: ActivityKind::ProviderStderr,
            message: "provider: sortie d'erreur".to_owned(),
            created_at: 2,
        },
    ];
    app.activity.filter = ActivityFilter::Errors;
    app.panel = Panel::Activity;
    app.focus = Focus::Panel;

    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();

    // Le filtre Erreurs couvre `Error` et `ProviderStderr`.
    assert_eq!(app.activity.filter.count(&app.activity.entries), 1);
    assert_eq!(app.activity.selected, 1);
    let entries: Vec<_> = app
        .layout
        .panel_targets
        .iter()
        .filter(|(_, target)| matches!(target, PanelTarget::ActivityEntry(_)))
        .map(|(_, target)| *target)
        .collect();
    assert_eq!(entries, vec![PanelTarget::ActivityEntry(1)]);
    assert!(rendered_text(&terminal).contains("provider:"));
}

#[test]
fn activity_messages_are_cleaned_and_wrapped_inside_the_panel() {
    use crate::state::PanelTarget;
    use rucher_protocol::{ActivityEntry, ActivityKind};

    let mut app = rich_app();
    let thread_id = app.threads[0].id;
    app.activity.entries = vec![
        ActivityEntry {
            id: 1,
            thread_id: Some(thread_id),
            run_id: None,
            kind: ActivityKind::Tool,
            message: "première ligne\nseconde ligne\tavec tabulation".to_owned(),
            created_at: 1,
        },
        ActivityEntry {
            id: 2,
            thread_id: Some(thread_id),
            run_id: None,
            kind: ActivityKind::Error,
            message: format!("mot très long {} fin", "x".repeat(200)),
            created_at: 2,
        },
    ];
    app.activity.selected = 0;
    app.panel = Panel::Activity;
    app.focus = Focus::Panel;

    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();
    let inner = app.layout.panel_inner.expect("zone interne du panneau");
    let text = rendered_text(&terminal);

    // Les retours à la ligne internes sont nettoyés (un message brut aurait collé
    // « première ligne » et « seconde ligne » sans espace).
    assert!(text.contains("première ligne seconde"));
    assert!(text.contains("ligne avec tabulation"));
    assert!(!text.contains('\n'));
    assert!(!text.contains('\t'));

    // Chaque entrée tient dans le panneau, sur au plus trois lignes, et les
    // cibles cliquables restent contiguës.
    let rects: Vec<_> = app
        .layout
        .panel_targets
        .iter()
        .filter(|(_, target)| matches!(target, PanelTarget::ActivityEntry(_)))
        .map(|(rect, _)| *rect)
        .collect();
    assert_eq!(rects.len(), 2);
    for rect in &rects {
        assert!(rect.height >= 1 && rect.height <= 3, "rect {rect:?}");
        assert!(rect.x >= inner.x && rect.right() <= inner.right());
        assert!(rect.y >= inner.y && rect.bottom() <= inner.bottom());
    }
    assert_eq!(rects[1].y, rects[0].y + rects[0].height);
    // Le message trop long est tronqué proprement.
    assert!(text.contains('…'));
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
fn ctrl_c_copies_active_selection_and_never_quits() {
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
    assert!(!app.quit);
    assert!(effects.is_empty());
}

#[test]
fn ctrl_c_with_click_without_selection_does_not_quit() {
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
    assert!(!app.quit);
    assert!(effects.is_empty());
}

#[test]
fn ctrl_c_copies_composer_text_without_selection_and_never_quits() {
    let mut app = sample_app();
    app.focus = Focus::Composer;
    app.composer.set_text("brouillon à copier");
    let effects = crate::update::reduce(
        &mut app,
        crate::update::Action::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
    );
    assert!(!app.quit);
    assert!(matches!(
        effects.as_slice(),
        [crate::update::Effect::CopyText(text)] if text == "brouillon à copier"
    ));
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
        app.stream_render_cache
            .get(&run_id)
            .map(|entry| entry.fingerprint),
        Some(crate::state::content_fingerprint("Bonjour"))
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
        app.stream_render_cache
            .get(&run_id)
            .map(|entry| entry.fingerprint),
        Some(crate::state::content_fingerprint("Bonjour !"))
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
        },
        SubagentInfo {
            id: "sub-autre".to_owned(),
            parent_run_id: Some(other_run_id),
            name: "agent-autre".to_owned(),
            status: SubagentStatus::Completed,
            summary: Some("TACHE_AUTRE_RUN".to_owned()),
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

#[test]
fn transcript_exposes_clickable_file_references() {
    use rucher_protocol::{Message, MessageId, MessageRole};

    let mut app = sample_app();
    let thread_id = app.threads[0].id;
    app.detail.as_mut().unwrap().messages.push(Message {
        id: MessageId::new(),
        thread_id,
        run_id: None,
        role: MessageRole::Assistant,
        content: "Voir [src/lib.rs](src/lib.rs) et docs/tui.md puis https://example.com/x.rs"
            .to_owned(),
        usage: None,
        attachments: Vec::new(),
        created_at: 0,
    });

    let mut terminal = Terminal::new(TestBackend::new(120, 36)).unwrap();
    terminal
        .draw(|frame| render::draw(frame, &mut app))
        .unwrap();

    let links = &app.layout.transcript_file_links;
    assert!(!links.is_empty(), "aucune référence cliquable rendue");
    let paths: Vec<&str> = links
        .iter()
        .map(|(_, target)| target.path.as_str())
        .collect();
    assert!(paths.contains(&"src/lib.rs"), "{paths:?}");
    assert!(paths.contains(&"docs/tui.md"), "{paths:?}");
    assert!(
        !paths.iter().any(|path| path.contains("example.com")),
        "{paths:?}"
    );
    for (rect, target) in links.clone() {
        assert_eq!(
            app.layout.transcript_file_link_at(rect.x, rect.y),
            Some(target),
            "rect appliqué : {rect:?}"
        );
    }
}

#[test]
fn markdown_cache_rerenders_on_equal_length_edit_and_theme_reload() {
    use rucher_protocol::{Message, MessageId, MessageRole};

    let mut app = sample_app();
    let thread_id = app.threads[0].id;
    let message_id = MessageId::new();
    app.detail.as_mut().unwrap().messages.push(Message {
        id: message_id,
        thread_id,
        run_id: None,
        role: MessageRole::Assistant,
        content: "Réponse alpha".to_owned(),
        usage: None,
        attachments: Vec::new(),
        created_at: 9_999_999,
    });
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Réponse alpha"), "{snapshot}");
    let entry = app.render_cache.get(&message_id).expect("cache rempli");
    assert_eq!(
        entry.fingerprint,
        crate::state::content_fingerprint("Réponse alpha")
    );

    // Édition à longueur égale : l'ancienne entrée ne doit pas être servie.
    app.detail
        .as_mut()
        .unwrap()
        .messages
        .iter_mut()
        .find(|message| message.id == message_id)
        .unwrap()
        .content = "Réponse omega".to_owned();
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Réponse omega"), "{snapshot}");
    assert!(!snapshot.contains("Réponse alpha"), "{snapshot}");
    assert_eq!(
        app.render_cache.get(&message_id).unwrap().fingerprint,
        crate::state::content_fingerprint("Réponse omega")
    );

    // Rechargement de thème : vidage explicite des caches puis re-rendu.
    app.theme.accent = ratatui::style::Color::Rgb(1, 2, 3);
    app.clear_render_caches();
    assert_eq!(app.render_cache.len(), 0);
    assert_eq!(app.transcript_heights.len(), 0);
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Réponse omega"), "{snapshot}");
    assert_eq!(
        app.render_cache.get(&message_id).unwrap().theme_key,
        crate::state::theme_fingerprint(&app.theme)
    );

    // Changement de thème sans vidage : la clé par thème force le re-rendu.
    app.theme.accent = ratatui::style::Color::Rgb(4, 5, 6);
    let snapshot = render_snapshot(&mut app);
    assert!(snapshot.contains("Réponse omega"), "{snapshot}");
    assert_eq!(
        app.render_cache.get(&message_id).unwrap().theme_key,
        crate::state::theme_fingerprint(&app.theme)
    );
}

#[tokio::test(start_paused = true)]
async fn tick_interval_guarantees_flush_under_continuous_deltas() {
    use rucher_protocol::{DeltaKind, RunId};

    let mut interval = crate::tick_interval();
    // Premier tick immédiat, consommé par la boucle avant sélection.
    interval.tick().await;
    assert!(
        tokio::time::timeout(Duration::from_millis(1), interval.tick())
            .await
            .is_err(),
        "pas de tick avant 120 ms"
    );
    tokio::time::advance(Duration::from_millis(120)).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(5), interval.tick())
            .await
            .is_ok(),
        "tick à 120 ms"
    );

    // Flux continu de deltas entre deux ticks : tout est flushé au tick.
    let mut app = sample_app();
    let run_id = RunId::new();
    let mut expected = String::new();
    for index in 0..50 {
        let chunk = format!("mot{index} ");
        expected.push_str(&chunk);
        app.push_delta(run_id, DeltaKind::Text, &chunk);
    }
    assert!(!app.streaming.contains_key(&run_id));
    let _ = crate::update::reduce(&mut app, crate::update::Action::Tick);
    assert_eq!(
        app.streaming.get(&run_id).map(String::as_str),
        Some(expected.as_str())
    );

    // Après une longue pause, les ticks manqués sont sautés (un seul tick
    // rattrapé, pas une rafale).
    tokio::time::advance(Duration::from_millis(600)).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(5), interval.tick())
            .await
            .is_ok(),
        "un tick rattrapé après la pause"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(1), interval.tick())
            .await
            .is_err(),
        "les ticks manqués restants sont sautés"
    );
}

#[test]
fn run_delta_notifications_do_not_trigger_immediate_redraw() {
    use rucher_protocol::{Notification, NotificationMethod};

    assert!(!crate::notification_triggers_redraw(&Notification::empty(
        NotificationMethod::RunDelta
    )));
    assert!(crate::notification_triggers_redraw(&Notification::empty(
        NotificationMethod::ThreadUpdated
    )));
    assert!(crate::notification_triggers_redraw(&Notification::empty(
        NotificationMethod::RunCompleted
    )));
}

#[test]
fn diff_filter_cache_invalidates_on_filter_and_summary_change() {
    use crate::state::DiffState;
    use rucher_protocol::{DiffSummary, FileDiff, FileStatus};

    let file = |path: &str, patch: &str| FileDiff {
        path: path.to_owned(),
        old_path: None,
        status: FileStatus::Modified,
        additions: 1,
        deletions: 0,
        binary: false,
        patch: Some(patch.to_owned()),
        truncated: false,
    };
    let mut state = DiffState::default();
    state.set_summary(DiffSummary {
        files: vec![file("a.rs", "+TODO fix"), file("b.rs", "+rien ici")],
        total_additions: 2,
        total_deletions: 0,
    });
    state.set_find(Some("todo".to_owned()));
    assert_eq!(state.visible_indices(), vec![0]);
    assert!(state.matches(&state.summary.as_ref().unwrap().files[0]));
    assert!(!state.matches(&state.summary.as_ref().unwrap().files[1]));

    // Remplacement direct du résumé (édition à longueur égale des patchs) :
    // les résultats mis en cache ne doivent pas être servis.
    state.summary = Some(DiffSummary {
        files: vec![file("a.rs", "+DONE fix"), file("b.rs", "+TODO fix")],
        total_additions: 2,
        total_deletions: 0,
    });
    assert_eq!(state.visible_indices(), vec![1]);

    // Changement de filtre : l'aiguille normalisée est recalculée.
    state.set_find(Some("done".to_owned()));
    assert_eq!(state.visible_indices(), vec![0]);

    // Nouveau résumé via l'API : le filtre courant s'applique au nouveau jeu.
    state.set_summary(DiffSummary {
        files: vec![file("c.rs", "+TODO ailleurs")],
        total_additions: 1,
        total_deletions: 0,
    });
    assert!(state.visible_indices().is_empty());
    state.set_find(Some("todo".to_owned()));
    assert_eq!(state.visible_indices(), vec![0]);
}

#[test]
fn palette_items_are_cached_until_context_changes() {
    let mut app = sample_app();
    let first = commands::palette_items(&mut app).as_ptr();
    let second = commands::palette_items(&mut app).as_ptr();
    assert_eq!(first, second, "le cache doit éviter la reconstruction");

    app.threads[0].title = "Titre changé pour la palette".to_owned();
    let items = commands::palette_items(&mut app);
    assert!(
        items
            .iter()
            .any(|item| item.label == "Titre changé pour la palette"),
        "le cache doit refléter le titre modifié"
    );

    app.palette.query = "zzzzz".to_owned();
    let items = commands::palette_items(&mut app);
    assert!(
        items
            .iter()
            .all(|item| item.kind == crate::state::PaletteItemKind::SearchAll("zzzzz".to_owned())),
        "requête sans résultat : seule la recherche globale reste"
    );
}

#[test]
fn resolve_file_link_path_handles_relative_and_workspace_absolute_paths() {
    use crate::markdown::FileLinkTarget;

    // `sample_app` : projet `D:\demo`, racine du workspace via le détail.
    let app = sample_app();
    let target = |path: &str| FileLinkTarget {
        path: path.to_owned(),
        line: None,
    };
    assert_eq!(
        effects::resolve_file_link_path(&app, &target("src/lib.rs")).as_deref(),
        Some("src/lib.rs")
    );
    assert_eq!(
        effects::resolve_file_link_path(&app, &target("./src/lib.rs")).as_deref(),
        Some("src/lib.rs")
    );
    assert_eq!(
        effects::resolve_file_link_path(&app, &target("src/../lib.rs")).as_deref(),
        Some("lib.rs")
    );
    assert_eq!(
        effects::resolve_file_link_path(&app, &target("../outside.rs")),
        None
    );
    assert_eq!(
        effects::resolve_file_link_path(&app, &target("src/../../outside.rs")),
        None
    );
    assert_eq!(
        effects::resolve_file_link_path(&app, &target("D:/demo/src/lib.rs")).as_deref(),
        Some("src/lib.rs")
    );
    assert_eq!(
        effects::resolve_file_link_path(&app, &target(r"D:\demo\src\lib.rs")).as_deref(),
        Some("src/lib.rs")
    );
    assert_eq!(
        effects::resolve_file_link_path(&app, &target("d:/DEMO/src/lib.rs")).as_deref(),
        Some("src/lib.rs")
    );
    assert_eq!(
        effects::resolve_file_link_path(&app, &target("D:/autre/src/lib.rs")),
        None
    );
    assert_eq!(
        effects::resolve_file_link_path(&app, &target("D:/demo")),
        None
    );
}
