use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use rucher_protocol::{
    ModelInfo, PermissionDecision, PlanEntry, ProviderCommand, ProviderInfo, RunId, RuntimeMode,
    SubagentStatus, ThreadId, Usage,
};
use tokio::sync::mpsc;

use crate::error::ProviderError;

/// Bloc d'un tour envoyé à un provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnPart {
    Text(String),
    Image {
        path: PathBuf,
        mime_type: String,
        label: Option<String>,
    },
}

/// Prompt d'un tour : texte et/ou images jointes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TurnPrompt {
    pub parts: Vec<TurnPart>,
}

impl TurnPrompt {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            parts: vec![TurnPart::Text(text.into())],
        }
    }

    pub fn from_parts(parts: Vec<TurnPart>) -> Self {
        Self { parts }
    }

    pub fn has_images(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, TurnPart::Image { .. }))
    }

    /// Concatène les blocs texte non vides par `\n\n`.
    pub fn text_only(&self) -> String {
        self.parts
            .iter()
            .filter_map(|part| match part {
                TurnPart::Text(text) if !text.is_empty() => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// Future boxée renvoyée par les méthodes asynchrones des providers.
pub type ProviderFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Paramètres de création d'une session provider (une par `(thread, run)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartSessionParams {
    pub thread_id: ThreadId,
    pub run_id: RunId,
    /// Répertoire de travail (worktree du thread ou racine du projet).
    pub cwd: PathBuf,
    pub model_id: String,
    /// Variante du modèle (ex. niveau d'effort ACP) ; `None` = défaut du provider.
    pub model_variant: Option<String>,
    pub runtime_mode: RuntimeMode,
    /// Identifiant de conversation/thread provider à reprendre (capacité `resume`).
    pub resume_id: Option<String>,
}

/// Événements normalisés émis par une session provider.
///
/// L'orchestration ne lit que ces événements et `ProviderCapabilities`, jamais
/// un nom de provider concret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderEvent {
    /// Le provider a effectivement démarré le tour.
    TurnStarted,
    /// Fragment de texte assistant (streaming).
    TextDelta(String),
    /// Fragment de réflexion (streaming, non persisté).
    ThinkingDelta(String),
    /// Début d'un appel d'outil.
    ToolCallStarted {
        id: String,
        name: String,
        summary: String,
    },
    /// Fin d'un appel d'outil.
    ToolCallFinished {
        id: String,
        ok: bool,
        summary: String,
    },
    /// Demande d'approbation utilisateur ; `id` est l'identifiant provider.
    PermissionRequested {
        id: String,
        tool: String,
        detail: String,
    },
    /// Le tour s'est terminé avec succès (le texte final est accumulé par le runtime).
    TurnCompleted { usage: Option<Usage> },
    /// Le tour a échoué.
    TurnFailed { message: String },
    /// Mise à jour d'un sous-agent délégué (capacité `subagents`).
    SubagentUpdated {
        id: String,
        name: String,
        status: SubagentStatus,
        summary: Option<String>,
    },
    /// Plan complet annoncé par le provider (liste possiblement vide : effacement).
    PlanUpdated { entries: Vec<PlanEntry> },
    /// Commandes disponibles annoncées par le provider.
    AvailableCommandsUpdated { commands: Vec<ProviderCommand> },
    /// Ligne de stderr émise par le process provider (diagnostic).
    Stderr(String),
    /// Le process/sous-processus provider s'est arrêté.
    Exited { code: Option<i32> },
}

/// Provider d'agents de code.
pub trait Provider: Send + Sync {
    /// Identité, disponibilité et capacités déclarées.
    fn info(&self) -> ProviderInfo;

    /// Catalogue des modèles disponibles pour un répertoire de projet.
    ///
    /// Par défaut : les modèles statiques déclarés dans [`ProviderInfo::capabilities`].
    fn list_models(
        &self,
        _cwd: &Path,
    ) -> ProviderFuture<'_, Result<Vec<ModelInfo>, ProviderError>> {
        Box::pin(async move { Ok(self.info().capabilities.models) })
    }

    /// Démarre une session pour un run, dont les événements arrivent sur `events`.
    fn start_session(
        &self,
        params: StartSessionParams,
        events: mpsc::UnboundedSender<ProviderEvent>,
    ) -> ProviderFuture<'_, Result<Box<dyn ProviderSession>, ProviderError>>;

    /// Rollback conversationnel côté provider (capacité `conversation_rollback`).
    ///
    /// `resume_id` est l'identifiant de conversation provider persisté pour le thread
    /// (`meta` `provider_session:<thread>`), `turns` le nombre de tours à retirer.
    fn rollback_conversation(
        &self,
        _thread_id: ThreadId,
        _resume_id: Option<String>,
        _turns: usize,
    ) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Session provider active (identifiée par `(thread_id, run_id)` dans le runtime).
pub trait ProviderSession: Send + Sync {
    /// Envoie le prompt du tour courant.
    fn send_turn(&self, prompt: TurnPrompt) -> ProviderFuture<'_, Result<(), ProviderError>>;

    /// Transmet la décision utilisateur pour une demande de permission provider.
    fn respond_permission(
        &self,
        request_id: &str,
        decision: PermissionDecision,
    ) -> ProviderFuture<'_, Result<(), ProviderError>>;

    /// Demande l'annulation du tour en cours.
    fn cancel(&self) -> ProviderFuture<'_, Result<(), ProviderError>>;

    /// Arrête la session et libère ses ressources (process, tâches).
    fn shutdown(&self) -> ProviderFuture<'_, Result<(), ProviderError>>;

    /// Rollback conversationnel demandé avant une restauration de fichiers.
    fn rollback_conversation(
        &self,
        _thread_id: ThreadId,
        _turns: usize,
    ) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }

    /// Rollback conversationnel (capacité `conversation_rollback`).
    fn rollback(&self, _turns: usize) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }

    /// Identifiant de conversation/thread provider à persister pour `resume`.
    fn resume_id(&self) -> Option<String> {
        None
    }
}
