//! Provider ACP (capacités, catalogue de modèles, démarrage de session).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rucher_protocol::{ModelInfo, ProviderCapabilities, ProviderInfo, RuntimeMode};
use tokio::sync::mpsc;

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
    CATALOG_PROBE_TIMEOUT, CATALOG_TTL, DEFAULT_ACP_PERMISSION_MODES,
};

#[derive(Debug, Clone, Copy)]
pub(super) struct AcpProfile {
    flavor: AcpFlavor,
    resume: bool,
    dynamic_models: bool,
    permission_modes: &'static [RuntimeMode],
    subagents: bool,
}

#[derive(Default)]
struct CatalogCache {
    cwd: Option<PathBuf>,
    fetched_at: Option<Instant>,
    models: Vec<ModelInfo>,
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
    pub fn new(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::Generic,
                resume: true,
                dynamic_models: false,
                permission_modes: DEFAULT_ACP_PERMISSION_MODES,
                subagents: true,
            },
            "acp",
            "ACP agent",
            "acp",
            command,
            args,
            Vec::new(),
        )
    }

    /// Provider Mistral Vibe (`vibe-acp`), avec reprise `session/load` (Vibe >= 3).
    pub fn vibe(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::Vibe,
                resume: true,
                dynamic_models: true,
                permission_modes: DEFAULT_ACP_PERMISSION_MODES,
                subagents: true,
            },
            "vibe",
            "Mistral Vibe",
            "vibe",
            command,
            args,
            Vec::new(),
        )
    }

    /// Provider OpenCode (`opencode acp`), avec reprise `session/load` et catalogue dynamique.
    pub fn opencode(command: impl Into<String>, mut args: Vec<String>) -> Self {
        if args.is_empty() {
            args.push("acp".to_owned());
        }
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::OpenCode,
                resume: true,
                dynamic_models: true,
                permission_modes: DEFAULT_ACP_PERMISSION_MODES,
                subagents: true,
            },
            "opencode",
            "OpenCode",
            "opencode",
            command,
            args,
            Vec::new(),
        )
    }

    /// Provider Google Antigravity (`agy acp`).
    ///
    /// `args` vide → `["acp"]` ; un `args` explicite remplace le défaut (il doit
    /// commencer par `"acp"`, ex. `["acp", "--sandbox"]`).
    ///
    /// Modes exposés en repli sûr : `ReadOnly` → `plan`, `AutoAcceptEdits` →
    /// `accept-edits`, `Auto` → `auto` sinon `default` (approbations conservées).
    /// `FullAccess` n'est proposé que si `--dangerously-skip-permissions` figure
    /// explicitement dans `args`.
    ///
    /// `AGY_CLI_DISABLE_AUTO_UPDATE=true` est posé sur les processus `agy`
    /// (sauf si la variable est déjà définie dans l'environnement du serveur).
    pub fn antigravity(command: impl Into<String>, mut args: Vec<String>) -> Self {
        if args.is_empty() {
            args.push("acp".to_owned());
        }
        let bypass_permissions = args
            .iter()
            .any(|arg| arg == "--dangerously-skip-permissions");
        let profile = AcpProfile {
            flavor: AcpFlavor::Antigravity,
            resume: true,
            dynamic_models: true,
            permission_modes: if bypass_permissions {
                ANTIGRAVITY_BYPASS_PERMISSION_MODES
            } else {
                ANTIGRAVITY_PERMISSION_MODES
            },
            subagents: false,
        };
        let mut provider = Self::with_profile(
            profile,
            "antigravity",
            "Google Antigravity",
            "antigravity",
            command,
            args,
            Vec::new(),
        );
        if std::env::var_os(AGY_DISABLE_AUTO_UPDATE_ENV).is_none() {
            provider
                .extra_env
                .push((AGY_DISABLE_AUTO_UPDATE_ENV.to_owned(), "true".to_owned()));
        }
        provider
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

    #[allow(clippy::too_many_arguments)]
    fn with_profile(
        profile: AcpProfile,
        id: &str,
        name: &str,
        model_prefix: &str,
        command: impl Into<String>,
        args: Vec<String>,
        extra_env: Vec<(String, String)>,
    ) -> Self {
        let command = command.into();
        let available = command_exists(&command);
        let detail = (!available).then(|| format!("binaire introuvable: {command}"));
        let default_model_id = format!("{model_prefix}-default");
        let info = ProviderInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            available,
            detail,
            capabilities: ProviderCapabilities {
                models: vec![ModelInfo::new(
                    default_model_id.clone(),
                    format!("{name} (défaut)"),
                )],
                resume: profile.resume,
                permission_modes: profile.permission_modes.to_vec(),
                steering: false,
                conversation_rollback: false,
                subagents: profile.subagents,
            },
        };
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
            let session = AcpSession::connect(
                conn,
                Some(supervisor),
                events,
                &params,
                &default_model_id,
                flavor,
                auth_method.as_deref(),
                env_gemini_api_key,
                image_capability,
            )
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
            if guard.cwd.as_ref() == Some(&cwd)
                && guard
                    .fetched_at
                    .is_some_and(|at| at.elapsed() < CATALOG_TTL)
                && !guard.models.is_empty()
            {
                return Ok(guard.models.clone());
            }
            let probe_timeout = match flavor {
                AcpFlavor::Antigravity => ANTIGRAVITY_CATALOG_PROBE_TIMEOUT,
                _ => CATALOG_PROBE_TIMEOUT,
            };
            let probed = match tokio::time::timeout(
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
            guard.cwd = Some(cwd);
            guard.fetched_at = Some(Instant::now());
            guard.models = models.clone();
            Ok(models)
        })
    }
}
