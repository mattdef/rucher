use super::*;

pub(super) async fn handle_projects_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Up => app.project_selection = app.project_selection.saturating_sub(1),
        KeyCode::Down => {
            if app.project_selection + 1 < app.projects.len() {
                app.project_selection += 1;
            }
        }
        KeyCode::Enter => {
            let Some(project_id) = app
                .projects
                .get(app.project_selection)
                .map(|project| project.id)
            else {
                app.overlay = Overlay::None;
                return;
            };
            switch_project(app, client, project_id).await;
        }
        _ => {}
    }
}
