use super::*;

pub(super) async fn handle_key(app: &mut App, key: KeyEvent, client: &Client) {
    // Copie avant tout le reste (par sécurité si le reducer délègue) : ne quitte jamais.
    if app.keymap.matches(Action::Copy, key) {
        if let Some(text) = app.selected_text() {
            copy_to_clipboard(app, &text, "Sélection copiée");
        } else if app.focus == Focus::Composer {
            copy_composer(app);
        } else {
            app.info("Rien à copier");
        }
        return;
    }
    if app.keymap.matches(Action::Quit, key) {
        app.quit = true;
        return;
    }
    if app.overlay != Overlay::None {
        handle_overlay_key(app, key, client).await;
        return;
    }
    if app.panel == Panel::Terminal && app.terminals.input_focus {
        handle_terminal_input(app, key, client).await;
        return;
    }
    if app.panel == Panel::Files && app.files.editing {
        handle_file_edit_key(app, key, client).await;
        return;
    }
    if app.panel == Panel::Files && (app.files.search_active || app.files.search_editing) {
        handle_panel_key(app, key, client).await;
        return;
    }
    // Raccourcis globaux (Ctrl/F-keys) actifs quel que soit le focus.
    if app.keymap.matches(Action::Palette, key) {
        app.overlay = Overlay::Palette;
        app.palette = Default::default();
        return;
    }
    if app.keymap.matches(Action::Search, key) {
        app.overlay = Overlay::Palette;
        app.palette = crate::state::PaletteState {
            mode: PaletteMode::Search,
            query: String::new(),
            selected: 0,
            ..Default::default()
        };
        app.search_result = None;
        return;
    }
    if app.keymap.matches(Action::Help, key) && app.focus != Focus::Composer {
        app.overlay = Overlay::Help;
        app.overlay_scroll = 0;
        return;
    }
    if app.keymap.matches(Action::NewThread, key) {
        open_new_thread(app, client);
        return;
    }
    if app.keymap.matches(Action::AddProject, key) {
        app.open_new_thread_after_project = app.projects.is_empty();
        app.new_project_path.clear();
        app.overlay = Overlay::AddProject;
        return;
    }
    if app.keymap.matches(Action::SwitchProject, key) {
        open_project_picker(app);
        return;
    }
    if app.keymap.matches(Action::ThreadSettings, key) {
        open_thread_settings(app, client);
        return;
    }
    if app.keymap.matches(Action::Queue, key) {
        app.overlay = Overlay::Queue;
        app.queue_state.selected = 0;
        return;
    }
    if app.keymap.matches(Action::MessageActions, key) {
        app.overlay = Overlay::MessageActions;
        app.message_actions = MessageActionsState::default();
        return;
    }
    if app.keymap.matches(Action::Stop, key) {
        execute_command(app, "stop", client).await;
        return;
    }
    if app.keymap.matches(Action::Refresh, key) {
        reload(app, client).await;
        app.success("État rechargé");
        return;
    }
    if app.keymap.matches(Action::Undo, key) {
        execute_command(app, "undo", client).await;
        return;
    }
    if app.keymap.matches(Action::Stash, key) {
        execute_command(app, "stash", client).await;
        return;
    }
    if app.keymap.matches(Action::CopyComposer, key) {
        copy_composer(app);
        return;
    }
    if app.keymap.matches(Action::AttachFile, key) {
        execute_command(app, "attach-file", client).await;
        return;
    }
    if app.keymap.matches(Action::TogglePanel, key) {
        app.panel = if app.panel == Panel::None {
            Panel::Diff
        } else {
            Panel::None
        };
        app.focus = if app.panel == Panel::None {
            Focus::Composer
        } else {
            Focus::Panel
        };
        ensure_diff_loaded(app, client).await;
        return;
    }
    if app.keymap.matches(Action::NextPanel, key) {
        app.panel = app.panel.next();
        app.focus = if app.panel == Panel::None {
            Focus::Composer
        } else {
            Focus::Panel
        };
        ensure_diff_loaded(app, client).await;
        return;
    }
    if app.keymap.matches(Action::FocusSidebar, key) {
        app.focus = Focus::Sidebar;
        return;
    }
    if app.keymap.matches(Action::FocusTranscript, key) {
        app.focus = Focus::Transcript;
        return;
    }
    if app.keymap.matches(Action::FocusComposer, key) {
        app.focus = Focus::Composer;
        app.composer.focused = true;
        return;
    }
    if app.keymap.matches(Action::FocusPanel, key) {
        if app.panel == Panel::None {
            app.panel = Panel::Diff;
        }
        app.focus = Focus::Panel;
        ensure_diff_loaded(app, client).await;
        return;
    }
    if app.keymap.matches(Action::Fork, key) {
        execute_command(app, "fork", client).await;
        return;
    }
    if app.keymap.matches(Action::Rewind, key) {
        execute_command(app, "rewind", client).await;
        return;
    }
    if app.keymap.matches(Action::Rollback, key) {
        execute_command(app, "rollback", client).await;
        return;
    }
    if app.keymap.matches(Action::ToggleTools, key) {
        execute_command(app, "toggle-tools", client).await;
        return;
    }
    if app.keymap.matches(Action::ToggleThinking, key) {
        execute_command(app, "toggle-thinking", client).await;
        return;
    }

    match app.focus {
        Focus::Composer => handle_composer_key(app, key, client).await,
        Focus::Sidebar => handle_sidebar_key(app, key, client).await,
        Focus::Transcript => handle_transcript_key(app, key, client).await,
        Focus::Panel => handle_panel_key(app, key, client).await,
    }
}
