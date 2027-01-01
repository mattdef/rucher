//! Handlers `config.get` / `config.update` du menu `/setup`.
//!
//! `config.get` relit `config.toml` et le registre courant sans jamais
//! échouer sur un fichier absent ou illisible (l'erreur de parse est
//! rapportée dans le snapshot). `config.update` applique les changements
//! à la table TOML existante (sections inconnues préservées), valide le
//! résultat, l'écrit atomiquement, puis recharge le registre à chaud.

use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use rucher_protocol::{AgentConfigSnapshot, ConfigSnapshot, ModelInfo, ProviderConfigSnapshot};
use rucher_providers::{
    AgentCatalog, AgentConfig, ProviderConfig, ProviderRegistry, ProvidersConfig, find_in_path,
    resolve_antigravity_command, resolve_claude_command, resolve_codex_command,
    resolve_copilot_command, resolve_deepseek_command, resolve_grok_command, resolve_kimi_command,
    resolve_muse_command, resolve_opencode_command, resolve_vibe_acp_command,
    resolve_zcode_command,
};

use super::*;

pub(super) fn handles(method: &Method) -> bool {
    matches!(method, Method::ConfigGet | Method::ConfigUpdate)
}

pub(super) async fn dispatch(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    match &request.method {
        Method::ConfigGet => {
            check_scopes(scopes, Scopes::READ)?;
            let _params: ConfigGetParams =
                optional_params::<ConfigGetParams>(request)?.unwrap_or_default();
            to_value(&snapshot(state)?)
        }
        Method::ConfigUpdate => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ConfigUpdateParams = parse_params(request)?;
            to_value(&apply_update(state, &params)?)
        }
        _ => Err(protocol_error(
            ErrorCode::InvalidRequest,
            "méthode non routée",
        )),
    }
}

/// Chemin de configuration explicite de l'état, sinon résolution standard
/// (`RUCHER_CONFIG`, puis `~/.config/rucher/config.toml`).
fn config_path_for(state: &AppState) -> Result<PathBuf, RpcError> {
    if let Some(path) = &state.config_path {
        return Ok(path.clone());
    }
    rucher_store::resolve_config_path().map_err(|err| {
        protocol_error(
            ErrorCode::InternalError,
            format!("chemin de configuration introuvable: {err}"),
        )
    })
}

/// Valeur nettoyée : `trim`, vide → `None`.
fn cleaned_non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// Commande explicite normalisée : `None` si absente, vide ou `"auto"`
/// (insensible à la casse).
fn normalized_command(value: Option<&str>) -> Option<String> {
    cleaned_non_empty(value).filter(|text| !text.eq_ignore_ascii_case("auto"))
}

fn invalid_params(message: impl Into<String>) -> RpcError {
    protocol_error(ErrorCode::InvalidParams, message)
}

fn internal_error(message: impl Into<String>) -> RpcError {
    protocol_error(ErrorCode::InternalError, message)
}

/// Configuration lue depuis le fichier : le TOML illisible ou mal typé est
/// rapporté en `parse_error` avec des sections par défaut, jamais en erreur.
struct LoadedConfig {
    exists: bool,
    parse_error: Option<String>,
    providers: ProvidersConfig,
    agents: rucher_providers::AgentsConfig,
}

fn load_config(path: &Path) -> LoadedConfig {
    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return LoadedConfig {
                exists: false,
                parse_error: None,
                providers: ProvidersConfig::default(),
                agents: Default::default(),
            };
        }
        Err(err) => {
            return LoadedConfig {
                exists: path.exists(),
                parse_error: Some(format!("lecture de config impossible: {err}")),
                providers: ProvidersConfig::default(),
                agents: Default::default(),
            };
        }
    };
    if let Err(err) = toml::from_str::<toml::Table>(&source) {
        return LoadedConfig {
            exists: true,
            parse_error: Some(err.to_string()),
            providers: ProvidersConfig::default(),
            agents: Default::default(),
        };
    }
    let mut parse_error = None;
    let providers = match ProvidersConfig::from_toml_str(&source) {
        Ok(providers) => providers,
        Err(err) => {
            parse_error = Some(err.to_string());
            ProvidersConfig::default()
        }
    };
    let agents = match rucher_providers::AgentsConfig::from_toml_str(&source) {
        Ok(agents) => agents,
        Err(err) => {
            if parse_error.is_none() {
                parse_error = Some(err.to_string());
            }
            Default::default()
        }
    };
    LoadedConfig {
        exists: true,
        parse_error,
        providers,
        agents,
    }
}

/// Métadonnées codées côté serveur des providers connus, dans l'ordre.
struct KnownProvider {
    id: &'static str,
    label: &'static str,
    description: &'static str,
    default_args: &'static [&'static str],
}

const KNOWN_PROVIDERS: &[KnownProvider] = &[
    KnownProvider {
        id: "codex",
        label: "Codex CLI",
        description: "Codex app-server",
        default_args: &["app-server"],
    },
    KnownProvider {
        id: "opencode",
        label: "OpenCode",
        description: "OpenCode ACP (opencode acp)",
        default_args: &["acp"],
    },
    KnownProvider {
        id: "vibe",
        label: "Mistral Vibe",
        description: "Mistral Vibe ACP (vibe-acp)",
        default_args: &[],
    },
    KnownProvider {
        id: "antigravity",
        label: "Google Antigravity",
        description: "Google Antigravity CLI (agy acp)",
        default_args: &["acp"],
    },
    KnownProvider {
        id: "claude",
        label: "Claude CLI",
        description: "Claude Agent ACP (claude-agent-acp)",
        default_args: &[],
    },
    KnownProvider {
        id: "deepseek",
        label: "DeepSeek Harness",
        description: "DeepSeek Harness ACP (dsh --profile acp)",
        default_args: &["--profile", "acp"],
    },
    KnownProvider {
        id: "grok",
        label: "Grok Build",
        description: "Grok Build ACP (grok agent stdio)",
        default_args: &["agent", "stdio"],
    },
    KnownProvider {
        id: "kimi",
        label: "Kimi Code",
        description: "Kimi Code CLI ACP (kimi acp)",
        default_args: &["acp"],
    },
    KnownProvider {
        id: "muse",
        label: "Muse Code",
        description: "Muse Code ACP (muse acp)",
        default_args: &["acp"],
    },
    KnownProvider {
        id: "copilot",
        label: "GitHub Copilot",
        description: "GitHub Copilot CLI ACP (copilot --acp --stdio)",
        default_args: &["--acp", "--stdio"],
    },
    KnownProvider {
        id: "zcode",
        label: "Z.ai ZCode",
        description: "Z.ai ZCode ACP (zcode-acp-server)",
        default_args: &[],
    },
];

/// Détection du binaire d'un provider connu, même désactivé.
fn detected_for_known(id: &str, configured: Option<&str>) -> (Option<String>, Option<String>) {
    let resolved = match id {
        "codex" => resolve_codex_command(configured),
        "opencode" => resolve_opencode_command(configured),
        "vibe" => resolve_vibe_acp_command(configured),
        "antigravity" => resolve_antigravity_command(configured),
        "claude" => resolve_claude_command(configured),
        "deepseek" => resolve_deepseek_command(configured),
        "grok" => resolve_grok_command(configured),
        "kimi" => resolve_kimi_command(configured),
        "muse" => resolve_muse_command(configured),
        "copilot" => resolve_copilot_command(configured),
        "zcode" => resolve_zcode_command(configured),
        _ => return (None, None),
    };
    match resolved {
        Ok(resolved) => (Some(resolved.program), Some(resolved.source.to_owned())),
        Err(_) => (None, None),
    }
}

/// Détection générique d'un provider hors liste connue : commande explicite
/// désignant un fichier existant ou trouvée dans le `PATH`.
fn detected_generic(command: &str) -> (Option<String>, Option<String>) {
    if Path::new(command).is_file() || find_in_path(command).is_some() {
        (Some(command.to_owned()), Some("config".to_owned()))
    } else {
        (None, None)
    }
}

/// Disponibilité et modèles statiques depuis le registre courant.
fn availability(state: &AppState, id: &str) -> (bool, Vec<ModelInfo>) {
    match state.registry.get(id) {
        Some(provider) => {
            let info = provider.info();
            (info.available, info.capabilities.models)
        }
        None => (false, Vec::new()),
    }
}

fn provider_snapshot(
    state: &AppState,
    id: &str,
    label: &str,
    description: &str,
    default_args: &[&str],
    file_config: Option<&ProviderConfig>,
    detected: (Option<String>, Option<String>),
) -> ProviderConfigSnapshot {
    let (available, models) = availability(state, id);
    ProviderConfigSnapshot {
        id: id.to_owned(),
        label: label.to_owned(),
        description: description.to_owned(),
        enabled: match file_config {
            Some(config) => config.enabled.unwrap_or(true),
            None => false,
        },
        command: file_config.and_then(|config| normalized_command(config.command.as_deref())),
        args: file_config
            .map(|config| config.args.clone())
            .unwrap_or_default(),
        default_args: default_args.iter().map(|arg| (*arg).to_owned()).collect(),
        detected_program: detected.0,
        detected_source: detected.1,
        available,
        models,
    }
}

fn agent_snapshot(
    id: &str,
    built_in: bool,
    file_config: Option<&AgentConfig>,
    effective: Option<&rucher_providers::AgentDef>,
) -> AgentConfigSnapshot {
    AgentConfigSnapshot {
        id: id.to_owned(),
        name: effective
            .map(|agent| agent.name.clone())
            .filter(|name| !name.trim().is_empty())
            .or_else(|| cleaned_non_empty(file_config.and_then(|config| config.name.as_deref())))
            .unwrap_or_else(|| id.to_owned()),
        built_in,
        enabled: file_config.and_then(|config| config.enabled) != Some(false),
        provider_id: cleaned_non_empty(file_config.and_then(|config| config.provider.as_deref()))
            .or_else(|| effective.and_then(|agent| agent.provider_id.clone())),
        model_id: cleaned_non_empty(file_config.and_then(|config| config.model.as_deref()))
            .or_else(|| effective.and_then(|agent| agent.model_id.clone())),
        model_variant: cleaned_non_empty(file_config.and_then(|config| config.variant.as_deref()))
            .or_else(|| effective.and_then(|agent| agent.model_variant.clone())),
        runtime_mode: file_config
            .and_then(|config| config.runtime_mode)
            .or_else(|| effective.and_then(|agent| agent.runtime_mode)),
    }
}

/// Instantané complet : fichier relu sur disque + registre courant.
fn snapshot(state: &AppState) -> Result<ConfigSnapshot, RpcError> {
    let path = config_path_for(state)?;
    let loaded = load_config(&path);

    let mut providers: Vec<ProviderConfigSnapshot> = Vec::new();
    for known in KNOWN_PROVIDERS {
        let file_config = loaded.providers.providers.get(known.id);
        let command = file_config.and_then(|config| normalized_command(config.command.as_deref()));
        let detected = detected_for_known(known.id, command.as_deref());
        providers.push(provider_snapshot(
            state,
            known.id,
            known.label,
            known.description,
            known.default_args,
            file_config,
            detected,
        ));
    }
    // Autres identifiants présents dans `[providers]` du fichier, triés
    // (`BTreeMap`) : métadonnées minimales et détection générique.
    for (id, file_config) in &loaded.providers.providers {
        if KNOWN_PROVIDERS.iter().any(|known| known.id == id) {
            continue;
        }
        let command = normalized_command(file_config.command.as_deref());
        let detected = command
            .as_deref()
            .map(detected_generic)
            .unwrap_or((None, None));
        providers.push(provider_snapshot(
            state,
            id,
            id,
            "",
            &[],
            Some(file_config),
            detected,
        ));
    }

    let builtin_catalog = AgentCatalog::builtin();
    let current_catalog = state.registry.agents();
    let mut seen: HashSet<String> = HashSet::new();
    let mut agents: Vec<AgentConfigSnapshot> = Vec::new();
    for builtin in builtin_catalog.iter() {
        let id = &builtin.id;
        // Valeur effective : catalogue courant, sinon défaut intégré (cas
        // d'un agent intégré désactivé, absent du catalogue courant).
        let effective = current_catalog.get(id).or(Some(builtin));
        agents.push(agent_snapshot(
            id,
            true,
            loaded.agents.agents.get(id),
            effective,
        ));
        seen.insert(id.clone());
    }
    for effective in current_catalog.iter() {
        if seen.contains(&effective.id) {
            continue;
        }
        let id = effective.id.clone();
        agents.push(agent_snapshot(
            &id,
            builtin_catalog.get(&id).is_some(),
            loaded.agents.agents.get(&id),
            Some(effective),
        ));
        seen.insert(id);
    }
    // Entrées du fichier absentes du catalogue (ex. agent désactivé).
    for id in loaded.agents.agents.keys() {
        if seen.contains(id) {
            continue;
        }
        agents.push(agent_snapshot(
            id,
            builtin_catalog.get(id).is_some(),
            loaded.agents.agents.get(id),
            current_catalog.get(id).or_else(|| builtin_catalog.get(id)),
        ));
        seen.insert(id.clone());
    }

    Ok(ConfigSnapshot {
        path: path.to_string_lossy().into_owned(),
        exists: loaded.exists,
        parse_error: loaded.parse_error,
        providers,
        agents,
    })
}

/// Table fille garantie présente (remplacée si le fichier la déclarait
/// sous une autre forme).
fn child_table_mut<'a>(
    parent: &'a mut toml::Table,
    key: &str,
) -> Result<&'a mut toml::Table, RpcError> {
    if !matches!(parent.get(key), Some(toml::Value::Table(_))) {
        parent.insert(key.to_owned(), toml::Value::Table(toml::Table::new()));
    }
    parent
        .get_mut(key)
        .and_then(toml::Value::as_table_mut)
        .ok_or_else(|| internal_error(format!("section « {key} » de config.toml invalide")))
}

fn child_table_exists(parent: &toml::Table, key: &str, child: &str) -> bool {
    parent
        .get(key)
        .and_then(toml::Value::as_table)
        .and_then(|table| table.get(child))
        .is_some_and(|value| matches!(value, toml::Value::Table(_)))
}

fn set_or_remove(table: &mut toml::Table, key: &str, value: Option<toml::Value>) {
    match value {
        Some(value) => {
            table.insert(key.to_owned(), value);
        }
        None => {
            table.remove(key);
        }
    }
}

/// Applique les mises à jour providers à la table TOML racine.
fn apply_providers(table: &mut toml::Table, params: &ConfigUpdateParams) -> Result<(), RpcError> {
    for update in &params.providers {
        let id = update.id.trim();
        if id.is_empty() {
            return Err(invalid_params("providerId vide dans config.update"));
        }
        let command = normalized_command(update.command.as_deref());
        let has_existing = child_table_exists(table, "providers", id);
        // Rien à créer pour un provider désactivé sans section existante
        // et sans commande ni arguments explicites.
        if !update.enabled && !has_existing && command.is_none() && update.args.is_empty() {
            continue;
        }
        let providers = child_table_mut(table, "providers")?;
        let provider = child_table_mut(providers, id)?;
        provider.insert("enabled".to_owned(), toml::Value::Boolean(update.enabled));
        set_or_remove(provider, "command", command.map(toml::Value::String));
        set_or_remove(
            provider,
            "args",
            if update.args.is_empty() {
                None
            } else {
                Some(toml::Value::Array(
                    update
                        .args
                        .iter()
                        .map(|arg| toml::Value::String(arg.clone()))
                        .collect(),
                ))
            },
        );
    }
    Ok(())
}

/// Applique les mises à jour agents à la table TOML racine.
fn apply_agents(table: &mut toml::Table, params: &ConfigUpdateParams) -> Result<(), RpcError> {
    for update in &params.agents {
        let id = update.id.trim();
        if id.is_empty() {
            return Err(invalid_params("agentId vide dans config.update"));
        }
        let provider = cleaned_non_empty(update.provider_id.as_deref());
        let model = cleaned_non_empty(update.model_id.as_deref());
        let variant = cleaned_non_empty(update.model_variant.as_deref());
        let has_existing = child_table_exists(table, "agents", id);
        if !has_existing && provider.is_none() && model.is_none() && variant.is_none() {
            continue;
        }
        let agents = child_table_mut(table, "agents")?;
        let agent = child_table_mut(agents, id)?;
        set_or_remove(agent, "provider", provider.map(toml::Value::String));
        set_or_remove(agent, "model", model.map(toml::Value::String));
        set_or_remove(agent, "variant", variant.map(toml::Value::String));
        if agent.is_empty() {
            agents.remove(id);
        }
    }
    Ok(())
}

/// Valide le document sérialisé et construit le nouveau registre :
/// sections typées, catalogue d'agents, registre de providers, puis
/// contrôle que chaque agent du fichier référence un provider enregistré.
fn build_registry(serialized: &str, base_dir: &Path) -> Result<ProviderRegistry, RpcError> {
    let providers_config = ProvidersConfig::from_toml_str(serialized)
        .map_err(|err| invalid_params(format!("configuration invalide: {err}")))?;
    let agents_config = rucher_providers::AgentsConfig::from_toml_str(serialized)
        .map_err(|err| invalid_params(format!("configuration invalide: {err}")))?;
    let catalog = AgentCatalog::from_configs(&agents_config.agents, base_dir)
        .map_err(|err| invalid_params(format!("configuration invalide: {err}")))?;
    let mut registry = ProviderRegistry::from_config(&providers_config)
        .map_err(|err| invalid_params(format!("configuration invalide: {err}")))?;
    // Contrôle exhaustif sur le registre final.
    for (agent_id, config) in &agents_config.agents {
        if let Some(provider_id) = cleaned_non_empty(config.provider.as_deref())
            && registry.get(&provider_id).is_none()
        {
            return Err(invalid_params(format!(
                "agent {agent_id} : provider inconnu ou désactivé « {provider_id} »"
            )));
        }
    }
    registry.set_agents(catalog);
    Ok(registry)
}

/// Écriture atomique : temporaire dans le même répertoire, puis `rename`.
fn write_atomically(path: &Path, content: &str) -> Result<(), RpcError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|err| {
            internal_error(format!(
                "création du répertoire de configuration {} impossible: {err}",
                parent.display()
            ))
        })?;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp_name = format!(".config.toml.tmp-{}-{nanos}", std::process::id());
    let temp_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(&temp_name),
        _ => PathBuf::from(&temp_name),
    };
    if let Err(err) = std::fs::write(&temp_path, content) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(internal_error(format!(
            "écriture de {} impossible: {err}",
            path.display()
        )));
    }
    if let Err(err) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(internal_error(format!(
            "remplacement de {} impossible: {err}",
            path.display()
        )));
    }
    Ok(())
}

/// `config.update` complet : lire, appliquer, valider, écrire, recharger.
fn apply_update(state: &AppState, params: &ConfigUpdateParams) -> Result<ConfigSnapshot, RpcError> {
    let path = config_path_for(state)?;
    let mut table: toml::Table = match std::fs::read_to_string(&path) {
        Ok(source) => toml::from_str(&source).map_err(|err| {
            invalid_params(format!("config.toml invalide ({}): {err}", path.display()))
        })?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => toml::Table::new(),
        Err(err) => {
            return Err(internal_error(format!(
                "lecture de {} impossible: {err}",
                path.display()
            )));
        }
    };

    apply_providers(&mut table, params)?;
    apply_agents(&mut table, params)?;
    // Retire une éventuelle section `[agents]` devenue vide.
    if let Some(agents) = table.get("agents").and_then(toml::Value::as_table)
        && agents.is_empty()
    {
        table.remove("agents");
    }

    let mut serialized = toml::to_string_pretty(&table)
        .map_err(|err| internal_error(format!("sérialisation de config.toml impossible: {err}")))?;
    if !serialized.ends_with('\n') {
        serialized.push('\n');
    }

    // Validation complète avant toute écriture : en cas d'échec, le
    // fichier reste inchangé et le registre courant n'est pas remplacé.
    let base_dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let new_registry = build_registry(&serialized, base_dir)?;

    write_atomically(&path, &serialized)?;
    state.registry.replace(std::sync::Arc::new(new_registry));
    snapshot(state)
}
