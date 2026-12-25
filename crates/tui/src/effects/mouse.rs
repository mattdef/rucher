use super::*;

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

/// Gère les clics et la molette : sélection de thread, focus de zone, défilement.
pub async fn handle_mouse(app: &mut App, mouse: MouseEvent, client: &Client) {
    if app.overlay != Overlay::None {
        return;
    }
    let region = mouse_region(app, mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if region != MouseRegion::Panel {
                app.terminals.input_focus = false;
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
                }
                MouseRegion::Composer => {
                    app.focus = Focus::Composer;
                    app.composer.focused = true;
                }
                MouseRegion::Panel => {
                    app.focus = Focus::Panel;
                    app.composer.focused = false;
                }
                MouseRegion::None => {}
            }
        }
        MouseEventKind::ScrollUp => match region {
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
            _ => {}
        },
        MouseEventKind::ScrollDown => match region {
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
            _ => {}
        },
        _ => {}
    }
}
