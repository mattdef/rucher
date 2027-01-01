//! Provider ACP (capacités, catalogue de modèles, démarrage de session).

use std::path::Path;
use std::sync::{Arc, Mutex};

use rucher_protocol::{ModelInfo, ProviderCapabilities, ProviderInfo, RuntimeMode};
use tokio::sync::mpsc;

use crate::catalog_cache::CatalogCache;
use crate::error::ProviderError;
use crate::jsonrpc_stdio::spawn_jsonrpc;
use crate::registry::ProviderConfig;
use crate::supervise::{SupervisedChild, command_exists};
use crate::traits::{Provider, ProviderEvent, ProviderFuture, ProviderSession, StartSessionParams};

use super::catalog::probe_catalog;
use super::session::AcpSession;
use super::support::env_gemini_api_key_present;
use super::{
    AGY_DISABLE_AUTO_UPDATE_ENV, ANTIGRAVITY_BYPASS_PERMISSION_MODES,
    ANTIGRAVITY_CATALOG_PROBE_TIMEOUT, ANTIGRAVITY_PERMISSION_MODES, AcpFlavor,
    CATALOG_PROBE_TIMEOUT, CATALOG_TTL, CLAUDE_BYPASS_PERMISSION_MODES, CLAUDE_PERMISSION_MODES,
    COPILOT_PERMISSION_MODES, DEEPSEEK_PERMISSION_MODES, DEFAULT_ACP_PERMISSION_MODES,
    GROK_BYPASS_PERMISSION_MODES, GROK_PERMISSION_MODES, KIMI_PERMISSION_MODES,
    MUSE_PERMISSION_MODES, ZCODE_PERMISSION_MODES,
};

#[derive(Debug, Clone, Copy)]
enum BypassKind {
    /// Aucun opt-in `FullAccess` par argument de démarrage.
    None,
    /// `--dangerously-skip-permissions` explicite (Antigravity, Claude).
    DangerouslySkipPermissions,
    /// Opt-ins Grok (`--always-approve`, `--yolo`, `--permission-mode …`).
    GrokFullAccess,
}

/// Profil statique d'un flavor ACP : identité, capacités et particularités
/// de construction (arguments par défaut, opt-in `FullAccess`, repli).
#[derive(Debug, Clone, Copy)]
pub(super) struct AcpProfile {
    flavor: AcpFlavor,
    id: &'static str,
    name: &'static str,
    model_prefix: &'static str,
    resume: bool,
    dynamic_models: bool,
    permission_modes: &'static [RuntimeMode],
    bypass_permission_modes: Option<&'static [RuntimeMode]>,
    bypass: BypassKind,
    subagents: bool,
    default_args: &'static [&'static str],
    /// Programme de repli quand la résolution échoue (registre/descripteur).
    fallback_program: &'static str,
    /// Variable d'environnement forçant la méthode `authenticate`, le cas échéant.
    auth_env_var: Option<&'static str>,
    /// Renseigner `info.detail` avec la provenance résolue (`with_source`).
    apply_source: bool,
    /// DeepSeek uniquement : auto-patch compte Desktop en mode auto.
    deepseek_auto_patch: bool,
}

/// Table unique des profils ACP, consommée par tous les constructeurs.
const ACP_PROFILES: &[AcpProfile] = &[
    AcpProfile {
        flavor: AcpFlavor::Generic,
        id: "acp",
        name: "ACP agent",
        model_prefix: "acp",
        resume: true,
        dynamic_models: false,
        permission_modes: DEFAULT_ACP_PERMISSION_MODES,
        bypass_permission_modes: None,
        bypass: BypassKind::None,
        subagents: true,
        default_args: &[],
        fallback_program: "",
        auth_env_var: None,
        apply_source: false,
        deepseek_auto_patch: false,
    },
    AcpProfile {
        flavor: AcpFlavor::Vibe,
        id: "vibe",
        name: "Mistral Vibe",
        model_prefix: "vibe",
        resume: true,
        dynamic_models: true,
        permission_modes: DEFAULT_ACP_PERMISSION_MODES,
        bypass_permission_modes: None,
        bypass: BypassKind::None,
        subagents: true,
        default_args: &[],
        fallback_program: "vibe-acp",
        auth_env_var: None,
        apply_source: false,
        deepseek_auto_patch: false,
    },
    AcpProfile {
        flavor: AcpFlavor::OpenCode,
        id: "opencode",
        name: "OpenCode",
        model_prefix: "opencode",
        resume: true,
        dynamic_models: true,
        permission_modes: DEFAULT_ACP_PERMISSION_MODES,
        bypass_permission_modes: None,
        bypass: BypassKind::None,
        subagents: true,
        default_args: &["acp"],
        fallback_program: "opencode",
        auth_env_var: None,
        apply_source: false,
        deepseek_auto_patch: false,
    },
    AcpProfile {
        flavor: AcpFlavor::Antigravity,
        id: "antigravity",
        name: "Google Antigravity",
        model_prefix: "antigravity",
        resume: true,
        dynamic_models: true,
        permission_modes: ANTIGRAVITY_PERMISSION_MODES,
        bypass_permission_modes: Some(ANTIGRAVITY_BYPASS_PERMISSION_MODES),
        bypass: BypassKind::DangerouslySkipPermissions,
        subagents: false,
        default_args: &["acp"],
        fallback_program: "agy",
        auth_env_var: Some("RUCHER_ANTIGRAVITY_AUTH_METHOD"),
        apply_source: true,
        deepseek_auto_patch: false,
    },
    AcpProfile {
        flavor: AcpFlavor::Claude,
        id: "claude",
        name: "Claude CLI",
        model_prefix: "claude",
        resume: true,
        dynamic_models: true,
        permission_modes: CLAUDE_PERMISSION_MODES,
        bypass_permission_modes: Some(CLAUDE_BYPASS_PERMISSION_MODES),
        bypass: BypassKind::DangerouslySkipPermissions,
        subagents: true,
        default_args: &[],
        fallback_program: "claude-agent-acp",
        auth_env_var: None,
        apply_source: true,
        deepseek_auto_patch: false,
    },
    AcpProfile {
        flavor: AcpFlavor::DeepSeek,
        id: "deepseek",
        name: "DeepSeek Harness",
        model_prefix: "deepseek",
        resume: true,
        dynamic_models: true,
        permission_modes: DEEPSEEK_PERMISSION_MODES,
        bypass_permission_modes: None,
        bypass: BypassKind::None,
        subagents: false,
        default_args: &["--profile", "acp"],
        fallback_program: "dsh",
        auth_env_var: None,
        apply_source: true,
        deepseek_auto_patch: true,
    },
    AcpProfile {
        flavor: AcpFlavor::Grok,
        id: "grok",
        name: "Grok Build",
        model_prefix: "grok",
        resume: true,
        dynamic_models: true,
        permission_modes: GROK_PERMISSION_MODES,
        bypass_permission_modes: Some(GROK_BYPASS_PERMISSION_MODES),
        bypass: BypassKind::GrokFullAccess,
        subagents: false,
        default_args: &["agent", "stdio"],
        fallback_program: "grok",
        auth_env_var: Some("RUCHER_GROK_AUTH_METHOD"),
        apply_source: true,
        deepseek_auto_patch: false,
    },
    AcpProfile {
        flavor: AcpFlavor::Kimi,
        id: "kimi",
        name: "Kimi Code",
        model_prefix: "kimi",
        resume: true,
        dynamic_models: true,
        permission_modes: KIMI_PERMISSION_MODES,
        bypass_permission_modes: None,
        bypass: BypassKind::None,
        subagents: false,
        default_args: &["acp"],
        fallback_program: "kimi",
        auth_env_var: None,
        apply_source: true,
        deepseek_auto_patch: false,
    },
    AcpProfile {
        flavor: AcpFlavor::Muse,
        id: "muse",
        name: "Muse Code",
        model_prefix: "muse",
        resume: true,
        dynamic_models: true,
        permission_modes: MUSE_PERMISSION_MODES,
        bypass_permission_modes: None,
        bypass: BypassKind::None,
        subagents: false,
        default_args: &["acp"],
        fallback_program: "muse",
        auth_env_var: None,
        apply_source: true,
        deepseek_auto_patch: false,
    },
    AcpProfile {
        flavor: AcpFlavor::Copilot,
        id: "copilot",
        name: "GitHub Copilot",
        model_prefix: "copilot",
        resume: true,
        dynamic_models: true,
        permission_modes: COPILOT_PERMISSION_MODES,
        bypass_permission_modes: None,
        bypass: BypassKind::None,
        subagents: false,
        default_args: &["--acp", "--stdio"],
        fallback_program: "copilot",
        auth_env_var: None,
        apply_source: true,
        deepseek_auto_patch: false,
    },
    AcpProfile {
        flavor: AcpFlavor::Zcode,
        id: "zcode",
        name: "Z.ai ZCode",
        model_prefix: "zcode",
        resume: true,
        dynamic_models: true,
        permission_modes: ZCODE_PERMISSION_MODES,
        bypass_permission_modes: None,
        bypass: BypassKind::None,
        subagents: false,
        default_args: &[],
        fallback_program: "zcode-acp-server",
        auth_env_var: Some("RUCHER_ZCODE_AUTH_METHOD"),
        apply_source: true,
        deepseek_auto_patch: false,
    },
];

fn acp_profile(flavor: AcpFlavor) -> &'static AcpProfile {
    ACP_PROFILES
        .iter()
        .find(|profile| profile.flavor == flavor)
        .expect("profil ACP pour le flavor")
}

fn acp_profile_by_id(id: &str) -> Option<&'static AcpProfile> {
    ACP_PROFILES.iter().find(|profile| profile.id == id)
}

/// Opt-in explicite `FullAccess` dans les arguments finaux, selon le profil.
fn bypass_enabled(profile: &AcpProfile, args: &[String]) -> bool {
    match profile.bypass {
        BypassKind::None => false,
        BypassKind::DangerouslySkipPermissions => args
            .iter()
            .any(|arg| arg == "--dangerously-skip-permissions"),
        BypassKind::GrokFullAccess => grok_args_enable_full_access(args),
    }
}

/// Provider ACP générique lancé via une commande configurée.
pub struct AcpProvider {
    command: String,
    pub(super) args: Vec<String>,
    info: ProviderInfo,
    default_model_id: String,
    dynamic_models: bool,
    flavor: AcpFlavor,
    pub(super) extra_env: Vec<(String, String)>,
    auth_method: Option<String>,
    catalog: Arc<tokio::sync::Mutex<CatalogCache>>,
    image_capability: Arc<Mutex<Option<bool>>>,
}

impl AcpProvider {
    /// Provider ACP générique (reprise activée, catalogue statique).
    pub fn new(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(acp_profile(AcpFlavor::Generic), command.into(), args)
    }

    /// Provider Mistral Vibe (`vibe-acp`), avec reprise `session/load`
    /// (Vibe >= 3) et catalogue dynamique. Aucun argument par défaut.
    pub fn vibe(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(acp_profile(AcpFlavor::Vibe), command.into(), args)
    }

    /// Provider OpenCode (`opencode acp`), avec reprise `session/load` et
    /// catalogue dynamique. `args` vide → `["acp"]`.
    pub fn opencode(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(acp_profile(AcpFlavor::OpenCode), command.into(), args)
    }

    /// Provider Google Antigravity (`agy acp`).
    ///
    /// `args` vide → `["acp"]` ; un `args` explicite remplace le défaut.
    /// `FullAccess` n'est proposé que si `--dangerously-skip-permissions`
    /// figure explicitement dans `args`. `AGY_CLI_DISABLE_AUTO_UPDATE=true`
    /// est posé sur les processus `agy` (sauf si la variable est déjà
    /// définie dans l'environnement du serveur).
    pub fn antigravity(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(acp_profile(AcpFlavor::Antigravity), command.into(), args)
    }

    /// Provider Claude CLI (`claude-agent-acp`, adaptateur ACP officiel
    /// `@agentclientprotocol/claude-agent-acp`). Aucun argument par défaut ;
    /// `FullAccess` seulement si `--dangerously-skip-permissions` est explicite.
    pub fn claude(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(acp_profile(AcpFlavor::Claude), command.into(), args)
    }

    /// Provider DeepSeek Harness (`dsh --profile acp`).
    ///
    /// `args` vide → `["--profile", "acp"]` ; un `args` explicite remplace le
    /// défaut et est utilisé tel quel. Seul `Auto` est exposé (pas de mode
    /// ACP) et la reprise passe par `session/resume`, pas `session/load`.
    pub fn deepseek(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(acp_profile(AcpFlavor::DeepSeek), command.into(), args)
    }

    /// Provider Grok Build (`grok agent stdio`, xAI).
    ///
    /// `args` vide → `["agent", "stdio"]`. `FullAccess` seulement si les args
    /// contiennent `--always-approve`, `--yolo` ou `--permission-mode`
    /// `bypassPermissions`.
    pub fn grok(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(acp_profile(AcpFlavor::Grok), command.into(), args)
    }

    /// Provider Kimi Code (`kimi acp`, Moonshot). `args` vide → `["acp"]`.
    /// L'authentification est terminale (`kimi login`) : jamais d'`authenticate`.
    pub fn kimi(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(acp_profile(AcpFlavor::Kimi), command.into(), args)
    }

    /// Provider Muse Code (`muse acp`, Meta Platforms). `args` vide →
    /// `["acp"]`. Seuls `Auto` et `FullAccess` sont exposés.
    pub fn muse(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(acp_profile(AcpFlavor::Muse), command.into(), args)
    }

    /// Provider GitHub Copilot CLI (`copilot --acp --stdio`). `args` vide →
    /// `["--acp", "--stdio"]`. Aucun `authenticate` automatique.
    pub fn copilot(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(acp_profile(AcpFlavor::Copilot), command.into(), args)
    }

    /// Provider Z.ai ZCode via le pont ACP communautaire `zcode-acp-server`.
    /// `args` par défaut **vides** ; un `args` explicite est utilisé tel quel.
    pub fn zcode(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(acp_profile(AcpFlavor::Zcode), command.into(), args)
    }

    /// Force la méthode `authenticate` ACP appelée après `initialize` (méthode
    /// `agent` non terminale annoncée par l'agent). `None` ou vide = laisser
    /// l'agent utiliser ses credentials en cache.
    #[must_use]
    pub fn with_auth_method(mut self, method: Option<String>) -> Self {
        self.auth_method = method
            .map(|method| method.trim().to_owned())
            .filter(|method| !method.is_empty());
        self
    }

    /// Renseigne le détail (`source: …`) quand le binaire est disponible.
    #[must_use]
    pub(crate) fn with_source(mut self, source: &str) -> Self {
        if self.info.available {
            self.info.detail = Some(format!("source: {source}"));
        }
        self
    }

    /// Constructeur générique unique : applique les arguments par défaut du
    /// profil, choisit les modes de permission selon l'opt-in éventuel et
    /// pose l'environnement additionnel propre au flavor (Antigravity).
    fn with_profile(profile: &'static AcpProfile, command: String, args: Vec<String>) -> Self {
        let mut args = args;
        if args.is_empty() {
            args = profile
                .default_args
                .iter()
                .map(|arg| (*arg).to_owned())
                .collect();
        }
        let permission_modes = if bypass_enabled(profile, &args) {
            profile
                .bypass_permission_modes
                .unwrap_or(profile.permission_modes)
        } else {
            profile.permission_modes
        };
        let available = command_exists(&command);
        let detail = (!available).then(|| format!("binaire introuvable: {command}"));
        let default_model_id = format!("{}-default", profile.model_prefix);
        let info = ProviderInfo {
            id: profile.id.to_owned(),
            name: profile.name.to_owned(),
            available,
            detail,
            capabilities: ProviderCapabilities {
                models: vec![ModelInfo::new(
                    default_model_id.clone(),
                    format!("{} (défaut)", profile.name),
                )],
                resume: profile.resume,
                permission_modes: permission_modes.to_vec(),
                steering: false,
                conversation_rollback: false,
                subagents: profile.subagents,
            },
        };
        let mut extra_env: Vec<(String, String)> = Vec::new();
        if profile.flavor == AcpFlavor::Antigravity
            && std::env::var_os(AGY_DISABLE_AUTO_UPDATE_ENV).is_none()
        {
            extra_env.push((AGY_DISABLE_AUTO_UPDATE_ENV.to_owned(), "true".to_owned()));
        }
        Self {
            command,
            args,
            info,
            default_model_id,
            dynamic_models: profile.dynamic_models,
            flavor: profile.flavor,
            extra_env,
            auth_method: None,
            catalog: Arc::new(tokio::sync::Mutex::new(CatalogCache::default())),
            image_capability: Arc::new(Mutex::new(None)),
        }
    }

    /// Construit un provider ACP depuis `[providers.acp]` (commande requise).
    pub fn from_config(config: &ProviderConfig) -> Option<Self> {
        let command = config.command.clone()?;
        Some(Self::new(command, config.args.clone()))
    }

    /// Construit le provider d'un descripteur connu depuis sa configuration :
    /// résolution du binaire (repli sur le programme par défaut du profil),
    /// arguments par défaut du descripteur, particularités du profil
    /// (auto-patch DeepSeek en mode auto uniquement, variable d'authentification,
    /// provenance exposée ou non). Utilisé par les `build` des descripteurs ACP.
    pub(crate) fn from_descriptor(
        descriptor: &crate::descriptor::ProviderDescriptor,
        config: &ProviderConfig,
    ) -> Arc<dyn Provider> {
        let profile =
            acp_profile_by_id(descriptor.id).expect("descripteur ACP sans profil associé");
        let configured = crate::registry::configured_command(config);
        let resolved = (descriptor.resolve)(configured);
        let program = match &resolved {
            Ok(resolved) => resolved.program.clone(),
            Err(_) => configured.unwrap_or(profile.fallback_program).to_owned(),
        };
        let mut args = if config.args.is_empty() {
            descriptor
                .default_args
                .iter()
                .map(|arg| (*arg).to_owned())
                .collect()
        } else {
            config.args.clone()
        };
        // Mode auto uniquement : normalisation tolérante du `--patch`
        // (compte Desktop connecté → overlay auto-patché sur
        // `deepseek-account` ; `--patch` nu/vide réparé ou retiré pour ne
        // pas planter `dsh`). Commande explicite : args inchangés.
        if profile.deepseek_auto_patch && configured.is_none() {
            let auto_patch = crate::binary::ensure_deepseek_account_patch();
            args = crate::binary::normalize_deepseek_args(args, auto_patch.as_deref());
        }
        let mut provider = Self::with_profile(profile, program, args);
        if let Some(auth_env_var) = profile.auth_env_var {
            provider = provider.with_auth_method(std::env::var(auth_env_var).ok());
        }
        if profile.apply_source
            && let Ok(resolved) = resolved
        {
            provider = provider.with_source(resolved.source);
        }
        Arc::new(provider)
    }
}

/// Opt-in explicite `FullAccess` Grok Build dans les args de démarrage :
/// `--always-approve`, `--yolo`, `--permission-mode=bypassPermissions` ou la
/// paire `--permission-mode bypassPermissions`.
fn grok_args_enable_full_access(args: &[String]) -> bool {
    args.iter().enumerate().any(|(index, arg)| {
        arg == "--always-approve"
            || arg == "--yolo"
            || arg.strip_prefix("--permission-mode=") == Some("bypassPermissions")
            || (arg == "--permission-mode"
                && args
                    .get(index + 1)
                    .is_some_and(|next| next == "bypassPermissions"))
    })
}

fn apply_image_capability(models: &mut [ModelInfo], capability: Option<bool>) {
    if let Some(value) = capability {
        for model in models {
            model.supports_images = value;
        }
    }
}

impl Provider for AcpProvider {
    fn info(&self) -> ProviderInfo {
        let mut info = self.info.clone();
        let capability = *crate::lock_mutex(&self.image_capability);
        apply_image_capability(&mut info.capabilities.models, capability);
        info
    }

    fn start_session(
        &self,
        params: StartSessionParams,
        events: mpsc::UnboundedSender<ProviderEvent>,
    ) -> ProviderFuture<'_, Result<Box<dyn ProviderSession>, ProviderError>> {
        // Thread existant avec un modèle explicite `deepseek-official`
        // sélectionné avant le patch compte Desktop : le remapper vers
        // `deepseek-account` quand l'args contient notre overlay, sinon
        // `apply_acp_config` rebascule sur le provider API key (clé possiblement
        // invalide) malgré `--patch`.
        let mut params = params;
        if self.flavor == AcpFlavor::DeepSeek
            && crate::binary::deepseek_uses_account_patch(&self.args)
        {
            params.model_id = crate::binary::remap_deepseek_account_model(&params.model_id);
        }
        let command = self.command.clone();
        let args = self.args.clone();
        let info = self.info.clone();
        let default_model_id = self.default_model_id.clone();
        let flavor = self.flavor;
        let extra_env = self.extra_env.clone();
        let auth_method = self.auth_method.clone();
        let env_gemini_api_key = env_gemini_api_key_present();
        let image_capability = Arc::clone(&self.image_capability);
        Box::pin(async move {
            if !info.available {
                return Err(ProviderError::Unavailable(
                    info.detail
                        .unwrap_or_else(|| format!("ACP indisponible: {command}")),
                ));
            }
            let (stderr_tx, mut stderr_rx) = mpsc::unbounded_channel::<String>();
            let (supervisor, pipes) = SupervisedChild::spawn_with_stderr_sink_and_env(
                &command,
                &args,
                Some(params.cwd.as_path()),
                Some(stderr_tx),
                &extra_env,
            )
            .await?;
            let stderr_events = events.clone();
            tokio::spawn(async move {
                while let Some(line) = stderr_rx.recv().await {
                    let _ = stderr_events.send(ProviderEvent::Stderr(line));
                }
            });
            let conn = spawn_jsonrpc(pipes.stdout, pipes.stdin);
            let session = AcpSession::connect(super::session::AcpConnectParams {
                conn,
                supervisor: Some(supervisor),
                events,
                params: &params,
                default_model_id: &default_model_id,
                flavor,
                auth_method: auth_method.as_deref(),
                env_gemini_api_key,
                image_capability,
            })
            .await?;
            Ok(Box::new(session) as Box<dyn ProviderSession>)
        })
    }

    fn list_models(&self, cwd: &Path) -> ProviderFuture<'_, Result<Vec<ModelInfo>, ProviderError>> {
        let command = self.command.clone();
        let args = self.args.clone();
        let info = self.info.clone();
        let dynamic = self.dynamic_models;
        let catalog = Arc::clone(&self.catalog);
        let flavor = self.flavor;
        let extra_env = self.extra_env.clone();
        let auth_method = self.auth_method.clone();
        let env_gemini_api_key = env_gemini_api_key_present();
        let image_capability = Arc::clone(&self.image_capability);
        let cwd = cwd.to_path_buf();
        Box::pin(async move {
            if !dynamic {
                let mut models = info.capabilities.models;
                apply_image_capability(&mut models, *crate::lock_mutex(&image_capability));
                return Ok(models);
            }
            if !info.available {
                return Err(ProviderError::Unavailable(
                    info.detail
                        .unwrap_or_else(|| format!("ACP indisponible: {command}")),
                ));
            }
            let mut guard = catalog.lock().await;
            if let Some(models) = guard.get(&cwd, CATALOG_TTL) {
                return Ok(models);
            }
            let probe_timeout = match flavor {
                AcpFlavor::Antigravity => ANTIGRAVITY_CATALOG_PROBE_TIMEOUT,
                _ => CATALOG_PROBE_TIMEOUT,
            };
            let mut probed = match tokio::time::timeout(
                probe_timeout,
                probe_catalog(
                    &command,
                    &args,
                    &cwd,
                    flavor,
                    &extra_env,
                    auth_method.as_deref(),
                    env_gemini_api_key,
                ),
            )
            .await
            {
                Ok(result) => result?,
                Err(_) => {
                    return Err(ProviderError::Protocol(format!(
                        "catalogue ACP timeout après {}s",
                        probe_timeout.as_secs()
                    )));
                }
            };
            // Défense en profondeur avec le patch compte Desktop (qui
            // désactive déjà `llm-deepseek`) : ne jamais exposer les modèles
            // `deepseek-official` (provider API key) dans le catalogue.
            if flavor == AcpFlavor::DeepSeek && crate::binary::deepseek_uses_account_patch(&args) {
                probed.retain(|model| !crate::binary::is_deepseek_official_model_id(&model.id));
                if probed.is_empty() {
                    let mut models = info.capabilities.models.clone();
                    apply_image_capability(&mut models, *crate::lock_mutex(&image_capability));
                    return Ok(models);
                }
            }
            if probed.is_empty() {
                return Err(ProviderError::Protocol(format!(
                    "aucun modèle exposé par le provider {}",
                    info.id
                )));
            }
            if let Some(first) = probed.first() {
                *crate::lock_mutex(&image_capability) = Some(first.supports_images);
            }
            let mut models = info.capabilities.models.clone();
            for model in probed {
                if !models.iter().any(|existing| existing.id == model.id) {
                    models.push(model);
                }
            }
            apply_image_capability(&mut models, *crate::lock_mutex(&image_capability));
            guard.put(cwd.clone(), models.clone());
            Ok(models)
        })
    }
}
