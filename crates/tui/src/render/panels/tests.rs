//! Tests des panneaux : helpers purs, états vides/filtrés et cibles
//! cliquables (le rendu complet est couvert par les instantanés de
//! `src/tests.rs`).

use rucher_protocol::{
    ActivityEntry, ActivityKind, FileEntry, Project, ProjectId, RuntimeMode, ThreadDetail,
    ThreadId, ThreadStatus, ThreadSummary,
};

use super::activity::{
    normalize_activity_message, split_at_width, truncate_with_ellipsis, wrap_activity_message,
};
use super::diff::{diff_empty_lines, shorten_path};
use super::*;

fn plain_text(lines: &[Line<'static>]) -> String {
    lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn summary(project_id: ProjectId) -> ThreadSummary {
    ThreadSummary {
        id: ThreadId::new(),
        project_id,
        title: "Thread".to_owned(),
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

fn entry(kind: ActivityKind, message: &str) -> ActivityEntry {
    ActivityEntry {
        id: 1,
        thread_id: None,
        run_id: None,
        kind,
        message: message.to_owned(),
        created_at: 0,
    }
}

#[test]
fn panel_hint_pairs_cover_every_panel() {
    assert!(panel_hint_pairs(Panel::None).is_empty());
    for panel in Panel::ALL {
        if panel == Panel::None {
            continue;
        }
        let hints = panel_hint_pairs(panel);
        assert!(!hints.is_empty(), "{panel:?} sans raccourcis");
        // Tous les panneaux ont une sortie Échap explicite, sauf Fichiers où
        // Échap est géré globalement (raccourcis spécifiques affichés seuls).
        if panel != Panel::Files {
            assert!(
                hints.iter().any(|(key, _)| *key == "Échap"),
                "{panel:?} doit pouvoir se fermer : {hints:?}"
            );
        }
    }
    // Les titres restent ceux attendus par l'en-tête de panneau.
    assert_eq!(Panel::Activity.title(), "Activité");
    assert_eq!(Panel::Settings.title(), "Paramètres");
    assert_eq!(Panel::None.next(), Panel::Diff);
}

#[test]
fn wrapped_line_count_respects_width_and_empty_lines() {
    let short = Line::from("abc");
    assert_eq!(wrapped_line_count(&short, 10), 1);
    assert_eq!(wrapped_line_count(&short, 0), 0);
    let long = Line::from("un deux trois quatre");
    assert_eq!(wrapped_line_count(&long, 7), 3);
    let empty = Line::from("");
    assert_eq!(wrapped_line_count(&empty, 10), 1);
    // Un mot plus large que la ligne se replie quand même.
    let wide_word = Line::from("abcdefghij");
    assert_eq!(wrapped_line_count(&wide_word, 4), 3);
}

#[test]
fn screen_targets_maps_hits_and_clips_to_inner_rect() {
    let inner = Rect::new(2, 3, 10, 4);
    let lines = vec![
        Line::from("ligne un"),
        Line::from("ligne deux"),
        Line::from("ligne trois"),
    ];
    let hits = vec![
        PanelHit {
            line: 0,
            span: 1,
            cols: Some((1, 4)),
            target: PanelTarget::DiffScope,
        },
        PanelHit {
            line: 2,
            span: 1,
            cols: None,
            target: PanelTarget::DiffFile(7),
        },
        // Cible hors contenu : ignorée.
        PanelHit {
            line: 9,
            span: 1,
            cols: None,
            target: PanelTarget::DiffFile(8),
        },
    ];
    let targets = screen_targets(inner, &lines, &hits, 0);
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[0].0, Rect::new(3, 3, 3, 1));
    assert_eq!(targets[0].1, PanelTarget::DiffScope);
    // « ligne trois » (11 colonnes) se replie sur 2 lignes dans 10 colonnes.
    assert_eq!(targets[1].0, Rect::new(2, 5, 10, 2));
    assert_eq!(targets[1].1, PanelTarget::DiffFile(7));

    // Avec défilement de 1 et hauteur 1 : seule la ligne 1 reste visible.
    let line_one_hit = vec![PanelHit {
        line: 1,
        span: 1,
        cols: None,
        target: PanelTarget::DiffFile(7),
    }];
    let scrolled = screen_targets(Rect::new(2, 3, 10, 1), &lines, &line_one_hit, 1);
    assert_eq!(scrolled.len(), 1);
    assert_eq!(scrolled[0].1, PanelTarget::DiffFile(7));
    assert_eq!(scrolled[0].0.y, 3);
    // La cible de la ligne 0 a défilé hors de la zone d'une ligne.
    assert!(screen_targets(Rect::new(2, 3, 10, 1), &lines, &hits[..1], 1).is_empty());

    // Largeur nulle de la zone : aucune cible.
    assert!(screen_targets(Rect::new(0, 0, 0, 4), &lines, &hits, 0).is_empty());
}

#[test]
fn shorten_path_keeps_name_when_path_overflows() {
    assert_eq!(shorten_path("src/lib.rs", 20), "src/lib.rs");
    assert_eq!(shorten_path("crates/tui/src/render.rs", 11), "…/render.rs");
    assert_eq!(shorten_path("crates/tui/src/render.rs", 10), "render.rs");
    assert_eq!(shorten_path("crates/tui/src/render.rs", 0), "");
    let truncated = shorten_path("nope/verylongfilename.rs", 6);
    assert!(
        UnicodeWidthStr::width(truncated.as_str()) <= 6,
        "{truncated:?}"
    );
}

#[test]
fn diff_empty_lines_message_depends_on_context() {
    let mut app = App::new();
    // Aucun thread sélectionné.
    let text = plain_text(&diff_empty_lines(&app));
    assert!(text.contains("Aucun thread sélectionné"), "{text}");

    // Thread sélectionné mais projet courant introuvable/non Git : un projet
    // absent est considéré Git par `selected_project_is_git`, le message
    // « aucun diff chargé » s'affiche donc.
    app.threads = vec![summary(ProjectId::new())];
    app.selected = 0;
    let text = plain_text(&diff_empty_lines(&app));
    assert!(text.contains("Aucun diff chargé"), "{text}");

    // Projet local explicite non Git.
    let local = Project {
        id: app.threads[0].project_id,
        name: "local".to_owned(),
        path: "C:\\local".to_owned(),
        created_at: 0,
        is_git: false,
    };
    app.projects = vec![local];
    let text = plain_text(&diff_empty_lines(&app));
    assert!(text.contains("Projet local non Git"), "{text}");
}

#[test]
fn activity_message_helpers_normalize_wrap_and_truncate() {
    assert_eq!(
        normalize_activity_message("  a\t b\n\nc\u{1}  d "),
        "a b c d"
    );
    assert_eq!(normalize_activity_message(""), "");
    assert_eq!(normalize_activity_message("   "), "");

    let wrapped = wrap_activity_message("un deux trois quatre cinq", 11, 2);
    assert_eq!(wrapped.len(), 2);
    assert!(wrapped[0].starts_with("un deux"));
    assert!(wrapped[1].ends_with('…'), "{wrapped:?}");
    for line in &wrapped {
        assert!(UnicodeWidthStr::width(line.as_str()) <= 11, "{line:?}");
    }

    // Mot unique plus large que la largeur : découpage caractère par caractère.
    let split = wrap_activity_message("abcdefghij", 4, 3);
    assert_eq!(split.len(), 3, "{split:?}");
    assert_eq!(split[0], "abcd");

    assert_eq!(wrap_activity_message("x", 0, 2), vec![String::new()]);
    assert_eq!(wrap_activity_message("x", 5, 0), vec![String::new()]);
}

#[test]
fn split_at_width_and_truncate_with_ellipsis_boundaries() {
    assert_eq!(split_at_width("abcdef", 3), ("abc", "def"));
    assert_eq!(split_at_width("ab", 5), ("ab", ""));
    assert_eq!(split_at_width("", 3), ("", ""));
    // Au moins un caractère pour toujours progresser, même à largeur nulle.
    assert_eq!(split_at_width("ab", 0), ("a", "b"));

    assert_eq!(truncate_with_ellipsis("abcdef", 4), "abc…");
    assert_eq!(truncate_with_ellipsis("ab", 4), "ab…");
    assert_eq!(truncate_with_ellipsis("abc", 0), "");
    assert_eq!(truncate_with_ellipsis("abc", 1), "…");
    assert!(UnicodeWidthStr::width(truncate_with_ellipsis("abcdef", 4).as_str()) <= 4);
}

#[test]
fn activity_content_empty_and_filtered_states() {
    let mut app = App::new();
    let content = super::activity::activity_content(&mut app, 40, 6);
    assert!(content.body_hits.is_empty());
    let text = plain_text(&content.body_lines);
    assert!(text.contains("Aucune activité pour ce thread"), "{text}");
    // L'en-tête affiche les trois onglets avec leurs compteurs.
    let header = plain_text(&content.header_lines);
    assert!(header.contains("Tout 0"), "{header}");
    assert!(header.contains("Outils 0"), "{header}");
    assert!(header.contains("Erreurs 0"), "{header}");
    assert_eq!(content.header_hits.len(), 3);

    // Des entrées existent mais le filtre n'en retient aucune.
    app.push_activity(entry(ActivityKind::Tool, "outil lancé"));
    app.activity.filter = ActivityFilter::Errors;
    let content = super::activity::activity_content(&mut app, 40, 6);
    let text = plain_text(&content.body_lines);
    assert!(text.contains("Aucune entrée pour ce filtre"), "{text}");
    assert!(content.body_hits.is_empty());
    // La normalisation a ramené la sélection sur une entrée visible (aucune).
    assert_eq!(app.activity.selected, 0);
}

#[test]
fn activity_tab_line_compacts_on_narrow_panel() {
    let mut app = App::new();
    for _ in 0..12 {
        app.push_activity(entry(ActivityKind::Tool, "x"));
    }
    let (spans, hits) = super::activity::activity_tab_line(&app, 18);
    let text: String = spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect::<Vec<_>>()
        .join("");
    // Panneau étroit : libellés abrégés, pas les compteurs.
    assert!(text.contains("Tout"), "{text}");
    assert!(text.contains("Out."), "{text}");
    assert!(text.contains("Err."), "{text}");
    assert_eq!(hits.len(), 3);
    assert_eq!(
        hits[1].target,
        PanelTarget::ActivityTab(ActivityFilter::Tools)
    );
}

#[test]
fn files_lines_empty_and_navigation_rows() {
    let mut app = App::new();
    let content = super::files::file_lines(&app, 30);
    let text = plain_text(&content.lines);
    assert!(text.contains("Répertoire racine"), "{text}");
    assert!(text.contains("Aucun fichier"), "{text}");
    // Seule la ligne de navigation « racine » est cliquable.
    assert_eq!(content.hits.len(), 1);
    assert_eq!(content.hits[0].target, PanelTarget::FilesEntry(0));

    // Hors racine : une ligne « parent » supplémentaire, puis les entrées.
    app.files.dir = Some("src/deep".to_owned());
    app.files.entries = vec![FileEntry {
        name: "lib.rs".to_owned(),
        path: "src/deep/lib.rs".to_owned(),
        is_dir: false,
        size: 3,
        ignored: false,
    }];
    let content = super::files::file_lines(&app, 30);
    let text = plain_text(&content.lines);
    assert!(text.contains("Répertoire précédent"), "{text}");
    assert!(text.contains("lib.rs"), "{text}");
    assert_eq!(content.hits.len(), 3);
    assert_eq!(content.hits[2].target, PanelTarget::FilesEntry(2));
}

#[test]
fn files_search_view_reports_counts_and_empty_result() {
    let mut app = App::new();
    app.files.search_active = true;
    app.files.search_input = "introuvable".to_owned();
    app.files.search_files_scanned = 17;
    let content = super::files::file_lines(&app, 40);
    let text = plain_text(&content.lines);
    assert!(text.contains("introuvable"), "{text}");
    assert!(text.contains("17 fichier(s) scanné(s)"), "{text}");
    assert!(text.contains("Aucun résultat"), "{text}");

    // Pendant la saisie, seule l'aide de saisie s'affiche.
    app.files.search_editing = true;
    app.files.search_active = false;
    app.files.search_input.clear();
    let content = super::files::file_lines(&app, 40);
    let text = plain_text(&content.lines);
    assert!(text.contains("Rechercher dans les fichiers…"), "{text}");
    assert!(text.contains("Échap annuler"), "{text}");
    assert!(!text.contains("Aucun résultat"), "{text}");
}

#[test]
fn checkpoint_subagent_terminal_and_settings_empty_states() {
    let app = App::new();

    let text = plain_text(&super::checkpoints::checkpoint_lines(&app, 30));
    assert!(text.contains("Aucun thread"), "{text}");

    let text = plain_text(&super::subagents::subagent_lines(&app));
    assert!(text.contains("Aucun sous-agent pour ce thread"), "{text}");

    let text = plain_text(&super::terminal::terminal_lines(&app));
    assert!(text.contains("Aucun terminal"), "{text}");

    let text = plain_text(&super::settings::settings_lines(&app, 40));
    assert!(text.contains("Chargement des paramètres…"), "{text}");
}

#[test]
fn checkpoint_lines_without_checkpoint_and_settings_with_result() {
    use rucher_protocol::{Checkpoint, SettingsDefaults, SettingsResult};

    let mut app = App::new();
    let thread_id = ThreadId::new();
    app.detail = Some(ThreadDetail {
        summary: summary(
            app.threads
                .first()
                .map(|t| t.project_id)
                .unwrap_or_default(),
        ),
        messages: Vec::new(),
        runs: Vec::new(),
        pending_permissions: Vec::new(),
        checkpoints: Vec::new(),
        queue: Vec::new(),
        subagents: Vec::new(),
        plan: Vec::new(),
        available_commands: Vec::new(),
    });
    let text = plain_text(&super::checkpoints::checkpoint_lines(&app, 30));
    assert!(text.contains("Aucun checkpoint"), "{text}");

    let run_id = RunId::new();
    app.detail.as_mut().unwrap().checkpoints = vec![Checkpoint {
        id: rucher_protocol::CheckpointId::new(),
        thread_id,
        run_id,
        git_ref: "refs/x".to_owned(),
        commit: "abcdef1234567890".to_owned(),
        created_at: 0,
    }];
    let text = plain_text(&super::checkpoints::checkpoint_lines(&app, 30));
    assert!(text.contains("abcdef12"), "{text}");

    app.settings.result = Some(SettingsResult {
        defaults: SettingsDefaults {
            provider_id: None,
            model_id: None,
            model_variant: None,
            runtime_mode: RuntimeMode::Auto,
            use_worktree: true,
            follow_up_mode: rucher_protocol::FollowUpMode::Steer,
        },
        providers: Vec::new(),
        data_dir: "D:\\data".to_owned(),
        config_path: "D:\\data\\config.toml".to_owned(),
    });
    let text = plain_text(&super::settings::settings_lines(&app, 60));
    assert!(text.contains("Suivi par défaut"), "{text}");
    assert!(text.contains("guidage immédiat (steer)"), "{text}");
    assert!(text.contains("D:\\data"), "{text}");
}

#[test]
fn diff_content_without_summary_reports_empty_head() {
    let mut app = App::new();
    let content = super::diff::diff_content(&mut app, 40, 10);
    assert!(content.list_lines.is_empty());
    assert!(content.patch_lines.is_empty());
    let text = plain_text(&content.head_lines);
    assert!(text.contains("Aucun thread sélectionné"), "{text}");
}
