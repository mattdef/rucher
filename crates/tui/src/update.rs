//! Reducer pur de la TUI : `Action -> update(state) -> Vec<Effect>`.
//!
//! Aucune I/O, aucun accès client, aucune fonction `async` ici : les effets sont
//! exécutés par `crate::effects::execute_effects`.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use rucher_protocol::{MessageAttachment, Notification, ThreadId};

use crate::commands::{
    SlashSuggestion, mention_menu_query, mention_query_at, mention_suggestions, palette_items,
    slash_menu_query, slash_suggestions,
};
use crate::keymap::{Action as KeyAction, Keymap, is_text_input};
use crate::state::{App, CatalogFetch, Focus, Overlay, PaletteMode};

pub use crate::effects::runtime_mode_label;

/// Actions d'entrée de la boucle TUI.
#[derive(Debug)]
pub enum Action {
    Key(KeyEvent),
    Notification(Notification),
    Catalog(CatalogFetch),
    Tick,
}

/// Effets à exécuter hors du reducer.
#[derive(Debug)]
pub enum Effect {
    DelegateKey(KeyEvent),
    DelegateNotification(Notification),
    ApplyCatalog(CatalogFetch),
    CopyText(String),
    Tick,
    /// Charge les fichiers du workspace du thread pour les mentions `@`.
    LoadMentionFiles(ThreadId),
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
    if app.keymap.matches(KeyAction::Copy, key) {
        if let Some(text) = app.selected_text() {
            return vec![Effect::CopyText(text)];
        }
        app.clear_selection();
        if app.focus == Focus::Composer && !app.composer.text.is_empty() {
            return vec![Effect::CopyText(app.composer.text.clone())];
        }
        return Vec::new();
    }
    if app.keymap.matches(KeyAction::Quit, key) {
        app.quit = true;
        return Vec::new();
    }
    if app.selection.is_some() {
        app.clear_selection();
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
        // `Échap` ferme d'abord le menu de mentions sans quitter le composer ;
        // un second `Échap` (menu déjà fermé) repasse en navigation.
        if let Some(query) = mention_menu_query(app) {
            app.composer.mention_dismissed_at = Some(query.token_start);
            return Vec::new();
        }
        app.focus = Focus::Transcript;
        app.composer.focused = false;
        return Vec::new();
    }
    if let Some(effects) = handle_slash_menu_key(app, key) {
        return effects;
    }
    if let Some(effects) = handle_mention_menu_key(app, key) {
        return effects;
    }
    // Mention active avant l'édition : sert à détecter l'entrée dans un
    // nouveau token `@` (rechargement des fichiers) après coup.
    let mention_before =
        mention_query_at(&app.composer.text, app.composer.cursor).map(|query| query.token_start);
    if apply_composer_edit(app, key) {
        match mention_load_effect(app, mention_before) {
            Some(effect) => vec![effect],
            None => Vec::new(),
        }
    } else {
        vec![Effect::DelegateKey(key)]
    }
}

/// Effet de (re)chargement des fichiers de mentions quand l'édition qui vient
/// d'être appliquée fait entrer le curseur dans un nouveau token `@`, ou quand
/// le cache ne correspond pas encore au thread sélectionné. Frapper dans le
/// même token avec un cache à jour n'émet rien.
fn mention_load_effect(app: &App, mention_before: Option<usize>) -> Option<Effect> {
    let after = mention_query_at(&app.composer.text, app.composer.cursor)?;
    let thread_id = app.selected_thread()?.id;
    let is_new_token = mention_before != Some(after.token_start);
    let cache_mismatch = app.mention_files.thread_id != Some(thread_id);
    if is_new_token || cache_mismatch {
        Some(Effect::LoadMentionFiles(thread_id))
    } else {
        None
    }
}

/// Gère les touches du menu de commandes slash lorsqu'il est ouvert.
///
/// Retourne `Some(Vec::new())` quand la touche est consommée par le menu, et
/// `None` pour laisser le comportement normal du composer s'appliquer.
fn handle_slash_menu_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    let query = slash_menu_query(app)?.to_owned();
    let suggestions = slash_suggestions(app, &query);
    if suggestions.is_empty() {
        return None;
    }
    let total = suggestions.len();
    let selected = app.composer.slash_selected.min(total - 1);
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Up if !ctrl && !alt => {
            app.composer.slash_selected = selected.saturating_sub(1);
            Some(Vec::new())
        }
        KeyCode::Down if !ctrl && !alt => {
            app.composer.slash_selected = (selected + 1).min(total - 1);
            Some(Vec::new())
        }
        KeyCode::Tab if !ctrl && !alt => {
            accept_slash_suggestion(app, &suggestions[selected]);
            Some(Vec::new())
        }
        KeyCode::Enter
            if !key
                .modifiers
                .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            let command = &suggestions[selected];
            if slash_typed_matches(&query, command) {
                // Commande complète : laisser Entrée l'envoyer/exécuter.
                None
            } else {
                // Commande incomplète : compléter sans exécuter pour éviter
                // de lancer une commande non voulue pendant le filtrage.
                accept_slash_suggestion(app, command);
                Some(Vec::new())
            }
        }
        _ => None,
    }
}

fn slash_typed_matches(query: &str, command: &SlashSuggestion) -> bool {
    let typed = query.trim().to_lowercase();
    command.name.to_lowercase() == typed
        || command
            .aliases
            .iter()
            .any(|alias| alias.eq_ignore_ascii_case(&typed))
}

fn accept_slash_suggestion(app: &mut App, command: &SlashSuggestion) {
    app.composer.set_text(format!("/{}", command.name));
    app.composer.slash_selected = 0;
}

/// Gère les touches du menu de mentions `@fichier` lorsqu'il est ouvert.
///
/// Même contrat que le menu slash : `Some(Vec::new())` quand la touche est
/// consommée, `None` pour laisser le comportement normal du composer
/// s'appliquer — y compris quand il n'y a aucune suggestion, et quand
/// `Entrée` tombe sur un chemin déjà tapé exactement (le message part alors).
fn handle_mention_menu_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    let query = mention_menu_query(app)?;
    let suggestions = mention_suggestions(&app.mention_files.files, query.query);
    if suggestions.is_empty() {
        return None;
    }
    let total = suggestions.len();
    let selected = app.composer.mention_selected.min(total - 1);
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Up if !ctrl && !alt => {
            app.composer.mention_selected = selected.saturating_sub(1);
            Some(Vec::new())
        }
        KeyCode::Down if !ctrl && !alt => {
            app.composer.mention_selected = (selected + 1).min(total - 1);
            Some(Vec::new())
        }
        KeyCode::Tab if !ctrl && !alt => {
            let path = suggestions[selected].to_owned();
            accept_mention_suggestion(app, query.token_start, query.token_end, &path);
            Some(Vec::new())
        }
        KeyCode::Enter
            if !key
                .modifiers
                .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            let path = suggestions[selected];
            if mention_typed_matches(query.query, path) {
                // Chemin complet : laisser Entrée envoyer le message.
                None
            } else {
                let path = path.to_owned();
                accept_mention_suggestion(app, query.token_start, query.token_end, &path);
                Some(Vec::new())
            }
        }
        _ => None,
    }
}

fn mention_typed_matches(query: &str, path: &str) -> bool {
    query.to_lowercase() == path.to_lowercase()
}

/// Remplace le token de mention actif (`@` jusqu'à la fin du token) par
/// `@chemin`, avec un espace ajouté quand le caractère suivant le token
/// n'est pas un blanc (fin de texte incluse). Le curseur se place après le
/// chemin inséré (et l'espace ajouté le cas échéant) ; le texte avant et
/// après le token est préservé.
fn accept_mention_suggestion(app: &mut App, token_start: usize, token_end: usize, path: &str) {
    let needs_space = match app.composer.text[token_end..].chars().next() {
        None => true,
        Some(ch) => !ch.is_whitespace(),
    };
    let replacement = if needs_space {
        format!("@{path} ")
    } else {
        format!("@{path}")
    };
    let cursor = token_start + replacement.len();
    app.composer
        .text
        .replace_range(token_start..token_end, &replacement);
    app.composer.cursor = cursor;
    app.composer.history_index = None;
    app.composer.scroll = 0;
    app.composer.slash_selected = 0;
    app.composer.mention_selected = 0;
    // Le menu reste fermé pour ce token déjà résolu : le curseur peut se
    // trouver juste avant le blanc qui suivait le token d'origine.
    app.composer.mention_dismissed_at = Some(token_start);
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
    // Résolution par index : seul le contenu effectivement rappelé est cloné,
    // jamais la liste complète des prompts utilisateur à chaque frappe.
    let Some(detail) = app.detail.as_ref() else {
        return;
    };
    let count = detail
        .messages
        .iter()
        .filter(|message| message.role == rucher_protocol::MessageRole::User)
        .count();
    if count == 0 {
        return;
    }
    let next = match (app.composer.history_index, older) {
        (None, true) => Some(count - 1),
        (Some(index), true) => Some(index.saturating_sub(1)),
        (Some(index), false) => {
            if index + 1 < count {
                Some(index + 1)
            } else {
                None
            }
        }
        (None, false) => None,
    };
    let text = next
        .and_then(|index| {
            detail
                .messages
                .iter()
                .filter(|message| message.role == rucher_protocol::MessageRole::User)
                .nth(index)
        })
        .map(|message| message.content.clone())
        .unwrap_or_default();
    app.composer.text = text;
    app.composer.cursor = app.composer.text.len();
    app.composer.history_index = next;
    app.composer.scroll = 0;
    app.composer.slash_selected = 0;
    app.composer.mention_selected = 0;
    app.composer.mention_dismissed_at = None;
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
            KeyCode::Up => app.queue_state.selected = app.queue_state.selected.saturating_sub(1),
            KeyCode::Down => {
                if app.queue_state.selected + 1 < app.queue_state.turns.len() {
                    app.queue_state.selected += 1;
                }
            }
            _ => return vec![Effect::DelegateKey(key)],
        },
        Overlay::ThreadSettings => match key.code {
            KeyCode::Esc => app.overlay = Overlay::None,
            KeyCode::Tab | KeyCode::Down => {
                app.thread_settings.field = (app.thread_settings.field + 1) % 5;
            }
            KeyCode::BackTab | KeyCode::Up => {
                app.thread_settings.field = (app.thread_settings.field + 4) % 5;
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
        Overlay::FilePrompt => match key.code {
            KeyCode::Esc => {
                app.overlay = Overlay::None;
                app.file_prompt = None;
            }
            KeyCode::Backspace => {
                if let Some(prompt) = app.file_prompt.as_mut() {
                    prompt.input.pop();
                }
            }
            KeyCode::Char('u') if ctrl => {
                if let Some(prompt) = app.file_prompt.as_mut() {
                    prompt.input.clear();
                }
            }
            KeyCode::Char(ch) if is_text_input(key.modifiers) => {
                if let Some(prompt) = app.file_prompt.as_mut() {
                    prompt.input.push(ch);
                }
            }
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
            KeyCode::Esc => {
                app.overlay = Overlay::None;
                app.diff.set_find(app.diff.find.clone());
            }
            KeyCode::Backspace => {
                let mut find = app.diff.find.clone().unwrap_or_default();
                find.pop();
                app.diff.set_find(Some(find));
            }
            KeyCode::Char('u') if ctrl => app.diff.set_find(None),
            KeyCode::Char(ch) if is_text_input(key.modifiers) => {
                let mut find = app.diff.find.clone().unwrap_or_default();
                find.push(ch);
                app.diff.set_find(Some(find));
            }
            KeyCode::Enter => {
                app.overlay = Overlay::None;
                app.diff.set_find(app.diff.find.clone());
            }
            _ => {}
        },
        Overlay::TranscriptSearch => match key.code {
            KeyCode::Esc => app.overlay = Overlay::None,
            KeyCode::Backspace => {
                app.transcript.search_input.pop();
            }
            KeyCode::Char(ch) if is_text_input(key.modifiers) => {
                app.transcript.search_input.push(ch);
            }
            KeyCode::Enter => {
                let query = app.transcript.search_input.trim().to_owned();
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
    fn reduce_file_prompt_edits_and_escape_clears_state() {
        let mut app = sample_app();
        app.overlay = Overlay::FilePrompt;
        app.file_prompt = Some(crate::state::FilePromptState {
            action: crate::state::FilePromptAction::NewFolder,
            input: "src/".to_owned(),
        });
        for ch in "abc".chars() {
            assert!(reduce(&mut app, Action::Key(key(KeyCode::Char(ch)))).is_empty());
        }
        assert_eq!(app.file_prompt.as_ref().unwrap().input, "src/abc");
        reduce(&mut app, Action::Key(key(KeyCode::Backspace)));
        assert_eq!(app.file_prompt.as_ref().unwrap().input, "src/ab");
        let effects = reduce(
            &mut app,
            Action::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
        );
        assert!(effects.is_empty());
        assert_eq!(app.file_prompt.as_ref().unwrap().input, "");
        reduce(&mut app, Action::Key(key(KeyCode::Esc)));
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.file_prompt.is_none());
    }

    #[test]
    fn reduce_tick_expires_toasts() {
        let mut app = sample_app();
        app.info("hello");
        assert!(!app.toasts.is_empty());
        let effects = reduce(&mut app, Action::Tick);
        assert!(matches!(effects.as_slice(), [Effect::Tick]));
    }

    #[test]
    fn slash_menu_filters_navigates_and_completes_commands() {
        let mut app = sample_app();
        app.focus = Focus::Composer;
        for ch in "/di".chars() {
            let effects = reduce(&mut app, Action::Key(key(KeyCode::Char(ch))));
            assert!(effects.is_empty());
        }
        assert_eq!(app.composer.text, "/di");
        assert_eq!(
            crate::commands::slash_suggestions(&app, "di")
                .first()
                .map(|command| command.name.as_str()),
            Some("diff")
        );

        let effects = reduce(&mut app, Action::Key(key(KeyCode::Tab)));
        assert!(effects.is_empty());
        assert_eq!(app.composer.text, "/diff");

        // Entrée sur une commande exacte délègue l'envoi (exécution slash).
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Enter)));
        assert!(matches!(effects.as_slice(), [Effect::DelegateKey(k)] if k.code == KeyCode::Enter));
    }

    #[test]
    fn slash_menu_enter_completes_incomplete_command_and_arrows_navigate() {
        let mut app = sample_app();
        app.focus = Focus::Composer;
        app.composer.set_text("/");
        let total = crate::commands::slash_suggestions(&app, "").len();
        assert!(total > 2);

        let effects = reduce(&mut app, Action::Key(key(KeyCode::Down)));
        assert!(effects.is_empty());
        assert_eq!(app.composer.slash_selected, 1);
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Up)));
        assert!(effects.is_empty());
        assert_eq!(app.composer.slash_selected, 0);

        let first = crate::commands::slash_suggestions(&app, "")[0].name.clone();
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Enter)));
        assert!(effects.is_empty());
        assert_eq!(app.composer.text, format!("/{first}"));

        // Filtrer en saisissant réinitialise la sélection.
        app.composer.set_text("/");
        reduce(&mut app, Action::Key(key(KeyCode::Down)));
        assert_eq!(app.composer.slash_selected, 1);
        reduce(&mut app, Action::Key(key(KeyCode::Char('d'))));
        assert_eq!(app.composer.slash_selected, 0);

        // Un alias exact s'exécute sans être réécrit.
        app.composer.set_text("/projects");
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Enter)));
        assert!(matches!(effects.as_slice(), [Effect::DelegateKey(_)]));
        assert_eq!(app.composer.text, "/projects");
    }

    fn mention_app(files: &[&str]) -> (App, ThreadId) {
        let mut app = sample_app();
        app.focus = Focus::Composer;
        let thread_id = ThreadId::new();
        app.threads.push(rucher_protocol::ThreadSummary {
            id: thread_id,
            project_id: rucher_protocol::ProjectId::new(),
            title: "Thread mentions".to_owned(),
            provider_id: "fake".to_owned(),
            model_id: "fake-fast".to_owned(),
            model_variant: None,
            agent_id: None,
            runtime_mode: rucher_protocol::RuntimeMode::Auto,
            status: rucher_protocol::ThreadStatus::Idle,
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
        });
        app.mention_files.files = files.iter().map(|path| path.to_string()).collect();
        (app, thread_id)
    }

    #[test]
    fn mention_at_key_loads_files_once_per_token() {
        let (mut app, thread_id) = mention_app(&[]);
        // Frapper `@` ouvre un nouveau token : chargement des fichiers.
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Char('@'))));
        assert!(matches!(effects.as_slice(), [Effect::LoadMentionFiles(id)] if *id == thread_id));
        assert_eq!(app.composer.text, "@");

        // Chargement terminé (cache du thread rempli par l'effet) : les
        // frappes suivantes dans le même token ne rechargent rien.
        app.mention_files.thread_id = Some(thread_id);
        app.mention_files.files = vec!["src/lib.rs".to_owned()];
        for ch in "lib".chars() {
            let effects = reduce(&mut app, Action::Key(key(KeyCode::Char(ch))));
            assert!(effects.is_empty(), "rechargement superflu pour {ch:?}");
        }
        assert_eq!(app.composer.text, "@lib");

        // Un nouveau token `@` recharge.
        assert!(reduce(&mut app, Action::Key(key(KeyCode::Char(' ')))).is_empty());
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Char('@'))));
        assert!(matches!(effects.as_slice(), [Effect::LoadMentionFiles(id)] if *id == thread_id));

        // `foo@bar` ne déclenche rien.
        let (mut app, _) = mention_app(&[]);
        for ch in "foo@bar".chars() {
            let effects = reduce(&mut app, Action::Key(key(KeyCode::Char(ch))));
            assert!(effects.is_empty(), "chargement superflu pour {ch:?}");
        }
        assert_eq!(app.composer.text, "foo@bar");
    }

    #[test]
    fn mention_menu_navigates_and_inserts_with_tab_and_enter() {
        let (mut app, thread_id) = mention_app(&["src/lib.rs", "src/lib_test.rs", "docs/guide.md"]);
        app.mention_files.thread_id = Some(thread_id);
        app.composer.set_text("@lib");

        // Navigation bornée dans les suggestions filtrées.
        assert!(reduce(&mut app, Action::Key(key(KeyCode::Up))).is_empty());
        assert_eq!(app.composer.mention_selected, 0);
        assert!(reduce(&mut app, Action::Key(key(KeyCode::Down))).is_empty());
        assert_eq!(app.composer.mention_selected, 1);
        assert!(reduce(&mut app, Action::Key(key(KeyCode::Down))).is_empty());
        assert_eq!(app.composer.mention_selected, 1);
        assert!(reduce(&mut app, Action::Key(key(KeyCode::Up))).is_empty());
        assert_eq!(app.composer.mention_selected, 0);
        assert!(reduce(&mut app, Action::Key(key(KeyCode::Down))).is_empty());

        // Tab insère la sélection, espace ajouté en fin de texte, curseur après.
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Tab)));
        assert!(effects.is_empty());
        assert_eq!(app.composer.text, "@src/lib_test.rs ");
        assert_eq!(app.composer.cursor, app.composer.text.len());
        assert_eq!(app.composer.mention_selected, 0);

        // Entrée insère aussi quand le chemin n'est pas encore complet.
        app.composer.set_text("@lib");
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Enter)));
        assert!(effects.is_empty());
        assert_eq!(app.composer.text, "@src/lib.rs ");
        assert_eq!(app.composer.cursor, app.composer.text.len());
    }

    #[test]
    fn mention_enter_on_exact_path_delegates_send() {
        let (mut app, thread_id) = mention_app(&["src/lib.rs", "src/lib_test.rs"]);
        app.mention_files.thread_id = Some(thread_id);

        // Chemin déjà tapé exactement (insensible à la casse) : Entrée envoie.
        app.composer.set_text("@src/lib.rs");
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Enter)));
        assert!(matches!(effects.as_slice(), [Effect::DelegateKey(k)] if k.code == KeyCode::Enter));
        assert_eq!(app.composer.text, "@src/lib.rs");

        app.composer.set_text("@SRC/LIB.RS");
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Enter)));
        assert!(matches!(effects.as_slice(), [Effect::DelegateKey(_)]));
        assert_eq!(app.composer.text, "@SRC/LIB.RS");

        // Aucune suggestion : les touches ne sont pas consommées par le menu.
        app.composer.set_text("@zzzz");
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Tab)));
        assert!(matches!(effects.as_slice(), [Effect::DelegateKey(k)] if k.code == KeyCode::Tab));
        assert_eq!(app.composer.text, "@zzzz");
    }

    #[test]
    fn mention_escape_closes_menu_then_second_escape_leaves_composer() {
        let (mut app, thread_id) = mention_app(&["src/lib.rs"]);
        app.mention_files.thread_id = Some(thread_id);
        app.composer.set_text("@lib");
        assert!(crate::commands::mention_menu_query(&app).is_some());

        let effects = reduce(&mut app, Action::Key(key(KeyCode::Esc)));
        assert!(effects.is_empty());
        assert_eq!(app.focus, Focus::Composer);
        assert!(crate::commands::mention_menu_query(&app).is_none());

        // Continuer dans le même token ne rouvre pas le menu fermé.
        assert!(reduce(&mut app, Action::Key(key(KeyCode::Char('x')))).is_empty());
        assert_eq!(app.composer.text, "@libx");
        assert!(crate::commands::mention_menu_query(&app).is_none());

        // Second Échap : retour à la navigation, comme avant.
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Esc)));
        assert!(effects.is_empty());
        assert_eq!(app.focus, Focus::Transcript);
        assert!(!app.composer.focused);
    }

    #[test]
    fn mention_insertion_in_middle_of_text_preserves_suffix() {
        let (mut app, thread_id) = mention_app(&["src/lib.rs"]);
        app.mention_files.thread_id = Some(thread_id);

        // Curseur en fin du token `@lib`, texte après le token préservé.
        app.composer.set_text("voir @lib le code");
        app.composer.cursor = "voir @lib".len();
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Tab)));
        assert!(effects.is_empty());
        assert_eq!(app.composer.text, "voir @src/lib.rs le code");
        assert_eq!(app.composer.cursor, "voir @src/lib.rs".len());
        assert!(crate::commands::mention_menu_query(&app).is_none());

        // Curseur au milieu du token : tout le token est remplacé.
        app.composer.set_text("@libXYZ suite");
        app.composer.cursor = "@lib".len();
        let effects = reduce(&mut app, Action::Key(key(KeyCode::Tab)));
        assert!(effects.is_empty());
        assert_eq!(app.composer.text, "@src/lib.rs suite");
        assert_eq!(app.composer.cursor, "@src/lib.rs".len());
    }
}
