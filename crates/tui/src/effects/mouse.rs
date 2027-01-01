use super::*;

use crate::selection::{SelectionArea, TextSelection, selection_text};
use crate::state::PanelTarget;

use super::panels::{
    activate_activity_entry, activate_file_entry, cycle_diff_scope, move_activity_selection,
    normalize_activity_selection, resolve_file_link_path,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseRegion {
    Sidebar,
    Transcript,
    Composer,
    Panel,
    None,
}

/// Zone de l'interface sous le pointeur, d'après le dernier rendu.
pub fn mouse_region(app: &App, column: u16, row: u16) -> MouseRegion {
    let contains = LayoutState::rect_contains;
    if contains(app.layout.sidebar, column, row) {
        MouseRegion::Sidebar
    } else if contains(app.layout.transcript, column, row) {
        MouseRegion::Transcript
    } else if contains(app.layout.composer, column, row) {
        MouseRegion::Composer
    } else if app
        .layout
        .panel
        .is_some_and(|rect| contains(rect, column, row))
    {
        MouseRegion::Panel
    } else {
        MouseRegion::None
    }
}

/// Fait défiler le transcript de `delta` lignes (négatif = vers le haut).
pub fn scroll_transcript_by(app: &mut App, delta: i32) {
    let max = app.transcript.max_scroll;
    if max == 0 {
        app.transcript.scroll = 0;
        app.transcript.follow = true;
        return;
    }
    if delta < 0 {
        let step = delta.unsigned_abs().min(u16::MAX as u32) as u16;
        if app.transcript.follow {
            app.transcript.follow = false;
            app.transcript.scroll = max.saturating_sub(step);
        } else {
            app.transcript.scroll = app.transcript.scroll.saturating_sub(step);
        }
    } else if delta > 0 {
        if app.transcript.follow {
            return;
        }
        let step = delta.min(u16::MAX as i32) as u16;
        let next = app.transcript.scroll.saturating_add(step);
        if next >= max {
            app.transcript.scroll = 0;
            app.transcript.follow = true;
        } else {
            app.transcript.scroll = next;
        }
    }
}

/// Action de panneau déclenchée par un clic (partie sans I/O).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelMouseAction {
    None,
    CycleDiffScope,
    OpenFile(usize),
    ActivateActivity(usize),
}

/// Applique les changements d'état immédiats d'un clic sur une cible de panneau.
pub fn apply_panel_target(app: &mut App, target: PanelTarget) -> PanelMouseAction {
    match target {
        PanelTarget::DiffFile(index) => {
            // Une cible masquée par le filtre est ignorée : la sélection est recalée.
            if !app.diff.select_file(index) {
                app.diff.normalize_selection();
            }
            PanelMouseAction::None
        }
        PanelTarget::DiffScope => PanelMouseAction::CycleDiffScope,
        PanelTarget::FilesEntry(index) => {
            app.files.selected = index;
            PanelMouseAction::OpenFile(index)
        }
        PanelTarget::ActivityTab(filter) => {
            app.activity.filter = filter;
            normalize_activity_selection(app);
            PanelMouseAction::None
        }
        PanelTarget::ActivityEntry(index) => {
            // Une cible obsolète (entrée masquée par le filtre) est ignorée.
            if !app
                .activity
                .entries
                .get(index)
                .is_some_and(|entry| app.activity.filter.matches(entry.kind))
            {
                normalize_activity_selection(app);
                return PanelMouseAction::None;
            }
            app.activity.selected = index;
            PanelMouseAction::ActivateActivity(index)
        }
    }
}

async fn run_panel_action(app: &mut App, action: PanelMouseAction, client: &Client) {
    match action {
        PanelMouseAction::None => {}
        PanelMouseAction::CycleDiffScope => cycle_diff_scope(app, client).await,
        PanelMouseAction::OpenFile(index) => activate_file_entry(app, client, index).await,
        PanelMouseAction::ActivateActivity(index) => {
            activate_activity_entry(app, client, index).await
        }
    }
}

fn scroll_offset_by(offset: &mut u16, delta: i32) {
    if delta < 0 {
        let step = delta.unsigned_abs().min(u16::MAX as u32) as u16;
        *offset = offset.saturating_sub(step);
    } else if delta > 0 {
        let step = delta.min(u16::MAX as i32) as u16;
        *offset = offset.saturating_add(step);
    }
}

/// Fait défiler le contenu du panneau Diff de `delta` lignes.
pub fn scroll_diff_by(app: &mut App, delta: i32) {
    scroll_offset_by(&mut app.diff.scroll, delta);
}

/// Fait défiler le contenu ouvert du panneau Fichiers de `delta` lignes.
pub fn scroll_files_by(app: &mut App, delta: i32) {
    scroll_offset_by(&mut app.files.scroll, delta);
}

fn focus_panel_for_scroll(app: &mut App) {
    app.focus = Focus::Panel;
    app.composer.focused = false;
    app.terminals.input_focus = false;
}

pub fn handle_panel_scroll(app: &mut App, delta: i32) {
    match app.panel {
        Panel::Diff => {
            focus_panel_for_scroll(app);
            scroll_diff_by(app, delta);
        }
        Panel::Files => {
            focus_panel_for_scroll(app);
            if app.files.content.is_some() {
                scroll_files_by(app, delta);
            } else if delta < 0 {
                app.files.selected = app.files.selected.saturating_sub(1);
            } else if delta > 0 && app.files.selected + 1 < app.files.total_rows() {
                app.files.selected += 1;
            }
        }
        Panel::Activity => {
            focus_panel_for_scroll(app);
            move_activity_selection(app, delta > 0);
        }
        _ => {}
    }
}

/// Gère les clics, la sélection de texte, la molette : sélection de thread,
/// focus de zone, copie, défilement, actions des panneaux Diff/Fichiers/Activité.
pub async fn handle_mouse(app: &mut App, mouse: MouseEvent, client: &Client) {
    if app.overlay != Overlay::None {
        return;
    }
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            let region = mouse_region(app, mouse.column, mouse.row);
            app.clear_selection();
            if region != MouseRegion::Panel {
                app.terminals.input_focus = false;
            }
            // `Ctrl+clic gauche` sur une référence de fichier du transcript :
            // ouvre le fichier dans le panneau Fichiers, sans démarrer de
            // sélection. En cas d'échec (hors workspace ou lecture impossible),
            // le toast d'erreur s'affiche et le panneau ne bascule pas.
            if mouse.modifiers.contains(KeyModifiers::CONTROL)
                && region == MouseRegion::Transcript
                && let Some(target) = app.layout.transcript_file_link_at(mouse.column, mouse.row)
            {
                match resolve_file_link_path(app, &target) {
                    Some(path) => {
                        let line = target.line;
                        if open_file(app, client, path).await {
                            app.panel = Panel::Files;
                            app.focus = Focus::Panel;
                            app.composer.focused = false;
                            app.files.search_active = false;
                            app.files.search_editing = false;
                            app.files.search_results.clear();
                            app.files.search_selected = 0;
                            if let Some(line) = line {
                                app.files.scroll = line.saturating_sub(1).min(500) as u16;
                            }
                        }
                    }
                    None => {
                        app.error(format!("Fichier hors du workspace : {}", target.path));
                    }
                }
                return;
            }
            match region {
                MouseRegion::Sidebar => {
                    app.focus = Focus::Sidebar;
                    app.composer.focused = false;
                    if let Some(index) = app.layout.thread_at(mouse.column, mouse.row)
                        && index != app.selected
                    {
                        select_thread(app, client, index).await;
                    }
                }
                MouseRegion::Transcript => {
                    app.focus = Focus::Transcript;
                    app.composer.focused = false;
                    if let Some(pos) = app.layout.transcript_text.cell_at(mouse.column, mouse.row) {
                        app.selection = Some(TextSelection::new(SelectionArea::Transcript, pos));
                    }
                }
                MouseRegion::Composer => {
                    app.focus = Focus::Composer;
                    app.composer.focused = true;
                    if let Some(pos) = app.layout.composer_text.cell_at(mouse.column, mouse.row) {
                        app.selection = Some(TextSelection::new(SelectionArea::Composer, pos));
                    }
                }
                MouseRegion::Panel => {
                    app.focus = Focus::Panel;
                    app.composer.focused = false;
                    if let Some(target) = app.layout.panel_target_at(mouse.column, mouse.row) {
                        let action = apply_panel_target(app, target);
                        run_panel_action(app, action, client).await;
                    }
                }
                MouseRegion::None => {}
            }
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            let Some(mut selection) = app.selection else {
                return;
            };
            if let Some(pos) = app
                .selection_area(selection.area)
                .clamp_cell(mouse.column, mouse.row)
            {
                selection.cursor = pos;
                app.selection = Some(selection);
            }
        }
        MouseEventKind::Up(MouseButton::Left) => {
            let Some(mut selection) = app.selection.take() else {
                return;
            };
            if let Some(pos) = app
                .selection_area(selection.area)
                .clamp_cell(mouse.column, mouse.row)
            {
                selection.cursor = pos;
            }
            if selection.is_click() {
                return;
            }
            let text = selection_text(app.selection_area(selection.area), &selection);
            if text.is_empty() {
                return;
            }
            app.selection = Some(selection);
            copy_to_clipboard(app, &text, "Sélection copiée");
        }
        MouseEventKind::ScrollUp => {
            let region = mouse_region(app, mouse.column, mouse.row);
            app.clear_selection();
            match region {
                MouseRegion::Transcript => scroll_transcript_by(app, -3),
                MouseRegion::Sidebar => {
                    app.focus = Focus::Sidebar;
                    app.composer.focused = false;
                    app.terminals.input_focus = false;
                    if app.selected > 0 {
                        let index = app.selected - 1;
                        select_thread(app, client, index).await;
                    }
                }
                MouseRegion::Panel => handle_panel_scroll(app, -3),
                _ => {}
            }
        }
        MouseEventKind::ScrollDown => {
            let region = mouse_region(app, mouse.column, mouse.row);
            app.clear_selection();
            match region {
                MouseRegion::Transcript => scroll_transcript_by(app, 3),
                MouseRegion::Sidebar => {
                    app.focus = Focus::Sidebar;
                    app.composer.focused = false;
                    app.terminals.input_focus = false;
                    if app.selected + 1 < app.threads.len() {
                        let index = app.selected + 1;
                        select_thread(app, client, index).await;
                    }
                }
                MouseRegion::Panel => handle_panel_scroll(app, 3),
                _ => {}
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::layout::Rect;
    use ratatui::text::Line;
    use rucher_protocol::{
        ActivityKind, ActivityListResult, FileContent, FileDiff, FileEntry, FileStatus,
    };

    use super::*;
    use crate::effects::test_support::{activity_entry, app_with_threads, detail_for, start_mock};
    use crate::markdown::FileLinkTarget;
    use crate::selection::RenderedRow;
    use crate::state::{ActivityFilter, DiffState};

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn down(column: u16, row: u16) -> MouseEvent {
        mouse(MouseEventKind::Down(MouseButton::Left), column, row)
    }

    async fn mock() -> (Client, crate::effects::test_support::MockServer) {
        // Les détails renvoyés sont reconstruits par les tests via
        // `mock_with_details` quand le contenu importe.
        mock_with_details(Vec::new()).await
    }

    async fn mock_with_details(
        details: Vec<ThreadDetail>,
    ) -> (Client, crate::effects::test_support::MockServer) {
        let by_id: std::collections::HashMap<ThreadId, ThreadDetail> =
            details.iter().map(|d| (d.summary.id, d.clone())).collect();
        start_mock(Arc::new(move |method, params| match method {
            "thread.get" => {
                let raw = params.get("threadId").and_then(Value::as_str).unwrap_or("");
                match by_id
                    .values()
                    .find(|d| d.summary.id.to_string() == raw)
                    .or_else(|| by_id.values().next())
                {
                    Some(detail) => Ok(serde_json::to_value(detail).unwrap()),
                    None => Err("aucun thread factice".to_owned()),
                }
            }
            "activity.list" => Ok(serde_json::to_value(ActivityListResult {
                entries: Vec::new(),
            })
            .unwrap()),
            "thread.organize" => Ok(Value::Null),
            "fs.read" => Ok(serde_json::to_value(FileContent {
                path: "src/lib.rs".to_owned(),
                content: "fn main() {}".to_owned(),
                truncated: false,
                binary: false,
                hash: None,
            })
            .unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await
    }

    #[test]
    fn scroll_transcript_follows_and_unfollows_at_bounds() {
        let mut app = App::new();
        app.transcript.max_scroll = 10;
        app.transcript.follow = true;
        // Défilement vers le bas en mode suivi : aucun effet.
        scroll_transcript_by(&mut app, 3);
        assert!(app.transcript.follow);
        assert_eq!(app.transcript.scroll, 0);

        scroll_transcript_by(&mut app, -3);
        assert!(!app.transcript.follow);
        assert_eq!(app.transcript.scroll, 7);

        scroll_transcript_by(&mut app, -30);
        assert_eq!(app.transcript.scroll, 0);
        assert!(!app.transcript.follow);

        // Assez de défilement vers le bas : retour au suivi.
        scroll_transcript_by(&mut app, 30);
        assert!(app.transcript.follow);
        assert_eq!(app.transcript.scroll, 0);

        // Hauteur nulle : toujours en suivi.
        app.transcript.max_scroll = 0;
        app.transcript.follow = false;
        app.transcript.scroll = 4;
        scroll_transcript_by(&mut app, -1);
        assert!(app.transcript.follow);
        assert_eq!(app.transcript.scroll, 0);
    }

    #[test]
    fn panel_scroll_dispatches_by_panel_and_sets_focus() {
        let mut app = App::new();
        app.composer.focused = true;

        // Diff : défilement propre du patch.
        app.panel = Panel::Diff;
        app.diff.scroll = 5;
        handle_panel_scroll(&mut app, 2);
        assert_eq!(app.diff.scroll, 7);
        assert_eq!(app.focus, Focus::Panel);
        assert!(!app.composer.focused);
        handle_panel_scroll(&mut app, -20);
        assert_eq!(app.diff.scroll, 0);

        // Fichiers sans contenu ouvert : la sélection navigue, bornée.
        app.panel = Panel::Files;
        app.files.entries = vec![FileEntry {
            name: "a.rs".to_owned(),
            path: "a.rs".to_owned(),
            is_dir: false,
            size: 1,
            ignored: false,
        }];
        app.files.selected = 0;
        handle_panel_scroll(&mut app, 3);
        assert_eq!(app.files.selected, 1);
        handle_panel_scroll(&mut app, 3);
        assert_eq!(app.files.selected, 1, "borné à la dernière ligne");
        handle_panel_scroll(&mut app, -3);
        assert_eq!(app.files.selected, 0);

        // Fichiers avec contenu ouvert : défilement du contenu.
        app.files.content = Some(FileContent {
            path: "a.rs".to_owned(),
            content: "x".to_owned(),
            truncated: false,
            binary: false,
            hash: None,
        });
        app.files.scroll = 2;
        handle_panel_scroll(&mut app, 4);
        assert_eq!(app.files.scroll, 6);
        assert_eq!(app.files.selected, 0);

        // Activité : la sélection suit la molette.
        app.panel = Panel::Activity;
        let thread_id = ThreadId::new();
        app.activity.set_entries(vec![
            activity_entry(thread_id, ActivityKind::Tool, "un"),
            activity_entry(thread_id, ActivityKind::Tool, "deux"),
        ]);
        app.activity.selected = 0;
        handle_panel_scroll(&mut app, 3);
        assert_eq!(app.activity.selected, 1);
        handle_panel_scroll(&mut app, -3);
        assert_eq!(app.activity.selected, 0);

        // Autre panneau : aucun effet (focus conservé).
        app.panel = Panel::Terminal;
        app.focus = Focus::Composer;
        handle_panel_scroll(&mut app, 3);
        assert_eq!(app.focus, Focus::Composer);
    }

    #[test]
    fn apply_panel_target_filters_and_normalizes() {
        let mut app = App::new();
        let diff = DiffState::default();
        app.diff = diff;
        app.diff.summary = Some(rucher_protocol::DiffSummary {
            files: vec![
                FileDiff {
                    path: "src/a.rs".to_owned(),
                    old_path: None,
                    status: FileStatus::Modified,
                    additions: 1,
                    deletions: 0,
                    binary: false,
                    patch: Some("+a".to_owned()),
                    truncated: false,
                },
                FileDiff {
                    path: "src/b.rs".to_owned(),
                    old_path: None,
                    status: FileStatus::Modified,
                    additions: 1,
                    deletions: 0,
                    binary: false,
                    patch: Some("+b".to_owned()),
                    truncated: false,
                },
            ],
            total_additions: 2,
            total_deletions: 0,
        });
        app.diff.set_find(Some("b.rs".to_owned()));
        // Cible masquée par le filtre : ignorée, sélection recalée sur b.rs.
        assert_eq!(
            apply_panel_target(&mut app, PanelTarget::DiffFile(0)),
            PanelMouseAction::None
        );
        assert_eq!(app.diff.selected_file, 1);
        assert_eq!(
            apply_panel_target(&mut app, PanelTarget::DiffScope),
            PanelMouseAction::CycleDiffScope
        );
        assert_eq!(
            apply_panel_target(&mut app, PanelTarget::FilesEntry(2)),
            PanelMouseAction::OpenFile(2)
        );
        assert_eq!(app.files.selected, 2);

        // Activité : entrée masquée par le filtre ignorée.
        let thread_id = ThreadId::new();
        app.activity.set_entries(vec![
            activity_entry(thread_id, ActivityKind::Tool, "outil"),
            activity_entry(thread_id, ActivityKind::Error, "erreur"),
        ]);
        app.activity.filter = ActivityFilter::Errors;
        app.activity.selected = 1;
        assert_eq!(
            apply_panel_target(&mut app, PanelTarget::ActivityEntry(0)),
            PanelMouseAction::None
        );
        assert_eq!(app.activity.selected, 1);
        assert_eq!(
            apply_panel_target(&mut app, PanelTarget::ActivityEntry(1)),
            PanelMouseAction::ActivateActivity(1)
        );
        assert_eq!(
            apply_panel_target(&mut app, PanelTarget::ActivityTab(ActivityFilter::Tools)),
            PanelMouseAction::None
        );
        assert_eq!(app.activity.filter, ActivityFilter::Tools);
        // La sélection a été recalée sur l'entrée visible (outil).
        assert_eq!(app.activity.selected, 0);
    }

    fn sidebar_layout(app: &mut App) {
        app.layout.sidebar = Rect::new(0, 0, 12, 10);
        app.layout.sidebar_inner = Rect::new(1, 1, 10, 8);
        app.layout.sidebar_rows = vec![Some(0), Some(1)];
        app.layout.sidebar_offset = 0;
    }

    #[tokio::test]
    async fn sidebar_click_selects_thread_and_wheel_navigates() {
        let (mut app, _alpha, first, second) = app_with_threads();
        sidebar_layout(&mut app);
        let (client, server) =
            mock_with_details(vec![detail_for(&first), detail_for(&second)]).await;

        // Clic sur la ligne du second thread : sélection + chargement.
        handle_mouse(&mut app, down(2, 2), &client).await;
        assert_eq!(app.focus, Focus::Sidebar);
        assert_eq!(app.selected, 1);
        assert!(!app.composer.focused);
        assert_eq!(server.count("thread.get"), 1);
        assert_eq!(server.count("thread.organize"), 1);

        // Molette vers le haut dans la barre latérale : thread précédent.
        handle_mouse(&mut app, mouse(MouseEventKind::ScrollUp, 2, 2), &client).await;
        assert_eq!(app.selected, 0);

        // Déjà en haut : la molette vers le haut ne change rien.
        let before = server.count("thread.get");
        handle_mouse(&mut app, mouse(MouseEventKind::ScrollUp, 2, 2), &client).await;
        assert_eq!(app.selected, 0);
        assert_eq!(server.count("thread.get"), before);
    }

    #[tokio::test]
    async fn transcript_click_drag_and_release_starts_selection() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        app.layout.transcript = Rect::new(20, 0, 30, 10);
        app.layout.transcript_text = crate::selection::RenderedTextArea {
            rect: Rect::new(20, 0, 30, 10),
            rows: vec![RenderedRow::from_line(
                &Line::from("bonjour le monde"),
                0,
                "",
            )],
        };
        let (client, _server) = mock().await;

        handle_mouse(&mut app, down(21, 0), &client).await;
        assert_eq!(app.focus, Focus::Transcript);
        assert!(!app.composer.focused);
        let selection = app.selection.expect("sélection démarrée");
        assert_eq!(selection.area, SelectionArea::Transcript);

        handle_mouse(
            &mut app,
            mouse(MouseEventKind::Drag(MouseButton::Left), 25, 0),
            &client,
        )
        .await;
        let selection = app.selection.expect("sélection prolongée");
        assert!(!selection.is_click());

        handle_mouse(
            &mut app,
            mouse(MouseEventKind::Up(MouseButton::Left), 25, 0),
            &client,
        )
        .await;
        // La copie peut réussir ou échouer selon l'environnement (presse-
        // papiers), mais un retour doit être affiché dans les deux cas.
        assert!(
            app.status.contains("Sélection copiée") || app.status.contains("Copie impossible"),
            "{}",
            app.status
        );

        // Clic simple (sans glissement) : aucune sélection conservée.
        handle_mouse(&mut app, down(21, 0), &client).await;
        handle_mouse(
            &mut app,
            mouse(MouseEventKind::Up(MouseButton::Left), 21, 0),
            &client,
        )
        .await;
        assert!(app.selection.is_none());
    }

    #[tokio::test]
    async fn composer_click_focuses_and_overlay_blocks_mouse() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        app.layout.composer = Rect::new(0, 20, 40, 3);
        app.layout.composer_text = crate::selection::RenderedTextArea {
            rect: Rect::new(0, 20, 40, 3),
            rows: vec![RenderedRow::from_line(&Line::from("brouillon"), 0, "")],
        };
        let (client, _server) = mock().await;

        handle_mouse(&mut app, down(1, 20), &client).await;
        assert_eq!(app.focus, Focus::Composer);
        assert!(app.composer.focused);
        assert_eq!(app.selection.map(|s| s.area), Some(SelectionArea::Composer));

        // Overlay ouvert : la souris est ignorée.
        app.overlay = Overlay::Palette;
        app.focus = Focus::Sidebar;
        app.selection = None;
        handle_mouse(&mut app, down(1, 20), &client).await;
        assert_eq!(app.focus, Focus::Sidebar);
        assert!(app.selection.is_none());
    }

    #[tokio::test]
    async fn ctrl_click_file_link_opens_file_and_outside_workspace_errors() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        app.layout.transcript = Rect::new(20, 0, 30, 10);
        let link_rect = Rect::new(21, 0, 10, 1);
        app.layout.transcript_file_links = vec![(
            link_rect,
            FileLinkTarget {
                path: "src/lib.rs".to_owned(),
                line: Some(4),
            },
        )];
        let (client, _server) = mock().await;
        let ctrl_click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 22,
            row: 0,
            modifiers: KeyModifiers::CONTROL,
        };

        handle_mouse(&mut app, ctrl_click, &client).await;
        assert_eq!(app.panel, Panel::Files);
        assert_eq!(app.focus, Focus::Panel);
        assert_eq!(app.files.path.as_deref(), Some("src/lib.rs"));
        assert_eq!(app.files.scroll, 3, "ligne 4 - 1");

        // Référence hors workspace : erreur affichée, panneau inchangé.
        app.panel = Panel::None;
        app.layout.transcript_file_links = vec![(
            link_rect,
            FileLinkTarget {
                path: "C:/ailleurs/x.rs".to_owned(),
                line: None,
            },
        )];
        handle_mouse(
            &mut app,
            MouseEvent {
                modifiers: KeyModifiers::CONTROL,
                ..ctrl_click
            },
            &client,
        )
        .await;
        assert_eq!(app.panel, Panel::None);
        assert!(app.status.contains("hors du workspace"), "{}", app.status);
    }

    #[tokio::test]
    async fn panel_click_on_file_entry_opens_it() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        app.layout.panel = Some(Rect::new(40, 0, 30, 10));
        app.layout.panel_inner = Some(Rect::new(41, 1, 28, 8));
        app.files.entries = vec![FileEntry {
            name: "lib.rs".to_owned(),
            path: "src/lib.rs".to_owned(),
            is_dir: false,
            size: 3,
            ignored: false,
        }];
        let row = app.files.nav_count(); // première entrée réelle
        app.layout.panel_targets = vec![(Rect::new(41, 1, 28, 1), PanelTarget::FilesEntry(row))];
        let (client, server) = mock().await;

        handle_mouse(&mut app, down(42, 1), &client).await;
        assert_eq!(app.focus, Focus::Panel);
        assert_eq!(app.files.selected, row);
        assert!(app.files.content.is_some());
        assert_eq!(server.count("fs.read"), 1);
    }
}
