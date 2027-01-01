//! Overlay de configuration `/setup` : édition en mémoire du snapshot
//! `config.get` (providers et agents), enregistrement via `config.update`
//! avec rechargement immédiat du registre côté serveur.

use super::*;
use crate::state::{CatalogTarget, SetupEditor, SetupState, SetupTab};

/// Charge le snapshot de configuration depuis le serveur.
async fn fetch_config_snapshot(client: &Client) -> Result<ConfigSnapshot, RucherError> {
    fetch_json(client, Method::ConfigGet, Some(json!({}))).await
}

/// Ouvre l'overlay de configuration (commande `/setup` ou palette).
pub(super) async fn open_setup(app: &mut App, client: &Client) {
    match fetch_config_snapshot(client).await {
        Ok(snapshot) => open_setup_snapshot(app, snapshot, false),
        Err(err) => app.error(format!("Configuration indisponible: {err}")),
    }
}

/// Premier démarrage : si `config.toml` n'existe pas encore, ouvre
/// l'overlay avec les providers détectés pré-activés dans le brouillon.
/// Toute erreur est ignorée silencieusement (pas de toast au démarrage).
pub async fn open_setup_if_first_run(app: &mut App, client: &Client) {
    if let Ok(snapshot) = fetch_config_snapshot(client).await
        && !snapshot.exists
    {
        open_setup_snapshot(app, snapshot, true);
    }
}

fn open_setup_snapshot(app: &mut App, mut snapshot: ConfigSnapshot, first_run: bool) {
    apply_notifications_snapshot(app, &snapshot);
    let mut activated = 0usize;
    let mut message = None;
    if first_run {
        activated = preactivate_detected_providers(&mut snapshot);
        message = Some(if activated > 0 {
            "Fournisseurs détectés pré-activés : vérifiez puis enregistrez avec s (Échap pour ignorer)"
                .to_owned()
        } else {
            "Aucun fournisseur détecté : activez un provider puis enregistrez avec s (Échap pour ignorer)"
                .to_owned()
        });
    }
    app.setup = SetupState {
        snapshot: Some(snapshot),
        tab: SetupTab::Providers,
        selected: 0,
        editor: None,
        dirty: activated > 0,
        first_run,
        saving: false,
        error: None,
        message,
        catalog_request_id: 0,
        catalog_loading_provider: None,
        catalog_error: None,
        models: std::collections::HashMap::new(),
    };
    app.overlay = Overlay::Setup;
    app.overlay_scroll = 0;
}

/// Pré-active les providers détectés (brouillon mémoire uniquement) ;
/// retourne le nombre de providers ainsi activés.
fn preactivate_detected_providers(snapshot: &mut ConfigSnapshot) -> usize {
    let mut activated = 0;
    for provider in &mut snapshot.providers {
        if provider.detected_program.is_some() && !provider.enabled {
            provider.enabled = true;
            activated += 1;
        }
    }
    activated
}

/// Valeur nettoyée : `trim`, vide → `None`.
fn cleaned(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// Commande normalisée : vide ou `auto` (insensible à la casse) → `None`.
fn normalized_command(value: Option<&str>) -> Option<String> {
    cleaned(value).filter(|text| !text.eq_ignore_ascii_case("auto"))
}

/// Construit les paramètres `config.update` depuis le brouillon courant :
/// tous les providers et agents du snapshot sont envoyés, normalisés.
fn build_config_update_params(snapshot: &ConfigSnapshot) -> ConfigUpdateParams {
    ConfigUpdateParams {
        providers: snapshot
            .providers
            .iter()
            .map(|provider| ProviderConfigUpdate {
                id: provider.id.clone(),
                enabled: provider.enabled,
                command: normalized_command(provider.command.as_deref()),
                args: provider.args.clone(),
            })
            .collect(),
        agents: snapshot
            .agents
            .iter()
            .map(|agent| AgentConfigUpdate {
                id: agent.id.clone(),
                provider_id: cleaned(agent.provider_id.as_deref()),
                model_id: cleaned(agent.model_id.as_deref()),
                model_variant: cleaned(agent.model_variant.as_deref()),
            })
            .collect(),
    }
}

/// Découpe une ligne d'arguments de CLI : séparateur blanc, guillemets
/// doubles pour garder les espaces dans un argument. Vide → aucun argument.
fn parse_cli_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut has_current = false;
    let mut in_quotes = false;
    for ch in input.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                has_current = true;
            }
            ch if ch.is_whitespace() && !in_quotes => {
                if has_current {
                    args.push(std::mem::take(&mut current));
                    has_current = false;
                }
            }
            ch => {
                current.push(ch);
                has_current = true;
            }
        }
    }
    if has_current {
        args.push(current);
    }
    args
}

// --- Navigation commune ----------------------------------------------------

fn list_len(app: &App) -> usize {
    let Some(snapshot) = &app.setup.snapshot else {
        return 0;
    };
    match app.setup.tab {
        SetupTab::Providers => snapshot.providers.len(),
        SetupTab::Agents => snapshot.agents.len(),
    }
}

fn clamp_selected(app: &mut App) {
    let len = list_len(app);
    app.setup.selected = if len == 0 {
        0
    } else {
        app.setup.selected.min(len - 1)
    };
}

fn switch_tab(app: &mut App) {
    app.setup.tab = match app.setup.tab {
        SetupTab::Providers => SetupTab::Agents,
        SetupTab::Agents => SetupTab::Providers,
    };
    app.setup.selected = 0;
    app.setup.editor = None;
    app.setup.catalog_error = None;
}

fn close_setup(app: &mut App) {
    app.overlay = Overlay::None;
    app.setup.editor = None;
    app.overlay_scroll = 0;
}

fn set_editor_input(app: &mut App, input: Option<String>) {
    match &mut app.setup.editor {
        Some(SetupEditor::ProviderCli { input: slot, .. }) => *slot = input,
        Some(SetupEditor::Agent { input: slot, .. }) => *slot = input,
        None => {}
    }
}

fn set_editor_field(app: &mut App, field: usize) {
    match &mut app.setup.editor {
        Some(SetupEditor::ProviderCli { field: slot, .. }) => *slot = field,
        Some(SetupEditor::Agent { field: slot, .. }) => *slot = field,
        None => {}
    }
}

/// Saisie texte d'un champ libre : retourne le buffer mis à jour à écrire
/// dans l'éditeur, ou `None` si la touche ne concerne pas la saisie.
fn edited_text_buffer(buffer: &mut String, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Backspace => {
            buffer.pop();
            true
        }
        KeyCode::Char('u') if ctrl => {
            buffer.clear();
            true
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            buffer.push(ch);
            true
        }
        _ => false,
    }
}

// --- Dispatch des touches --------------------------------------------------

pub(super) async fn handle_setup_key(app: &mut App, key: KeyEvent, client: &Client) {
    match app.setup.editor.clone() {
        Some(SetupEditor::ProviderCli {
            provider,
            field,
            input,
        }) => handle_provider_cli_key(app, key, provider, field, input),
        Some(SetupEditor::Agent {
            agent,
            field,
            input,
        }) => handle_agent_editor_key(app, key, client, agent, field, input).await,
        None => handle_setup_list_key(app, key, client).await,
    }
}

async fn handle_setup_list_key(app: &mut App, key: KeyEvent, client: &Client) {
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let len = list_len(app);
    match key.code {
        KeyCode::Esc => close_setup(app),
        KeyCode::Tab | KeyCode::BackTab => switch_tab(app),
        KeyCode::Up => {
            app.setup.selected = app.setup.selected.saturating_sub(1);
        }
        KeyCode::Down => {
            if len > 0 && app.setup.selected + 1 < len {
                app.setup.selected += 1;
            }
        }
        KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right
            if app.setup.tab == SetupTab::Providers =>
        {
            if let Some(snapshot) = app.setup.snapshot.as_mut()
                && let Some(provider) = snapshot.providers.get_mut(app.setup.selected)
            {
                provider.enabled = !provider.enabled;
                app.setup.dirty = true;
            }
        }
        KeyCode::Enter => {
            match app.setup.tab {
                SetupTab::Providers => {
                    if app.setup.snapshot.as_ref().is_some_and(|snapshot| {
                        snapshot.providers.get(app.setup.selected).is_some()
                    }) {
                        app.setup.editor = Some(SetupEditor::ProviderCli {
                            provider: app.setup.selected,
                            field: 0,
                            input: None,
                        });
                    }
                }
                SetupTab::Agents => {
                    let provider_id = app
                        .setup
                        .snapshot
                        .as_ref()
                        .and_then(|snapshot| snapshot.agents.get(app.setup.selected))
                        .and_then(|agent| agent.provider_id.clone());
                    if app
                        .setup
                        .snapshot
                        .as_ref()
                        .is_some_and(|snapshot| snapshot.agents.get(app.setup.selected).is_some())
                    {
                        app.setup.editor = Some(SetupEditor::Agent {
                            agent: app.setup.selected,
                            field: 0,
                            input: None,
                        });
                        if let Some(provider_id) = provider_id {
                            request_setup_catalog(app, client, &provider_id);
                        }
                    }
                }
            }
        }
        KeyCode::Char('s') if !alt => save_setup(app, client).await,
        KeyCode::Char('r') if is_text_input(key.modifiers) => reload_setup(app, client).await,
        _ => {}
    }
}

/// Sous-éditeur CLI d'un provider (commande + args).
fn handle_provider_cli_key(
    app: &mut App,
    key: KeyEvent,
    provider_index: usize,
    field: usize,
    input: Option<String>,
) {
    if let Some(mut buffer) = input {
        match key.code {
            KeyCode::Esc => set_editor_input(app, None),
            KeyCode::Enter => {
                if let Some(snapshot) = app.setup.snapshot.as_mut()
                    && let Some(provider) = snapshot.providers.get_mut(provider_index)
                {
                    if field == 0 {
                        provider.command = normalized_command(Some(&buffer));
                    } else {
                        provider.args = parse_cli_args(&buffer);
                    }
                    app.setup.dirty = true;
                }
                set_editor_input(app, None);
            }
            _ => {
                if edited_text_buffer(&mut buffer, key) {
                    set_editor_input(app, Some(buffer));
                }
            }
        }
        return;
    }
    match key.code {
        KeyCode::Esc => app.setup.editor = None,
        KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab => {
            set_editor_field(app, if field == 0 { 1 } else { 0 });
        }
        KeyCode::Enter => {
            let current = app
                .setup
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.providers.get(provider_index).cloned());
            if let Some(provider) = current {
                let value = if field == 0 {
                    provider.command.clone().unwrap_or_default()
                } else {
                    provider.args.join(" ")
                };
                set_editor_input(app, Some(value));
            }
        }
        KeyCode::Char('d') if is_text_input(key.modifiers) => {
            if let Some(snapshot) = app.setup.snapshot.as_mut()
                && let Some(provider) = snapshot.providers.get_mut(provider_index)
            {
                if field == 0 {
                    provider.command = None;
                } else {
                    provider.args = Vec::new();
                }
                app.setup.dirty = true;
            }
        }
        _ => {}
    }
}

/// Sous-éditeur provider/modèle/variant d'un agent.
async fn handle_agent_editor_key(
    app: &mut App,
    key: KeyEvent,
    client: &Client,
    agent_index: usize,
    field: usize,
    input: Option<String>,
) {
    if let Some(mut buffer) = input {
        match key.code {
            KeyCode::Esc => set_editor_input(app, None),
            KeyCode::Enter => {
                let value = cleaned(Some(&buffer));
                if (field == 1 || field == 2)
                    && let Some(snapshot) = app.setup.snapshot.as_mut()
                    && let Some(agent) = snapshot.agents.get_mut(agent_index)
                {
                    if field == 1 {
                        agent.model_id = value;
                    } else {
                        agent.model_variant = value;
                    }
                    app.setup.dirty = true;
                }
                set_editor_input(app, None);
            }
            _ => {
                if edited_text_buffer(&mut buffer, key) {
                    set_editor_input(app, Some(buffer));
                }
            }
        }
        return;
    }
    match key.code {
        KeyCode::Esc => app.setup.editor = None,
        KeyCode::Up | KeyCode::BackTab => set_editor_field(app, (field + 3) % 4),
        KeyCode::Down | KeyCode::Tab => set_editor_field(app, (field + 1) % 4),
        KeyCode::Left | KeyCode::Right => {
            let delta: isize = if key.code == KeyCode::Right { 1 } else { -1 };
            cycle_agent_field(app, client, agent_index, field, delta);
        }
        KeyCode::Enter => match field {
            0 => set_editor_field(app, 1),
            1 | 2 => {
                let current = app
                    .setup
                    .snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.agents.get(agent_index).cloned());
                if let Some(agent) = current {
                    let value = (if field == 1 {
                        agent.model_id.clone()
                    } else {
                        agent.model_variant.clone()
                    })
                    .unwrap_or_default();
                    set_editor_input(app, Some(value));
                }
            }
            _ => app.setup.editor = None,
        },
        _ => {}
    }
}

/// Cycle `None` inclus dans les choix d'un champ d'agent, en ajoutant la
/// valeur manuelle courante si elle est absente de la liste.
fn cycle_choice(current: &Option<String>, options: Vec<String>, delta: isize) -> Option<String> {
    let mut choices: Vec<Option<String>> = vec![None];
    for option in options {
        let choice = Some(option);
        if !choices.contains(&choice) {
            choices.push(choice);
        }
    }
    if !choices.contains(current) {
        choices.insert(1, current.clone());
    }
    let index = choices
        .iter()
        .position(|choice| choice == current)
        .unwrap_or(0);
    let next = ((index as isize + delta).rem_euclid(choices.len() as isize)) as usize;
    choices[next].clone()
}

/// Modèles utilisables pour un provider : catalogue chargé via `/setup` en
/// priorité, sinon modèles statiques du snapshot.
fn catalog_models_for(
    snapshot: &ConfigSnapshot,
    setup: &SetupState,
    provider_id: Option<&str>,
) -> Vec<rucher_protocol::ModelInfo> {
    let Some(provider_id) = provider_id else {
        return Vec::new();
    };
    if let Some(models) = setup.models.get(provider_id) {
        return models.clone();
    }
    snapshot
        .providers
        .iter()
        .find(|provider| provider.id == provider_id)
        .map(|provider| provider.models.clone())
        .unwrap_or_default()
}

/// Applique un pas de cycle (`Left`/`Right`) au champ d'agent sélectionné.
fn cycle_agent_field(
    app: &mut App,
    client: &Client,
    agent_index: usize,
    field: usize,
    delta: isize,
) {
    let Some(snapshot) = app.setup.snapshot.clone() else {
        return;
    };
    let Some(agent) = snapshot.agents.get(agent_index).cloned() else {
        return;
    };
    // Modèles du provider courant (catalogue chargé ou snapshot).
    let models = catalog_models_for(&snapshot, &app.setup, agent.provider_id.as_deref());
    match field {
        0 => {
            let options: Vec<String> = snapshot
                .providers
                .iter()
                .map(|provider| provider.id.clone())
                .collect();
            let next = cycle_choice(&agent.provider_id, options, delta);
            if next != agent.provider_id {
                if let Some(current) = app
                    .setup
                    .snapshot
                    .as_mut()
                    .and_then(|snapshot| snapshot.agents.get_mut(agent_index))
                {
                    current.provider_id = next.clone();
                    current.model_id = None;
                    current.model_variant = None;
                }
                app.setup.dirty = true;
                if let Some(provider_id) = next {
                    request_setup_catalog(app, client, &provider_id);
                }
            }
        }
        1 => {
            let options: Vec<String> = models.iter().map(|model| model.id.clone()).collect();
            let next = cycle_choice(&agent.model_id, options, delta);
            if next != agent.model_id {
                if let Some(current) = app
                    .setup
                    .snapshot
                    .as_mut()
                    .and_then(|snapshot| snapshot.agents.get_mut(agent_index))
                {
                    current.model_id = next;
                    current.model_variant = None;
                }
                app.setup.dirty = true;
            }
        }
        2 => {
            let options: Vec<String> = agent
                .model_id
                .as_deref()
                .and_then(|model_id| models.iter().find(|model| model.id == model_id))
                .map(|model| {
                    model
                        .variants
                        .iter()
                        .map(|variant| variant.id.clone())
                        .collect()
                })
                .unwrap_or_default();
            let next = cycle_choice(&agent.model_variant, options, delta);
            if next != agent.model_variant {
                if let Some(current) = app
                    .setup
                    .snapshot
                    .as_mut()
                    .and_then(|snapshot| snapshot.agents.get_mut(agent_index))
                {
                    current.model_variant = next;
                }
                app.setup.dirty = true;
            }
        }
        _ => {}
    }
}

/// Lance le chargement du catalogue de modèles d'un provider pour le
/// sous-éditeur agent, si un projet existe et que le provider est disponible.
fn request_setup_catalog(app: &mut App, client: &Client, provider_id: &str) {
    let has_project = app
        .current_project_id
        .is_some_and(|id| app.projects.iter().any(|project| project.id == id))
        || !app.projects.is_empty();
    if !has_project {
        return;
    }
    if app
        .providers
        .iter()
        .find(|provider| provider.id == provider_id)
        .is_none_or(|provider| !provider.available)
    {
        return;
    }
    request_catalog(
        app,
        client,
        CatalogTarget::Setup {
            provider_id: provider_id.to_owned(),
        },
    );
}

// --- Enregistrement / rechargement -----------------------------------------

async fn reload_setup(app: &mut App, client: &Client) {
    match fetch_config_snapshot(client).await {
        Ok(snapshot) => {
            apply_notifications_snapshot(app, &snapshot);
            app.setup.snapshot = Some(snapshot);
            app.setup.editor = None;
            app.setup.dirty = false;
            app.setup.error = None;
            app.setup.message = None;
            clamp_selected(app);
        }
        Err(err) => app.setup.error = Some(err.to_string()),
    }
}

async fn save_setup(app: &mut App, client: &Client) {
    if app.setup.saving {
        return;
    }
    let Some(snapshot) = app.setup.snapshot.clone() else {
        return;
    };
    if let Some(parse_error) = snapshot.parse_error.clone() {
        app.setup.error = Some(format!("Configuration invalide : {parse_error}"));
        app.setup.message = None;
        return;
    }
    let was_first_run = app.setup.first_run;
    let params = build_config_update_params(&snapshot);
    app.setup.saving = true;
    app.setup.error = None;
    let result = match params_value(&params) {
        Ok(value) => fetch_json::<ConfigSnapshot>(client, Method::ConfigUpdate, Some(value)).await,
        Err(err) => Err(err),
    };
    match result {
        Ok(new_snapshot) => {
            apply_notifications_snapshot(app, &new_snapshot);
            app.setup.snapshot = Some(new_snapshot);
            app.setup.dirty = false;
            app.setup.error = None;
            app.setup.saving = false;
            app.setup.models.clear();
            app.setup.catalog_loading_provider = None;
            app.setup.catalog_error = None;
            if was_first_run {
                app.setup.first_run = false;
                app.setup.tab = SetupTab::Agents;
                app.setup.selected = 0;
                app.setup.editor = None;
                app.setup.message = Some(
                    "Configuration enregistrée. Configurez éventuellement les agents (onglet Agents), puis Échap pour fermer."
                        .to_owned(),
                );
            } else {
                app.setup.message = Some("Configuration enregistrée".to_owned());
            }
            reload(app, client).await;
            load_settings(app, client).await;
        }
        Err(err) => {
            app.setup.saving = false;
            app.setup.error = Some(err.to_string());
            app.setup.message = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rucher_protocol::{
        AgentConfigSnapshot, ConfigSnapshot, ModelInfo, ModelVariant, ProviderConfigSnapshot,
    };

    fn provider(
        id: &str,
        enabled: bool,
        detected: Option<&str>,
        command: Option<&str>,
        args: &[&str],
    ) -> ProviderConfigSnapshot {
        ProviderConfigSnapshot {
            id: id.to_owned(),
            label: id.to_owned(),
            description: String::new(),
            enabled,
            command: command.map(str::to_owned),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            default_args: Vec::new(),
            detected_program: detected.map(str::to_owned),
            detected_source: detected.map(|_| "path".to_owned()),
            available: detected.is_some(),
            models: vec![ModelInfo::new("m1", "Modèle 1").with_variants(vec![
                ModelVariant::new("low", "Low"),
                ModelVariant::new("high", "High"),
            ])],
        }
    }

    fn snapshot(providers: Vec<ProviderConfigSnapshot>) -> ConfigSnapshot {
        ConfigSnapshot {
            path: "config.toml".to_owned(),
            exists: false,
            parse_error: None,
            providers,
            agents: vec![AgentConfigSnapshot {
                id: "coder".to_owned(),
                name: "Coder".to_owned(),
                built_in: true,
                enabled: true,
                provider_id: Some(" fake ".to_owned()),
                model_id: Some("  ".to_owned()),
                model_variant: None,
                runtime_mode: None,
            }],
            notifications: rucher_protocol::NotificationsConfig::default(),
        }
    }

    #[test]
    fn parse_cli_args_handles_empty_spaces_and_quotes() {
        assert_eq!(parse_cli_args(""), Vec::<String>::new());
        assert_eq!(parse_cli_args("   "), Vec::<String>::new());
        assert_eq!(parse_cli_args("app-server"), vec!["app-server"]);
        assert_eq!(
            parse_cli_args("  --flag   valeur  deux "),
            vec!["--flag", "valeur", "deux"]
        );
        assert_eq!(
            parse_cli_args("--prompt \"un message avec espaces\" fin"),
            vec!["--prompt", "un message avec espaces", "fin"]
        );
        assert_eq!(parse_cli_args("\"\""), vec![String::new()]);
        assert_eq!(
            parse_cli_args(r"C:\chemin\codex.exe"),
            vec![r"C:\chemin\codex.exe"]
        );
        assert_eq!(
            parse_cli_args("--non-fermé \"reste"),
            vec!["--non-fermé", "reste"]
        );
    }

    #[test]
    fn build_params_normalizes_command_and_agent_fields() {
        let snap = snapshot(vec![
            provider("codex", true, Some("codex"), Some("  AUTO "), &[]),
            provider("fake", false, None, Some("  /usr/bin/fake "), &["--x"]),
            provider("vibe", true, None, Some("   "), &[]),
        ]);
        let params = build_config_update_params(&snap);
        assert_eq!(params.providers.len(), 3);
        assert_eq!(params.providers[0].command, None);
        assert!(params.providers[0].enabled);
        assert_eq!(
            params.providers[1].command.as_deref(),
            Some("/usr/bin/fake")
        );
        assert_eq!(params.providers[1].args, vec!["--x"]);
        assert_eq!(params.providers[2].command, None);
        assert_eq!(params.agents.len(), 1);
        assert_eq!(params.agents[0].provider_id.as_deref(), Some("fake"));
        assert_eq!(params.agents[0].model_id, None);
        assert_eq!(params.agents[0].model_variant, None);
    }

    #[test]
    fn first_run_preactivates_only_detected_providers() {
        let mut snap = snapshot(vec![
            provider("codex", false, Some("/usr/bin/codex"), None, &[]),
            provider("opencode", false, None, None, &[]),
            provider("vibe", true, Some("/usr/bin/vibe-acp"), None, &[]),
        ]);
        let activated = preactivate_detected_providers(&mut snap);
        assert_eq!(activated, 1);
        assert!(snap.providers[0].enabled);
        assert!(!snap.providers[1].enabled);
        assert!(snap.providers[2].enabled);
    }

    #[test]
    fn setup_slash_and_palette_commands_are_registered() {
        let entry = crate::commands::find_slash_command("setup").expect("commande /setup");
        assert_eq!(entry.description, "Configurer providers, CLI et agents");
        assert!(entry.aliases.contains(&"config"));
        assert_eq!(entry.action, crate::commands::SlashAction::Command("setup"));
        assert_eq!(
            crate::commands::find_slash_command("config").map(|command| command.name),
            Some("setup")
        );
        assert!(
            crate::commands::COMMANDS.contains(&("setup", "Configurer providers, CLI et agents"))
        );
    }

    #[test]
    fn setup_catalog_result_is_stored_without_toast() {
        let mut app = App::new();
        app.setup.catalog_request_id = 7;
        app.setup.catalog_loading_provider = Some("codex".to_owned());
        apply_catalog(
            &mut app,
            CatalogFetch {
                target: CatalogTarget::Setup {
                    provider_id: "codex".to_owned(),
                },
                request_id: 7,
                result: Ok(vec![ModelInfo::new("codex-1", "Codex 1")]),
            },
        );
        assert!(app.setup.catalog_loading_provider.is_none());
        assert!(app.setup.catalog_error.is_none());
        assert_eq!(
            app.setup.models.get("codex").map(|models| models.len()),
            Some(1)
        );
        assert!(app.toasts.is_empty());

        // Request id périmé : ignoré.
        apply_catalog(
            &mut app,
            CatalogFetch {
                target: CatalogTarget::Setup {
                    provider_id: "codex".to_owned(),
                },
                request_id: 6,
                result: Err(RucherError::msg("boom")),
            },
        );
        assert!(app.setup.catalog_error.is_none());

        // Échec du catalogue courant : message inline discret, aucun toast.
        apply_catalog(
            &mut app,
            CatalogFetch {
                target: CatalogTarget::Setup {
                    provider_id: "codex".to_owned(),
                },
                request_id: 7,
                result: Err(RucherError::msg("RPC error: boom")),
            },
        );
        assert!(
            app.setup
                .catalog_error
                .as_deref()
                .is_some_and(|message| message.contains("boom"))
        );
        assert!(app.toasts.is_empty());
    }
}
