//! Reducer pur de la TUI : `Action -> update(state) -> Vec<Effect>`.
//!
//! Aucune I/O, aucun accès client, aucune fonction `async` ici : les effets sont
//! exécutés par `crate::effects::execute_effects`.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rucher_protocol::{MessageAttachment, Notification};

use crate::commands::palette_items;
use crate::keymap::{Action as KeyAction, Keymap, is_text_input};
use crate::state::{App, CatalogFetch, Focus, Overlay, PaletteMode};

pub use crate::effects::runtime_mode_label;

/// Actions d'entrée de la boucle TUI.
#[derive(Debug, Clone)]
pub enum Action {
    Key(KeyEvent),
    Notification(Notification),
    Catalog(CatalogFetch),
    Tick,
}

/// Effets à exécuter hors du reducer.
#[derive(Debug, Clone)]
pub enum Effect {
    DelegateKey(KeyEvent),
    DelegateNotification(Notification),
    ApplyCatalog(CatalogFetch),
    Tick,
}

/// Point d'entrée pur : met à jour l'état et retourne les effets à exécuter.
pub fn reduce(app: &mut App, action: Action) -> Vec<Effect> {
    match action {
        Action::Key(key) => reduce_key(app, key),
        Action::Notification(notification) => {
            vec![Effect::DelegateNotification(notification)]
        }
        Action::Catalog(fetch) => vec![Effect::ApplyCatalog(fetch)],
        Action::Tick => {
            app.spinner_tick = app.spinner_tick.wrapping_add(1);
            app.expire_toasts();
            app.flush_pending_deltas();
            vec![Effect::Tick]
        }
    }
}

fn reduce_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    if app.keymap.matches(KeyAction::Quit, key) {
        app.quit = true;
        return Vec::new();
    }
    if app.overlay != Overlay::None {
        return reduce_overlay_key(app, key);
    }
    if app.panel == crate::state::Panel::Terminal && app.terminals.input_focus {
        return vec![Effect::DelegateKey(key)];
    }
    if app.panel == crate::state::Panel::Files && app.files.editing {
        return vec![Effect::DelegateKey(key)];
    }
    if app.focus == Focus::Composer {
        return reduce_composer_key(app, key);
    }
    vec![Effect::DelegateKey(key)]
}

fn reduce_composer_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    if key.code == KeyCode::Esc {
        app.focus = Focus::Transcript;
        app.composer.focused = false;
        return Vec::new();
    }
    if apply_composer_edit(app, key) {
        Vec::new()
    } else {
        vec![Effect::DelegateKey(key)]
    }
}

/// Vrai si la touche insère une nouvelle ligne dans le composer.
///
/// `Maj+Entrée` (configurable via `newline` dans `keybindings.toml`), `Ctrl+Entrée`
/// et `Alt+Entrée` sont acceptés par défaut. Les séquences Kitty `CSI 10;...u`
/// (`Char('\n')`) sont aussi traitées comme une nouvelle ligne.
pub fn is_composer_newline(key: KeyEvent, keymap: &Keymap) -> bool {
    if matches!(key.code, KeyCode::Char('\n')) {
        return true;
    }
    if keymap.matches(KeyAction::Newline, key) {
        return true;
    }
    if key.code == KeyCode::Enter {
        return key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT);
    }
    false
}

/// Applique une édition pure au composer. Retourne `true` si la touche a été consommée
/// (sinon l'appelant la délègue au moteur d'effets, ex. Entrée pour envoyer).
pub fn apply_composer_edit(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);

    if is_composer_newline(key, &app.keymap) {
        app.composer.insert_newline();
        return true;
    }

    match key.code {
        KeyCode::Enter if !ctrl && !alt && !shift => false,
        KeyCode::Char('w') if ctrl && !alt => {
            app.composer.delete_word_back();
            true
        }
        KeyCode::Char('u') if ctrl && !alt => {
            app.composer.delete_to_line_start();
            true
        }
        KeyCode::Up if app.composer.text.is_empty() => {
            recall_prompt(app, true);
            true
        }
        KeyCode::Down if app.composer.text.is_empty() => {
            recall_prompt(app, false);
            true
        }
        KeyCode::Up if !ctrl && !alt => {
            if !app.composer.move_up() {
                recall_prompt(app, true);
            }
            true
        }
        KeyCode::Down if !ctrl && !alt => {
            if !app.composer.move_down() && app.composer.history_index.is_some() {
                recall_prompt(app, false);
            }
            true
        }
        KeyCode::Left if ctrl && !alt => {
            app.composer.move_word_left();
            true
        }
        KeyCode::Right if ctrl && !alt => {
            app.composer.move_word_right();
            true
        }
        KeyCode::Left if !alt => {
            app.composer.move_left();
            true
        }
        KeyCode::Right if !alt => {
            app.composer.move_right();
            true
        }
        KeyCode::Home if !ctrl && !alt => {
            app.composer.move_home();
            true
        }
        KeyCode::End if !ctrl && !alt => {
            app.composer.move_end();
            true
        }
        KeyCode::Delete if !ctrl && !alt => {
            app.composer.delete_forward();
            true
        }
        KeyCode::Backspace if ctrl && !alt => {
            app.composer.delete_word_back();
            true
        }
        KeyCode::Backspace if !ctrl && !alt => {
            app.composer.backspace();
            true
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            app.composer.insert_char(ch);
            true
        }
        _ => false,
    }
}

fn recall_prompt(app: &mut App, older: bool) {
    let prompts: Vec<String> = app
        .detail
        .as_ref()
        .map(|detail| {
            detail
                .messages
                .iter()
                .filter(|message| message.role == rucher_protocol::MessageRole::User)
                .map(|message| message.content.clone())
                .collect()
        })
        .unwrap_or_default();
    if prompts.is_empty() {
        return;
    }
    let next = match (app.composer.history_index, older) {
        (None, true) => Some(prompts.len() - 1),
        (Some(index), true) => Some(index.saturating_sub(1)),
        (Some(index), false) => {
            if index + 1 < prompts.len() {
                Some(index + 1)
            } else {
                None
            }
        }
        (None, false) => None,
    };
    app.composer.text = next.map(|index| prompts[index].clone()).unwrap_or_default();
    app.composer.cursor = app.composer.text.len();
    app.composer.history_index = next;
    app.composer.scroll = 0;
}

fn reduce_overlay_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match app.overlay {
        Overlay::Help => match key.code {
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
        Overlay::Palette => match key.code {
            KeyCode::Esc => app.overlay = Overlay::None,
            KeyCode::Tab => {
                app.palette.mode = match app.palette.mode {
                    PaletteMode::Commands => PaletteMode::Search,
                    PaletteMode::Search => PaletteMode::Commands,
                };
                app.palette.selected = 0;
                app.search_result = None;
            }
            KeyCode::Up => app.palette.selected = app.palette.selected.saturating_sub(1),
            KeyCode::Down => {
                let count = palette_items(app).len();
                if app.palette.selected + 1 < count {
                    app.palette.selected += 1;
                }
            }
            KeyCode::Backspace => {
                app.palette.query.pop();
                app.palette.selected = 0;
                app.search_result = None;
            }
            KeyCode::Char(ch) if is_text_input(key.modifiers) => {
                app.palette.query.push(ch);
                app.palette.selected = 0;
                app.search_result = None;
            }
            _ => return vec![Effect::DelegateKey(key)],
        },
        Overlay::Queue => match key.code {
            KeyCode::Esc => app.overlay = Overlay::None,
            KeyCode::Up => app.queue_selected = app.queue_selected.saturating_sub(1),
            KeyCode::Down => {
                if app.queue_selected + 1 < app.queue.len() {
                    app.queue_selected += 1;
                }
            }
            _ => return vec![Effect::DelegateKey(key)],
        },
        Overlay::ThreadSettings => match key.code {
            KeyCode::Esc => app.overlay = Overlay::None,
            KeyCode::Tab | KeyCode::Down => {
                app.thread_settings.field = (app.thread_settings.field + 1) % 4;
            }
            KeyCode::BackTab | KeyCode::Up => {
                app.thread_settings.field = (app.thread_settings.field + 3) % 4;
            }
            _ => return vec![Effect::DelegateKey(key)],
        },
        Overlay::MessageActions => {
            let count = app
                .detail
                .as_ref()
                .map(|detail| detail.messages.len())
                .unwrap_or(0);
            match key.code {
                KeyCode::Esc => app.overlay = Overlay::None,
                KeyCode::Up => {
                    app.message_actions.selected = app.message_actions.selected.saturating_sub(1);
                }
                KeyCode::Down => {
                    if app.message_actions.selected + 1 < count {
                        app.message_actions.selected += 1;
                    }
                }
                _ => return vec![Effect::DelegateKey(key)],
            }
        }
        Overlay::Rename => match key.code {
            KeyCode::Esc => app.overlay = Overlay::None,
            KeyCode::Backspace => {
                app.rename.input.pop();
            }
            KeyCode::Char('u') if ctrl => app.rename.input.clear(),
            KeyCode::Char(ch) if is_text_input(key.modifiers) => app.rename.input.push(ch),
            _ => return vec![Effect::DelegateKey(key)],
        },
        Overlay::Confirm => match key.code {
            KeyCode::Esc | KeyCode::Char('n') => {
                app.overlay = Overlay::None;
                app.confirm = None;
            }
            _ => return vec![Effect::DelegateKey(key)],
        },
        Overlay::ReviewComment => {
            reduce_review_comment_key(app, key);
        }
        Overlay::DiffFind => match key.code {
            KeyCode::Esc => app.overlay = Overlay::None,
            KeyCode::Backspace => {
                if let Some(find) = app.diff.find.as_mut() {
                    find.pop();
                }
            }
            KeyCode::Char(ch) if is_text_input(key.modifiers) => {
                app.diff.find.get_or_insert_with(String::new).push(ch);
            }
            KeyCode::Enter => app.overlay = Overlay::None,
            _ => {}
        },
        Overlay::TranscriptSearch => match key.code {
            KeyCode::Esc => app.overlay = Overlay::None,
            KeyCode::Backspace => {
                app.transcript_search_input.pop();
            }
            KeyCode::Char(ch) if is_text_input(key.modifiers) => {
                app.transcript_search_input.push(ch);
            }
            KeyCode::Enter => {
                let query = app.transcript_search_input.trim().to_owned();
                if query.is_empty() {
                    app.transcript.search = None;
                } else {
                    app.transcript.search = Some(query);
                    app.transcript.search_index = 0;
                    app.transcript.follow = false;
                }
                app.overlay = Overlay::None;
            }
            _ => {}
        },
        Overlay::AddProject => match key.code {
            KeyCode::Backspace => {
                app.new_project_path.pop();
            }
            KeyCode::Char('u') if ctrl => app.new_project_path.clear(),
            KeyCode::Char(ch) if is_text_input(key.modifiers) => app.new_project_path.push(ch),
            _ => return vec![Effect::DelegateKey(key)],
        },
        _ => return vec![Effect::DelegateKey(key)],
    }
    Vec::new()
}

fn reduce_review_comment_key(app: &mut App, key: KeyEvent) {
    match key.code {
        KeyCode::Esc => {
            app.overlay = Overlay::None;
            app.review_comment = None;
        }
        KeyCode::Tab => {
            if let Some(state) = app.review_comment.as_mut() {
                state.field = (state.field + 1) % 3;
            }
        }
        KeyCode::BackTab => {
            if let Some(state) = app.review_comment.as_mut() {
                state.field = (state.field + 2) % 3;
            }
        }
        KeyCode::Up | KeyCode::Left | KeyCode::Down | KeyCode::Right => {
            let delta: i64 = match key.code {
                KeyCode::Up | KeyCode::Left => -1,
                _ => 1,
            };
            if let Some(state) = app.review_comment.as_mut() {
                match state.field {
                    0 => {
                        let next = (i64::from(state.start_line) + delta).max(1) as u32;
                        state.start_line = next.min(state.end_line);
                    }
                    1 => {
                        state.end_line = (i64::from(state.end_line) + delta)
                            .max(i64::from(state.start_line))
                            as u32;
                    }
                    _ => {}
                }
            }
        }
        KeyCode::Backspace => {
            if let Some(state) = app.review_comment.as_mut()
                && state.field == 2
            {
                state.comment.pop();
            }
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            if let Some(state) = app.review_comment.as_mut()
                && state.field == 2
            {
                state.comment.push(ch);
            }
        }
        KeyCode::Enter => {
            if let Some(state) = app.review_comment.take() {
                app.composer.chips.push(MessageAttachment::Quote {
                    path: state.path,
                    start_line: state.start_line,
                    end_line: state.end_line,
                    snippet: state.snippet,
                    comment: if state.comment.trim().is_empty() {
                        None
                    } else {
                        Some(state.comment.trim().to_owned())
                    },
                });
                app.overlay = Overlay::None;
                app.focus = Focus::Composer;
                app.success("Commentaire ajouté au composer");
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Keymap;
    use crossterm::event::KeyEvent;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn sample_app() -> App {
        let mut app = App::new();
        app.keymap = Keymap::load_default();
        app
    }

    #[test]
    fn reduce_composer_typing_and_backspace_are_pure() {
        let mut app = sample_app();
        app.focus = Focus::Composer;
        for ch in "abc".chars() {
            assert!(reduce(&mut app, Action::Key(key(KeyCode::Char(ch)))).is_empty());
        }
        assert_eq!(app.composer.text, "abc");
        reduce(&mut app, Action::Key(key(KeyCode::Backspace)));
        assert_eq!(app.composer.text, "ab");
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Enter)));
        assert!(matches!(effects.as_slice(), [Effect::DelegateKey(_)]));
    }

    #[test]
    fn newline_uses_shift_or_ctrl_enter_not_ctrl_j() {
        let mut app = sample_app();
        app.focus = Focus::Composer;
        // Ctrl+J n'insère plus de saut de ligne.
        let effects = reduce(
            &mut app,
            Action::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)),
        );
        assert_eq!(app.composer.text, "");
        assert!(matches!(effects.as_slice(), [Effect::DelegateKey(_)]));
        assert!(effects.iter().all(|effect| matches!(
            effect,
            Effect::DelegateKey(k) if k.code == KeyCode::Char('j')
        )));

        for modifiers in [
            KeyModifiers::SHIFT,
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
        ] {
            assert!(
                reduce(
                    &mut app,
                    Action::Key(KeyEvent::new(KeyCode::Enter, modifiers))
                )
                .is_empty()
            );
        }
        assert_eq!(app.composer.text, "\n\n\n");
    }

    #[test]
    fn composer_cursor_edits_at_position() {
        let mut app = sample_app();
        app.focus = Focus::Composer;
        for ch in "hlo".chars() {
            reduce(&mut app, Action::Key(key(KeyCode::Char(ch))));
        }
        assert_eq!(app.composer.text, "hlo");
        reduce(
            &mut app,
            Action::Key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE)),
        );
        reduce(&mut app, Action::Key(key(KeyCode::Char('l'))));
        assert_eq!(app.composer.text, "hllo");
        assert_eq!(app.composer.cursor, 3);
        reduce(
            &mut app,
            Action::Key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL)),
        );
        assert_eq!(app.composer.text, "o");
        assert_eq!(app.composer.cursor, 0);
        reduce(
            &mut app,
            Action::Key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE)),
        );
        assert_eq!(app.composer.cursor, 1);
        reduce(
            &mut app,
            Action::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
        );
        assert_eq!(app.composer.text, "");
        assert_eq!(app.composer.cursor, 0);
    }

    #[test]
    fn reduce_palette_and_review_range_without_effects() {
        let mut app = sample_app();
        app.overlay = Overlay::Palette;
        app.palette.mode = PaletteMode::Commands;
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Char('d'))));
        assert!(effects.is_empty());
        assert_eq!(app.palette.query, "d");

        app.overlay = Overlay::ReviewComment;
        app.review_comment = Some(crate::state::ReviewCommentState {
            field: 0,
            path: "a.rs".to_owned(),
            start_line: 2,
            end_line: 4,
            snippet: "code".to_owned(),
            comment: String::new(),
        });
        reduce(&mut app, Action::Key(key(KeyCode::Tab)));
        assert_eq!(app.review_comment.as_ref().unwrap().field, 1);
        reduce(&mut app, Action::Key(key(KeyCode::Right)));
        assert_eq!(app.review_comment.as_ref().unwrap().end_line, 5);
        reduce(&mut app, Action::Key(key(KeyCode::Enter)));
        assert!(app.overlay == Overlay::None);
        assert_eq!(app.composer.chips.len(), 1);
        match &app.composer.chips[0] {
            MessageAttachment::Quote {
                start_line,
                end_line,
                ..
            } => {
                assert_eq!((*start_line, *end_line), (2, 5));
            }
            _ => panic!("citation attendue"),
        }
    }

    #[test]
    fn reduce_composer_accepts_altgr_characters() {
        let mut app = sample_app();
        app.focus = Focus::Composer;
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        for ch in ['@', '\\', '{', '[', '|', '~', '#', '^', '`', ']'] {
            let effects = reduce(
                &mut app,
                Action::Key(KeyEvent::new(KeyCode::Char(ch), altgr)),
            );
            assert!(effects.is_empty(), "caractère AltGr {ch:?} ignoré");
        }
        assert_eq!(app.composer.text, "@\\{[|~#^`]");
        // Un vrai raccourci Ctrl seul ne saisit pas de texte.
        let effects = reduce(
            &mut app,
            Action::Key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL)),
        );
        assert!(matches!(effects.as_slice(), [Effect::DelegateKey(_)]));
        // Un raccourci Alt seul non plus.
        let effects = reduce(
            &mut app,
            Action::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT)),
        );
        assert!(matches!(effects.as_slice(), [Effect::DelegateKey(_)]));
    }

    #[test]
    fn reduce_overlays_accept_altgr_characters() {
        let mut app = sample_app();
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        app.overlay = Overlay::Rename;
        app.rename.input.clear();
        let effects = reduce(
            &mut app,
            Action::Key(KeyEvent::new(KeyCode::Char('@'), altgr)),
        );
        assert!(effects.is_empty());
        assert_eq!(app.rename.input, "@");

        app.overlay = Overlay::Palette;
        app.palette.query.clear();
        let effects = reduce(
            &mut app,
            Action::Key(KeyEvent::new(KeyCode::Char('\\'), altgr)),
        );
        assert!(effects.is_empty());
        assert_eq!(app.palette.query, "\\");
    }

    #[test]
    fn reduce_tick_expires_toasts() {
        let mut app = sample_app();
        app.info("hello");
        assert!(!app.toasts.is_empty());
        let effects = reduce(&mut app, Action::Tick);
        assert!(matches!(effects.as_slice(), [Effect::Tick]));
    }
}
