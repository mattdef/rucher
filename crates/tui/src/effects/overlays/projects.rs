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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use rucher_protocol::{ActivityListResult, ThreadListResult};

    use super::*;
    use crate::effects::test_support::{
        app_with_threads, detail_for, project, start_mock, summary,
    };

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[tokio::test]
    async fn projects_navigation_is_bounded_and_escape_closes() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.overlay = Overlay::Projects;
        app.projects.push(project("beta", false));
        app.project_selection = 0;

        handle_projects_key(&mut app, key(KeyCode::Up), &client).await;
        assert_eq!(app.project_selection, 0);
        handle_projects_key(&mut app, key(KeyCode::Down), &client).await;
        assert_eq!(app.project_selection, 1);
        handle_projects_key(&mut app, key(KeyCode::Down), &client).await;
        assert_eq!(app.project_selection, 1);
        handle_projects_key(&mut app, key(KeyCode::Esc), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.current_project_id, Some(app.projects[0].id));
    }

    #[tokio::test]
    async fn projects_enter_without_project_closes() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.overlay = Overlay::Projects;
        app.projects.clear();
        app.project_selection = 0;
        handle_projects_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(server.count("thread.list"), 0);
    }

    #[tokio::test]
    async fn projects_enter_current_project_closes_without_fetch() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.overlay = Overlay::Projects;
        app.project_selection = 0;
        handle_projects_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(server.count("thread.list"), 0);
    }

    #[tokio::test]
    async fn projects_enter_other_project_switches_and_loads() {
        let (mut app, alpha, first, _second) = app_with_threads();
        let beta = project("beta", true);
        let beta_thread = summary(beta.id, "Beta thread");
        let beta_detail = detail_for(&beta_thread);
        let beta_threads = vec![beta_thread.clone()];
        let (client, server) = start_mock(Arc::new(move |method, _params| match method {
            "thread.list" => Ok(serde_json::to_value(ThreadListResult {
                threads: beta_threads.clone(),
            })
            .unwrap()),
            "thread.get" => Ok(serde_json::to_value(&beta_detail).unwrap()),
            "activity.list" => Ok(serde_json::to_value(ActivityListResult {
                entries: Vec::new(),
            })
            .unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        app.overlay = Overlay::Projects;
        app.projects.push(beta);
        app.project_selection = 1;
        app.marked.insert(first.id);

        handle_projects_key(&mut app, key(KeyCode::Enter), &client).await;

        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.current_project_id, Some(app.projects[1].id));
        assert_ne!(app.current_project_id, Some(alpha.id));
        assert_eq!(app.threads.len(), 1);
        assert_eq!(app.threads[0].id, beta_thread.id);
        assert_eq!(app.detail.as_ref().unwrap().summary.id, beta_thread.id);
        assert!(app.marked.is_empty(), "le contexte projet est réinitialisé");
        assert!(
            app.status.contains("Projet courant : beta"),
            "{}",
            app.status
        );
        let params = server.last_params("thread.list").unwrap();
        assert_eq!(
            params["projectId"],
            serde_json::to_value(beta_thread.project_id).unwrap()
        );
    }

    #[tokio::test]
    async fn projects_enter_fetch_failure_reports_error_and_closes() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, _server) =
            start_mock(Arc::new(|method, _params| Err(format!("boom {method}")))).await;
        app.overlay = Overlay::Projects;
        app.projects.push(project("beta", true));
        app.project_selection = 1;
        let before = app.current_project_id;

        handle_projects_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.current_project_id, before);
        assert!(
            app.status.contains("Threads du projet indisponibles"),
            "{}",
            app.status
        );
    }
}
