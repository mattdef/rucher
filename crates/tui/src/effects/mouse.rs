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
