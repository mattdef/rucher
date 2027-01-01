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
    CATALOG_PROBE_TIMEOUT, CATALOG_TTL, CLAUDE_BYPASS_PERMISSION_MODES, CLAUDE_PERMISSION_MODES,
    COPILOT_PERMISSION_MODES, DEEPSEEK_PERMISSION_MODES, DEFAULT_ACP_PERMISSION_MODES,
    GROK_BYPASS_PERMISSION_MODES, GROK_PERMISSION_MODES, KIMI_PERMISSION_MODES,
    MUSE_PERMISSION_MODES, ZCODE_PERMISSION_MODES,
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

    /// Provider Claude CLI (`claude-agent-acp`, adaptateur ACP officiel
    /// `@agentclientprotocol/claude-agent-acp`).
    ///
    /// Claude Code CLI n'a pas de mode ACP natif : l'adaptateur externe parle
    /// ACP à Rucher. Aucun argument par défaut n'est ajouté.
    ///
    /// Modes exposés en repli sûr : `ReadOnly` → `plan`, `AutoAcceptEdits` →
    /// `acceptEdits`, `Auto` → `default`. `FullAccess` n'est proposé que si
    /// `--dangerously-skip-permissions` figure explicitement dans `args`
    /// (même logique de repli sûr qu'Antigravity : le flag process reste
    /// l'opt-in, jamais un repli permissif silencieux).
    pub fn claude(command: impl Into<String>, args: Vec<String>) -> Self {
        let bypass_permissions = args
            .iter()
            .any(|arg| arg == "--dangerously-skip-permissions");
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::Claude,
                resume: true,
                dynamic_models: true,
                permission_modes: if bypass_permissions {
                    CLAUDE_BYPASS_PERMISSION_MODES
                } else {
                    CLAUDE_PERMISSION_MODES
                },
                subagents: true,
            },
            "claude",
            "Claude CLI",
            "claude",
            command,
            args,
            Vec::new(),
        )
    }

    /// Provider DeepSeek Harness (`dsh --profile acp`, harnais officiel
    /// DeepSeek, package npm `@deepseek-ai/dsh`).
    ///
    /// `args` vide → `["--profile", "acp"]` ; un `args` explicite remplace le
    /// défaut et est utilisé tel quel.
    ///
    /// Particularités du profil ACP officiel :
    /// - pas de modes ACP (`configOptions` sans `mode`) : seul `Auto` est
    ///   exposé, les approbations passent par outil
    ///   (`session/request_permission`, `allow_once`/`reject_once`) ;
    /// - authentification gérée par le harnais (`authMethods: []` :
    ///   `DEEPSEEK_API_KEY` ou store `$DSH_HOME/.credentials.yaml`), jamais
    ///   par un `authenticate` inventé par Rucher ;
    /// - reprise par `session/resume` (sans replay d'historique), pas de
    ///   `session/load` ; `session/close` est annoncé et utilisé au shutdown ;
    /// - catalogue dynamique nécessaire : modèles groupés par provider
    ///   (valeurs opaques JSON conservées comme ids) et variants
    ///   `reasoning_effort` (valeur `""` = défaut provider, ignorée).
    ///
    /// Le profil ACP officiel n'émet pas `subagent_update` : `subagents: false`.
    pub fn deepseek(command: impl Into<String>, mut args: Vec<String>) -> Self {
        if args.is_empty() {
            args = vec!["--profile".to_owned(), "acp".to_owned()];
        }
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::DeepSeek,
                resume: true,
                dynamic_models: true,
                permission_modes: DEEPSEEK_PERMISSION_MODES,
                subagents: false,
            },
            "deepseek",
            "DeepSeek Harness",
            "deepseek",
            command,
            args,
            Vec::new(),
        )
    }

    /// Provider Grok Build (`grok agent stdio`, xAI).
    ///
    /// `args` vide → `["agent", "stdio"]` ; un `args` explicite remplace tout
    /// le défaut (les options `--model`, `--always-approve`/`--yolo`,
    /// `--permission-mode` se placent après `agent` et avant `stdio`).
    ///
    /// Modes exposés en repli sûr : `ReadOnly` → `plan` (exigé),
    /// `AutoAcceptEdits` → `acceptEdits` (repli `default`/`agent`),
    /// `Auto` → `default` (repli `ask`/`agent`). `FullAccess` n'est proposé
    /// que si les args contiennent `--always-approve`, `--yolo` ou
    /// `--permission-mode=bypassPermissions` (ou la paire `--permission-mode
    /// bypassPermissions`) : le flag process reste l'opt-in.
    ///
    /// L'authentification ACP est obligatoire avant `session/new` : Rucher
    /// appelle `authenticate` avec `_meta.headless` (méthode forcée via
    /// `with_auth_method`/`RUCHER_GROK_AUTH_METHOD`, sinon `xai.api_key` si
    /// `XAI_API_KEY` est définie et annoncée, sinon `cached_token`).
    pub fn grok(command: impl Into<String>, mut args: Vec<String>) -> Self {
        if args.is_empty() {
            args = vec!["agent".to_owned(), "stdio".to_owned()];
        }
        let bypass_permissions = grok_args_enable_full_access(&args);
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::Grok,
                resume: true,
                dynamic_models: true,
                permission_modes: if bypass_permissions {
                    GROK_BYPASS_PERMISSION_MODES
                } else {
                    GROK_PERMISSION_MODES
                },
                subagents: false,
            },
            "grok",
            "Grok Build",
            "grok",
            command,
            args,
            Vec::new(),
        )
    }

    /// Provider Kimi Code (`kimi acp`, Moonshot).
    ///
    /// `args` vide → `["acp"]` ; un `args` explicite remplace le défaut.
    ///
    /// Modes exposés : `ReadOnly` → `plan` (exigé), `AutoAcceptEdits` →
    /// `yolo` (repli `default`), `Auto` → `default` (repli sûr `plan`
    /// averti), `FullAccess` → `auto` (repli `yolo`) — via l'option `mode`
    /// des `configOptions` si présente, sinon `session/set_mode`.
    ///
    /// L'authentification est terminale (`kimi login`) : Rucher n'appelle
    /// jamais `authenticate` pour sa méthode `login` (type `terminal`).
    pub fn kimi(command: impl Into<String>, mut args: Vec<String>) -> Self {
        if args.is_empty() {
            args.push("acp".to_owned());
        }
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::Kimi,
                resume: true,
                dynamic_models: true,
                permission_modes: KIMI_PERMISSION_MODES,
                subagents: false,
            },
            "kimi",
            "Kimi Code",
            "kimi",
            command,
            args,
            Vec::new(),
        )
    }

    /// Provider Muse Code (`muse acp`, Meta Platforms — produit Meta, pas Amazon).
    ///
    /// `args` vide → `["acp"]` ; un `args` explicite remplace le défaut
    /// (options utiles après `acp` : `--trust-workspace`, `--model`,
    /// `--no-session-log`, `--disable-request-user-input`, `-c KEY=VALUE` ;
    /// les flags d'approbation `--yolo`/`--approval-mode` sont refusés côté
    /// `muse acp`, l'approbation se choisit par mode de session).
    ///
    /// Muse n'a ni mode lecture seule/plan ni mode édition spécifique :
    /// seuls `Auto` (`onRequest`, défaut Muse) et `FullAccess` (`allowAll`,
    /// exigé — erreur explicite si le mode n'est pas proposé) sont exposés.
    /// Pas de `session/close` forcé (non annoncé par l'agent).
    ///
    /// L'authentification est terminale (`muse login`) : aucune méthode
    /// `authenticate` agent exploitable n'est appelée automatiquement.
    pub fn muse(command: impl Into<String>, mut args: Vec<String>) -> Self {
        if args.is_empty() {
            args.push("acp".to_owned());
        }
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::Muse,
                resume: true,
                dynamic_models: true,
                permission_modes: MUSE_PERMISSION_MODES,
                subagents: false,
            },
            "muse",
            "Muse Code",
            "muse",
            command,
            args,
            Vec::new(),
        )
    }

    /// Provider GitHub Copilot CLI (`copilot --acp --stdio`).
    ///
    /// `args` vide → `["--acp", "--stdio"]` (`--stdio` explicite, conforme à
    /// la doc ; `--acp --port` serait TCP et inutilisable ici) ; un `args`
    /// explicite remplace le défaut.
    ///
    /// Pas de mode édition spécifique : `ReadOnly` → mode `#plan` exigé +
    /// `allow_all = off`, `Auto` → mode `#agent` + `allow_all = off`,
    /// `FullAccess` → mode `#agent` + `allow_all = on` (option requise,
    /// erreur explicite si absente). Les identifiants de modes sont des URLs
    /// ACP (`…/session-modes#plan|agent|autopilot`) ou leurs formes courtes.
    ///
    /// L'authentification passe par `copilot login` / variables d'env
    /// (`COPILOT_GITHUB_TOKEN`…) : aucun `authenticate` automatique.
    pub fn copilot(command: impl Into<String>, mut args: Vec<String>) -> Self {
        if args.is_empty() {
            args = vec!["--acp".to_owned(), "--stdio".to_owned()];
        }
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::Copilot,
                resume: true,
                dynamic_models: true,
                permission_modes: COPILOT_PERMISSION_MODES,
                subagents: false,
            },
            "copilot",
            "GitHub Copilot",
            "copilot",
            command,
            args,
            Vec::new(),
        )
    }

    /// Provider Z.ai ZCode via le pont ACP communautaire `zcode-acp-server`.
    ///
    /// ZCode CLI n'a **pas** de mode ACP natif : le pont npm
    /// `zcode-acp-server` (Node.js >= 24 requis) lance
    /// `zcode app-server --stdio` en dessous et traduit vers ACP.
    /// `args` par défaut **vides** (commande `zcode-acp-server` sans
    /// argument) ; un `args` explicite est utilisé tel quel (alternative
    /// manuelle : `command = "zcode-acp"`, `args = ["server"]`).
    ///
    /// Le pont auto-découvre le CLI ZCode (`ZCODE_BIN`, sinon `zcode` dans
    /// le `PATH`, sinon le bundle Desktop) — Rucher ne résout que le pont.
    ///
    /// Modes : `ReadOnly` → `plan` exigé, `AutoAcceptEdits` → `edit` (repli
    /// `build`), `Auto` → `build` (repli `guarded`), `FullAccess` → `yolo`
    /// exigé (erreur explicite sinon ; `auto`, interne réservé, jamais
    /// choisi). L'authentification du pont (`zcode-credentials`) est
    /// vérifiée automatiquement après `initialize` si elle est annoncée.
    pub fn zcode(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::Zcode,
                resume: true,
                dynamic_models: true,
                permission_modes: ZCODE_PERMISSION_MODES,
                subagents: false,
            },
            "zcode",
            "Z.ai ZCode",
            "zcode",
            command,
            args,
            Vec::new(),
        )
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
            guard.cwd = Some(cwd);
            guard.fetched_at = Some(Instant::now());
            guard.models = models.clone();
            Ok(models)
        })
    }
}
