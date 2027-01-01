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
        create_new_thread_direct(app, client, None).await;
        return;
    }
    if app.keymap.matches(Action::AddProject, key) {
        app.pending_new_thread = if app.projects.is_empty() {
            Some(PendingNewThread::Form(None))
        } else {
            None
        };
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
    if app.keymap.matches(Action::NextAgent, key) {
        cycle_thread_agent(app, client).await;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::test_support::{
        app_with_threads, detail_for, provider, start_mock, summary,
    };
    use std::sync::Arc;

    #[tokio::test]
    async fn ctrl_n_creates_thread_directly() {
        let (mut app, alpha, _first, _second) = app_with_threads();
        app.providers = vec![provider("fake", true)];
        app.agents = vec![rucher_protocol::AgentInfo {
            id: "orchestrator".to_owned(),
            name: "Orchestrator".to_owned(),
            description: String::new(),
            provider_id: Some("fake".to_owned()),
            model_id: None,
            model_variant: None,
            runtime_mode: None,
            delegates: true,
        }];
        let created_summary = summary(alpha.id, "Créé");
        let created_id = created_summary.id;
        let created_detail = detail_for(&created_summary);
        let (client, server) = start_mock(Arc::new(move |method, _p| match method {
            "provider.models" => Ok(serde_json::to_value(ProviderModelsResult {
                models: vec![ModelInfo::new("fake-fast", "Fake Fast")],
            })
            .unwrap()),
            "thread.create" => Ok(serde_json::to_value(&created_detail).unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        let before = app.threads.len();
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL),
            &client,
        )
        .await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.focus, Focus::Composer);
        assert_eq!(app.threads.len(), before + 1);
        assert_eq!(app.detail.as_ref().unwrap().summary.id, created_id);
        let params = server.last_params("thread.create").unwrap();
        assert_eq!(params["agentId"], "orchestrator");
        assert_eq!(params["providerId"], "fake");
    }

    // ---------- Maj+Tab : agent suivant ----------

    fn switch_agent(
        id: &str,
        name: &str,
        provider_id: &str,
        model_id: &str,
        model_variant: &str,
        runtime_mode: RuntimeMode,
    ) -> rucher_protocol::AgentInfo {
        rucher_protocol::AgentInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            description: String::new(),
            provider_id: Some(provider_id.to_owned()),
            model_id: Some(model_id.to_owned()),
            model_variant: Some(model_variant.to_owned()),
            runtime_mode: Some(runtime_mode),
            delegates: false,
        }
    }

    fn switch_model(id: &str, variants: &[&str]) -> ModelInfo {
        ModelInfo::new(id, id).with_variants(
            variants
                .iter()
                .map(|variant| rucher_protocol::ModelVariant::new(*variant, *variant))
                .collect(),
        )
    }

    /// App avec deux agents configurés (provider/modèle/variant/mode
    /// distincts) et un thread courant sur `fake`/`fake-pro`/`low`/`Auto`.
    fn cycling_app(current_agent_id: Option<&str>) -> (App, ThreadSummary) {
        let (mut app, _alpha, first, _second) = app_with_threads();
        let mut fake = provider("fake", true);
        fake.capabilities.models = vec![
            switch_model("fake-fast", &["low"]),
            switch_model("fake-pro", &["low", "high"]),
        ];
        fake.capabilities.permission_modes = vec![RuntimeMode::Auto, RuntimeMode::ReadOnly];
        let mut codex = provider("codex", true);
        codex.capabilities.models = vec![
            switch_model("codex-fast", &["low"]),
            switch_model("codex-pro", &["low", "high"]),
        ];
        codex.capabilities.permission_modes = vec![RuntimeMode::ReadOnly, RuntimeMode::Auto];
        app.providers = vec![fake, codex];
        app.agents = vec![
            switch_agent(
                "orchestrator",
                "Orchestrateur",
                "fake",
                "fake-pro",
                "low",
                RuntimeMode::Auto,
            ),
            switch_agent(
                "explorer",
                "Explorateur",
                "codex",
                "codex-pro",
                "high",
                RuntimeMode::ReadOnly,
            ),
        ];
        let mut current = first.clone();
        current.agent_id = current_agent_id.map(str::to_owned);
        current.provider_id = "fake".to_owned();
        current.model_id = "fake-pro".to_owned();
        current.model_variant = Some("low".to_owned());
        current.runtime_mode = RuntimeMode::Auto;
        app.threads[0] = current.clone();
        app.detail = Some(detail_for(&current));
        app.selected = 0;
        (app, current)
    }

    fn updated_detail(
        base: &ThreadSummary,
        agent_id: &str,
        provider_id: &str,
        model_id: &str,
        model_variant: &str,
        runtime_mode: RuntimeMode,
    ) -> ThreadDetail {
        let mut updated = base.clone();
        updated.agent_id = Some(agent_id.to_owned());
        updated.provider_id = provider_id.to_owned();
        updated.model_id = model_id.to_owned();
        updated.model_variant = Some(model_variant.to_owned());
        updated.runtime_mode = runtime_mode;
        detail_for(&updated)
    }

    fn cycling_mock(updated: ThreadDetail) -> crate::effects::test_support::MockHandler {
        Arc::new(move |method, params| match method {
            "provider.models" => {
                let models = if params["providerId"] == "codex" {
                    vec![
                        switch_model("codex-fast", &["low"]),
                        switch_model("codex-pro", &["low", "high"]),
                    ]
                } else {
                    vec![
                        switch_model("fake-fast", &["low"]),
                        switch_model("fake-pro", &["low", "high"]),
                    ]
                };
                Ok(serde_json::to_value(ProviderModelsResult { models }).unwrap())
            }
            "thread.update" => Ok(serde_json::to_value(&updated).unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        })
    }

    #[tokio::test]
    async fn backtab_with_and_without_shift_cycles_to_next_agent() {
        for modifiers in [KeyModifiers::SHIFT, KeyModifiers::NONE] {
            let (mut app, current) = cycling_app(Some("orchestrator"));
            let updated = updated_detail(
                &current,
                "explorer",
                "codex",
                "codex-pro",
                "high",
                RuntimeMode::ReadOnly,
            );
            let (client, server) = start_mock(cycling_mock(updated)).await;
            handle_key(
                &mut app,
                KeyEvent::new(KeyCode::BackTab, modifiers),
                &client,
            )
            .await;
            let params = server.last_params("thread.update").unwrap();
            assert_eq!(params["agentId"], "explorer", "modificateurs {modifiers:?}");
            assert_eq!(params["providerId"], "codex");
            assert_eq!(params["modelId"], "codex-pro");
            assert_eq!(params["modelVariant"], "high");
            assert_eq!(params["runtimeMode"], "readOnly");
            let detail = app.detail.as_ref().unwrap();
            assert_eq!(detail.summary.agent_id.as_deref(), Some("explorer"));
            assert_eq!(detail.summary.provider_id, "codex");
            assert_eq!(detail.summary.model_id, "codex-pro");
            assert_eq!(detail.summary.model_variant.as_deref(), Some("high"));
            assert_eq!(detail.summary.runtime_mode, RuntimeMode::ReadOnly);
            assert_eq!(
                app.threads[0].agent_id.as_deref(),
                Some("explorer"),
                "résumé du thread mis à jour (upsert)"
            );
            assert!(
                app.status.contains("explorer") || app.status.contains("Explorateur"),
                "{}",
                app.status
            );
            assert_eq!(app.overlay, Overlay::None);
        }
    }

    #[tokio::test]
    async fn backtab_from_last_agent_wraps_to_first() {
        let (mut app, mut current) = cycling_app(Some("explorer"));
        current.provider_id = "codex".to_owned();
        current.model_id = "codex-pro".to_owned();
        current.model_variant = Some("high".to_owned());
        current.runtime_mode = RuntimeMode::ReadOnly;
        app.threads[0] = current.clone();
        app.detail = Some(detail_for(&current));
        let updated = updated_detail(
            &current,
            "orchestrator",
            "fake",
            "fake-pro",
            "low",
            RuntimeMode::Auto,
        );
        let (client, server) = start_mock(cycling_mock(updated)).await;
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            &client,
        )
        .await;
        let params = server.last_params("thread.update").unwrap();
        assert_eq!(
            params["agentId"], "orchestrator",
            "cyclique : dernier -> premier"
        );
        assert_eq!(params["providerId"], "fake");
        assert_eq!(params["modelId"], "fake-pro");
        assert_eq!(params["modelVariant"], "low");
        assert_eq!(params["runtimeMode"], "auto");
        assert_eq!(
            app.detail.as_ref().unwrap().summary.agent_id.as_deref(),
            Some("orchestrator")
        );
    }

    #[tokio::test]
    async fn backtab_without_known_agent_targets_first_agent() {
        for current_agent in [None, Some("agent-supprime")] {
            let (mut app, current) = cycling_app(current_agent);
            let updated = updated_detail(
                &current,
                "orchestrator",
                "fake",
                "fake-pro",
                "low",
                RuntimeMode::Auto,
            );
            let (client, server) = start_mock(cycling_mock(updated)).await;
            handle_key(
                &mut app,
                KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
                &client,
            )
            .await;
            let params = server.last_params("thread.update").unwrap();
            assert_eq!(
                params["agentId"], "orchestrator",
                "agent courant {current_agent:?} -> premier agent"
            );
        }
    }

    #[tokio::test]
    async fn backtab_without_thread_or_agents_errors_without_update() {
        // Aucun thread chargé.
        let (mut app, _current) = cycling_app(Some("orchestrator"));
        app.detail = None;
        let (client, server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            &client,
        )
        .await;
        assert!(
            app.status.contains("Aucun thread sélectionné"),
            "{}",
            app.status
        );
        assert_eq!(server.count("thread.update"), 0);
        assert_eq!(server.count("provider.models"), 0);

        // Aucun agent disponible.
        let (mut app2, _current2) = cycling_app(Some("orchestrator"));
        app2.agents.clear();
        let (client2, server2) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        handle_key(
            &mut app2,
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            &client2,
        )
        .await;
        assert!(
            app2.status.contains("Aucun agent disponible"),
            "{}",
            app2.status
        );
        assert_eq!(server2.count("thread.update"), 0);
        assert_eq!(server2.count("provider.models"), 0);
    }

    #[tokio::test]
    async fn backtab_in_overlay_does_not_cycle_agent() {
        let (mut app, _current) = cycling_app(Some("orchestrator"));
        app.overlay = Overlay::ThreadSettings;
        app.thread_settings.field = 0;
        let (client, server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            &client,
        )
        .await;
        assert_eq!(server.count("thread.update"), 0);
        assert_eq!(server.count("provider.models"), 0);
        assert_eq!(app.overlay, Overlay::ThreadSettings);
        assert_eq!(
            app.thread_settings.field, 4,
            "navigation d'overlay préservée (champ précédent)"
        );
        assert_eq!(
            app.detail.as_ref().unwrap().summary.agent_id.as_deref(),
            Some("orchestrator")
        );
    }

    #[tokio::test]
    async fn backtab_update_failure_leaves_thread_unchanged() {
        let (mut app, _current) = cycling_app(Some("orchestrator"));
        let (client, _server) = start_mock(Arc::new(move |method, params| match method {
            "provider.models" => {
                let models = vec![switch_model("codex-pro", &["low", "high"])];
                let _ = params;
                Ok(serde_json::to_value(ProviderModelsResult { models }).unwrap())
            }
            "thread.update" => Err("boom serveur".to_owned()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        handle_key(
            &mut app,
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            &client,
        )
        .await;
        assert!(
            app.status.contains("Changement d'agent échoué"),
            "{}",
            app.status
        );
        assert_eq!(
            app.detail.as_ref().unwrap().summary.agent_id.as_deref(),
            Some("orchestrator"),
            "aucune mutation d'état en échec"
        );
    }
}
