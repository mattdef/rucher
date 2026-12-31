use super::*;

mod confirm;
mod editors;
mod message_actions;
mod palette;
mod projects;
mod queue;
mod thread_setup;

use confirm::{handle_commit_key, handle_confirm_key, handle_permission_key};
use editors::{
    handle_diff_find_key, handle_file_prompt_key, handle_rename_key, handle_review_comment_key,
    handle_transcript_search_key,
};
use message_actions::handle_message_actions_key;
use palette::handle_palette_key;
use projects::handle_projects_key;
use queue::handle_queue_key;
use thread_setup::{handle_add_project_key, handle_new_thread_key, handle_thread_settings_key};

pub(super) async fn handle_overlay_key(app: &mut App, key: KeyEvent, client: &Client) {
    match app.overlay {
        Overlay::None => {}
        Overlay::Help => match key.code {
            KeyCode::Esc | KeyCode::Char('q') => app.overlay = Overlay::None,
            KeyCode::Up => app.overlay_scroll = app.overlay_scroll.saturating_sub(1),
            KeyCode::Down => app.overlay_scroll = app.overlay_scroll.saturating_add(1),
            KeyCode::PageUp => app.overlay_scroll = app.overlay_scroll.saturating_sub(10),
            KeyCode::PageDown => app.overlay_scroll = app.overlay_scroll.saturating_add(10),
            _ => {}
        },
        Overlay::AddProject => handle_add_project_key(app, key, client).await,
        Overlay::Projects => handle_projects_key(app, key, client).await,
        Overlay::Permission => handle_permission_key(app, key, client).await,
        Overlay::Commit => handle_commit_key(app, key, client).await,
        Overlay::NewThread => handle_new_thread_key(app, key, client).await,
        Overlay::Palette => handle_palette_key(app, key, client).await,
        Overlay::Queue => handle_queue_key(app, key, client).await,
        Overlay::ThreadSettings => handle_thread_settings_key(app, key, client).await,
        Overlay::MessageActions => handle_message_actions_key(app, key, client).await,
        Overlay::Rename => handle_rename_key(app, key, client).await,
        Overlay::Confirm => handle_confirm_key(app, key, client).await,
        Overlay::ReviewComment => handle_review_comment_key(app, key, client).await,
        Overlay::DiffFind => handle_diff_find_key(app, key, client).await,
        Overlay::TranscriptSearch => handle_transcript_search_key(app, key, client).await,
        Overlay::FilePrompt => handle_file_prompt_key(app, key, client).await,
        Overlay::Setup => handle_setup_key(app, key, client).await,
    }
}
