use std::time::Duration;

use super::*;

/// Borne court de la sonde catalogue dans `thread.create` : la création d'un
/// thread ne doit jamais attendre la sonde complète (30–60 s) ; au-delà,
/// `catalog = None` et la validation retombe sur `info.capabilities.models`
/// (sémantique inchangée). `provider.models` garde sa propre attente pleine.
const CREATE_CATALOG_TIMEOUT: Duration = Duration::from_secs(4);

pub(super) fn handles(method: &Method) -> bool {
    matches!(
        method,
        Method::Initialize
            | Method::ProviderList
            | Method::ProviderModels
            | Method::AgentList
            | Method::ProjectList
            | Method::ProjectAdd
            | Method::ThreadCreate
            | Method::ThreadList
            | Method::ThreadGet
            | Method::ThreadSend
            | Method::ThreadStop
            | Method::ThreadRollback
            | Method::ThreadArchive
            | Method::ThreadUpdate
            | Method::ThreadUnarchive
            | Method::ThreadOrganize
            | Method::ThreadQueueList
            | Method::ThreadQueueEdit
            | Method::ThreadQueueRemove
            | Method::ThreadQueuePromote
    )
}

pub(super) async fn dispatch(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    match &request.method {
        Method::Initialize => handle_initialize(state, scopes, request).await,
        Method::ProviderList => handle_provider_list(state, scopes, request).await,
        Method::AgentList => handle_agent_list(state, scopes, request).await,
        Method::ProviderModels => handle_provider_models(state, scopes, request).await,
        Method::ProjectList => handle_project_list(state, scopes, request).await,
        Method::ProjectAdd => handle_project_add(state, scopes, request).await,
        Method::ThreadCreate => handle_thread_create(state, scopes, request).await,
        Method::ThreadList => handle_thread_list(state, scopes, request).await,
        Method::ThreadGet => handle_thread_get(state, scopes, request).await,
        Method::ThreadSend => handle_thread_send(state, scopes, request).await,
        Method::ThreadStop => handle_thread_stop(state, scopes, request).await,
        Method::ThreadRollback => handle_thread_rollback(state, scopes, request).await,
        Method::ThreadArchive => handle_thread_archive(state, scopes, request).await,
        Method::ThreadUpdate => handle_thread_update(state, scopes, request).await,
        Method::ThreadUnarchive => handle_thread_unarchive(state, scopes, request).await,
        Method::ThreadOrganize => handle_thread_organize(state, scopes, request).await,
        Method::ThreadQueueList => handle_thread_queue_list(state, scopes, request).await,
        Method::ThreadQueueEdit => handle_thread_queue_edit(state, scopes, request).await,
        Method::ThreadQueueRemove => handle_thread_queue_remove(state, scopes, request).await,
        Method::ThreadQueuePromote => handle_thread_queue_promote(state, scopes, request).await,
        _ => Err(protocol_error(
            ErrorCode::InvalidRequest,
            "méthode non routée",
        )),
    }
}

async fn handle_initialize(
    _state: &Arc<AppState>,
    _scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    let params: InitializeParams = parse_params(request)?;
    params.validate()?;
    to_value(&InitializeResult {
        protocol_version: PROTOCOL_VERSION,
        server_name: "rucher".to_owned(),
        server_version: env!("CARGO_PKG_VERSION").to_owned(),
    })
}

async fn handle_provider_list(
    state: &Arc<AppState>,
    scopes: Scopes,
    _request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    to_value(&ProviderListResult {
        providers: state.registry.list(),
    })
}

async fn handle_agent_list(
    state: &Arc<AppState>,
    scopes: Scopes,
    _request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    to_value(&rucher_protocol::AgentListResult {
        agents: state.registry.agents().list(),
    })
}

async fn handle_provider_models(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params: ProviderModelsParams = parse_params(request)?;
    let project = state
        .store
        .get_project(params.project_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| {
            protocol_error(
                ErrorCode::NotFound,
                format!("projet {} introuvable", params.project_id),
            )
        })?;
    ensure_project_directory(&project)?;
    let provider = state.registry.get(&params.provider_id).ok_or_else(|| {
        protocol_error(
            ErrorCode::NotFound,
            format!("provider inconnu: {}", params.provider_id),
        )
    })?;
    let info = provider.info();
    if !info.available {
        return Err(protocol_error(
            ErrorCode::ProviderUnavailable,
            format!("provider indisponible: {}", params.provider_id),
        ));
    }
    let models = provider
        .list_models(Path::new(&project.path))
        .await
        .map_err(|err| match err {
            rucher_providers::ProviderError::Unavailable(_) => {
                protocol_error(ErrorCode::ProviderUnavailable, err.to_string())
            }
            other => protocol_error(ErrorCode::ProviderError, other.to_string()),
        })?;
    to_value(&ProviderModelsResult { models })
}

async fn handle_project_list(
    state: &Arc<AppState>,
    scopes: Scopes,
    _request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let projects = state.store.list_projects().await.map_err(store_error)?;
    to_value(&ProjectListResult { projects })
}

async fn handle_project_add(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ProjectAddParams = parse_params(request)?;
    let resolved = state
        .vcs
        .resolve_project(Path::new(&params.path))
        .await
        .map_err(vcs_error)?;
    let root = resolved.path;
    let root_path = root.to_string_lossy().into_owned();
    if let Some(existing) = state
        .store
        .find_project_by_path(root_path.clone())
        .await
        .map_err(store_error)?
    {
        return to_value(&existing);
    }
    let project = Project {
        id: ProjectId::new(),
        name: root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("project")
            .to_owned(),
        path: root_path,
        created_at: now_ms(),
        is_git: resolved.is_git,
    };
    match state.store.insert_project(project.clone()).await {
        Ok(()) => to_value(&project),
        Err(StoreError::ProjectAlreadyExists(_)) => {
            let existing = state
                .store
                .find_project_by_path(project.path.clone())
                .await
                .map_err(store_error)?
                .ok_or_else(|| store_error(StoreError::ProjectAlreadyExists(project.path)))?;
            to_value(&existing)
        }
        Err(err) => Err(store_error(err)),
    }
}

async fn handle_thread_create(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadCreateParams = parse_params(request)?;
    // Validation de l'agent AVANT toute mutation (worktree, thread).
    let agent_id = validated_agent_id(state, params.agent_id.clone())?;
    let project = state
        .store
        .get_project(params.project_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| {
            protocol_error(
                ErrorCode::NotFound,
                format!("projet {} introuvable", params.project_id),
            )
        })?;
    ensure_project_directory(&project)?;
    let provider = state.registry.get(&params.provider_id).ok_or_else(|| {
        protocol_error(
            ErrorCode::NotFound,
            format!("provider inconnu: {}", params.provider_id),
        )
    })?;
    let info = provider.info();
    if !info.available {
        return Err(protocol_error(
            ErrorCode::ProviderUnavailable,
            format!("provider indisponible: {}", params.provider_id),
        ));
    }
    if !info.capabilities.permission_modes.is_empty()
        && !info
            .capabilities
            .permission_modes
            .contains(&params.runtime_mode)
    {
        return Err(protocol_error(
            ErrorCode::InvalidParams,
            format!(
                "mode {:?} non supporté par le provider {}",
                params.runtime_mode, params.provider_id
            ),
        ));
    }
    let model_variant = match params.model_variant.clone() {
        Some(variant) if variant.trim().is_empty() => {
            return Err(protocol_error(
                ErrorCode::InvalidParams,
                "variant de modèle vide",
            ));
        }
        Some(variant) if variant.trim().eq_ignore_ascii_case("default") => None,
        Some(variant) => Some(variant.trim().to_owned()),
        None => None,
    };
    let catalog = match tokio::time::timeout(
        CREATE_CATALOG_TIMEOUT,
        provider.list_models(Path::new(&project.path)),
    )
    .await
    {
        Ok(Ok(models)) if !models.is_empty() => Some(models),
        Ok(Ok(_)) => None,
        Ok(Err(err)) => {
            tracing::warn!(
                provider = %params.provider_id,
                error = %err,
                "catalogue modèles indisponible pour thread.create"
            );
            None
        }
        Err(_) => {
            tracing::warn!(
                provider = %params.provider_id,
                timeout_secs = CREATE_CATALOG_TIMEOUT.as_secs(),
                "sonde catalogue trop lente pour thread.create, repli sur les modèles statiques"
            );
            None
        }
    };
    if let Some(models) = catalog {
        let model = models
            .iter()
            .find(|model| model.id == params.model_id)
            .ok_or_else(|| {
                protocol_error(
                    ErrorCode::InvalidParams,
                    format!("modèle inconnu: {}", params.model_id),
                )
            })?;
        if let Some(variant) = model_variant.as_deref()
            && !model
                .variants
                .iter()
                .any(|candidate| candidate.id == variant)
        {
            return Err(protocol_error(
                ErrorCode::InvalidParams,
                format!("variant inconnu pour {}: {variant}", params.model_id),
            ));
        }
    } else if !info.capabilities.models.is_empty()
        && !info
            .capabilities
            .models
            .iter()
            .any(|model| model.id == params.model_id)
    {
        return Err(protocol_error(
            ErrorCode::InvalidParams,
            format!("modèle inconnu: {}", params.model_id),
        ));
    }
    let thread_id = ThreadId::new();
    let worktree = if let Some(reuse_path) = params
        .reuse_worktree_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        if !project.is_git {
            return Err(protocol_error(
                ErrorCode::InvalidParams,
                "worktree indisponible pour un projet local sans Git",
            ));
        }
        let path = PathBuf::from(reuse_path);
        if !path.is_dir() {
            return Err(protocol_error(
                ErrorCode::InvalidParams,
                format!("worktree introuvable: {reuse_path}"),
            ));
        }
        let branch = state.vcs.current_branch(&path).await.map_err(vcs_error)?;
        Some(rucher_protocol::WorktreeInfo {
            path: path.to_string_lossy().into_owned(),
            branch,
        })
    } else if params.use_worktree {
        if !project.is_git {
            return Err(protocol_error(
                ErrorCode::InvalidParams,
                "worktree indisponible pour un projet local sans Git (useWorktree=false)",
            ));
        }
        Some(
            state
                .vcs
                .create_worktree(&project, thread_id)
                .await
                .map_err(vcs_error)?,
        )
    } else {
        None
    };
    // Baseline du worktree, pour restaurer avant le premier tour.
    // Sans worktree mais avec un projet Git, baseline sur le dépôt
    // projet (best-effort, même logique).
    // Volontairement séquentielle : la baseline doit exister avant le
    // retour de `thread.create` (aucun run ne peut démarrer avant),
    // et la seule étape indépendante à chevaucher serait le commit
    // orchestrateur, très court — un chevauchement compliquerait le
    // nettoyage du worktree en cas d'échec de création.
    if let Some(worktree_info) = &worktree
        && let Err(err) = state
            .vcs
            .capture_baseline(Path::new(&worktree_info.path), thread_id)
            .await
    {
        tracing::warn!(%thread_id, error = %err, "baseline capture failed (thread creation continues)");
    } else if worktree.is_none()
        && project.is_git
        && let Err(err) = state
            .vcs
            .capture_baseline(Path::new(&project.path), thread_id)
            .await
    {
        tracing::warn!(%thread_id, error = %err, "baseline capture failed (thread creation continues)");
    }
    let config = rucher_core::ThreadConfig {
        project_id: params.project_id,
        title: params
            .title
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| rucher_protocol::DEFAULT_THREAD_TITLE.to_owned()),
        provider_id: params.provider_id,
        model_id: params.model_id,
        model_variant,
        agent_id,
        runtime_mode: params.runtime_mode,
        worktree,
        conversation_rollback: info.capabilities.conversation_rollback,
    };
    if let Err(err) = state
        .orchestrator
        .create_thread_with_id(thread_id, config)
        .await
    {
        let _ = state.vcs.remove_worktree(&project, thread_id, true).await;
        return Err(orchestrator_error(err));
    }
    let detail = thread_detail(state, thread_id).await?;
    to_value(&detail)
}

async fn handle_thread_list(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params = optional_params::<ThreadListParams>(request)?.unwrap_or(ThreadListParams {
        project_id: None,
        include_archived: false,
    });
    let mut threads: Vec<ThreadSummary> = state
        .store
        .list_threads(params.include_archived, params.project_id)
        .await
        .map_err(store_error)?;
    threads.sort_by_key(|summary| std::cmp::Reverse(summary.updated_at));
    to_value(&ThreadListResult { threads })
}

async fn handle_thread_get(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params: ThreadGetParams = parse_params(request)?;
    let detail = thread_detail(state, params.thread_id).await?;
    to_value(&detail)
}

async fn handle_thread_send(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadSendParams = parse_params(request)?;
    crate::attachments::validate_image_attachments(&state.store, &params.attachments)
        .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
    let info = state
        .store
        .thread_send_info(params.thread_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| {
            protocol_error(
                ErrorCode::NotFound,
                format!("thread {} introuvable", params.thread_id),
            )
        })?;
    let project = state
        .store
        .get_project(info.project_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| protocol_error(ErrorCode::NotFound, "projet du thread introuvable"))?;
    ensure_project_directory(&project)?;
    // Auto-titre : le premier message utilisateur nomme un thread
    // encore au titre par défaut (un titre explicite ou un second
    // message ne le modifient jamais). Échec non bloquant.
    let needs_title = info.title.trim() == rucher_protocol::DEFAULT_THREAD_TITLE
        && !info.has_user_message
        && !params.content.trim().is_empty();
    if needs_title
        && let Some(title) = crate::title::derive_thread_title(&params.content)
        && let Err(err) = state
            .orchestrator
            .organize_thread(params.thread_id, Some(title), None, None, None, false)
            .await
    {
        tracing::warn!(
            thread_id = %params.thread_id,
            error = %err,
            "auto-titre du thread échoué (envoi poursuivi)"
        );
    }
    let outcome = state
        .orchestrator
        .send_message_with(
            params.thread_id,
            params.content,
            params.attachments,
            params.mode,
        )
        .await
        .map_err(orchestrator_error)?;
    to_value(&ThreadSendResult {
        thread_id: params.thread_id,
        queued: outcome.queued,
    })
}

async fn handle_thread_stop(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadStopParams = parse_params(request)?;
    state
        .orchestrator
        .stop(params.thread_id)
        .await
        .map_err(orchestrator_error)?;
    let summary = thread_summary(state, params.thread_id).await?;
    to_value(&summary)
}

async fn handle_thread_rollback(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadRollbackParams = parse_params(request)?;
    let detail = thread_detail(state, params.thread_id).await?;
    // Capacité lue sur le provider courant du registre (le booléen stocké
    // dans ThreadConfig peut être obsolète après un changement de provider).
    // `decide` tranche Native/Handoff : sans rollback conversationnel
    // natif (ou avec un agent délégant), restauration Handoff acceptée
    // au lieu d'être refusée. La réponse n'arrive qu'après exécution.
    let conversation_rollback = state
        .registry
        .get(&detail.summary.provider_id)
        .is_some_and(|provider| provider.info().capabilities.conversation_rollback);
    let delegates = agent_delegates(state, detail.summary.agent_id.as_deref());
    state
        .orchestrator
        .restore_checkpoint_wait(
            params.thread_id,
            params.checkpoint_id,
            conversation_rollback,
            delegates,
        )
        .await
        .map_err(orchestrator_error)?;
    let detail = thread_detail(state, params.thread_id).await?;
    to_value(&detail)
}

async fn handle_thread_archive(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: rucher_protocol::ThreadArchiveParams = parse_params(request)?;
    let detail = thread_detail(state, params.thread_id).await?;
    // Valider avant toute mutation filesystem : `decide` refuse
    // aussi les threads déjà archivés ou avec une file en attente,
    // pas seulement ceux avec un run actif.
    ensure_thread_idle(&detail)?;
    // Commit domaine D'ABORD : l'acteur est l'autorité finale (une
    // restauration soumise entre la validation ci-dessus et cet
    // appel fait refuser `decide` sans qu'aucun filesystem n'ait été
    // touché). Le nettoyage filesystem suit, en best-effort : un
    // échec laisse un worktree orphelin loggé, jamais un thread
    // actif sans worktree.
    state
        .orchestrator
        .archive_thread(params.thread_id)
        .await
        .map_err(orchestrator_error)?;
    // Nettoyage filesystem : le worktree lui-même seulement s'il
    // existe, mais les refs `refs/rucher/...` et la baseline sont
    // aussi purgées pour un thread sans worktree d'un projet Git
    // (dépôt projet).
    match state.store.get_project(detail.summary.project_id).await {
        Ok(Some(project)) => {
            let has_worktree = detail.summary.worktree.is_some();
            if has_worktree || project.is_git {
                if has_worktree
                    && let Err(err) = state
                        .vcs
                        .remove_worktree(&project, params.thread_id, params.force)
                        .await
                {
                    tracing::warn!(thread_id = %params.thread_id, error = %err, "failed to remove worktree after archive");
                }
                // Les refs du thread archivé ne servent plus :
                // suppression depuis le dépôt projet (les commits
                // restent joignables via le reflog/bundle si besoin).
                let project_path = Path::new(&project.path);
                for checkpoint in &detail.checkpoints {
                    if let Err(err) = state
                        .vcs
                        .delete_checkpoint_ref(project_path, &checkpoint.git_ref)
                        .await
                    {
                        tracing::warn!(git_ref = %checkpoint.git_ref, error = %err, "failed to delete archived checkpoint ref");
                    }
                }
                if let Err(err) = state
                    .vcs
                    .delete_checkpoint_ref(
                        project_path,
                        &rucher_vcs::Vcs::baseline_ref(params.thread_id),
                    )
                    .await
                {
                    tracing::warn!(thread_id = %params.thread_id, error = %err, "failed to delete archived baseline ref");
                }
                let safety_prefix = format!("refs/rucher/safety/{}/", params.thread_id);
                if let Err(err) = state
                    .vcs
                    .delete_refs_prefix(project_path, &safety_prefix)
                    .await
                {
                    tracing::warn!(thread_id = %params.thread_id, error = %err, "failed to delete archived safety refs");
                }
            }
        }
        Ok(None) => {
            if detail.summary.worktree.is_some() {
                tracing::warn!(thread_id = %params.thread_id, project_id = %detail.summary.project_id, "projet du thread introuvable après archivage; nettoyage ignoré");
            }
        }
        Err(err) => {
            tracing::warn!(thread_id = %params.thread_id, error = %err, "failed to load project after archive; cleanup skipped");
        }
    }
    state.terminals.close_thread(params.thread_id);
    let detail = thread_detail(state, params.thread_id).await?;
    to_value(&detail.summary)
}

async fn handle_thread_update(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadUpdateParams = parse_params(request)?;
    let agent_id = validated_agent_id(state, params.agent_id.clone())?;
    let detail = thread_detail(state, params.thread_id).await?;
    let project = project_for_thread(state, &detail).await?;
    ensure_project_directory(&project)?;
    if let Some(provider_id) = params.provider_id.as_deref() {
        let provider = state.registry.get(provider_id).ok_or_else(|| {
            protocol_error(
                ErrorCode::NotFound,
                format!("provider inconnu: {provider_id}"),
            )
        })?;
        if !provider.info().available {
            return Err(protocol_error(
                ErrorCode::ProviderUnavailable,
                format!("provider indisponible: {provider_id}"),
            ));
        }
    }
    if let Some(mode) = params.runtime_mode {
        let provider_id = params
            .provider_id
            .clone()
            .unwrap_or_else(|| detail.summary.provider_id.clone());
        if let Some(provider) = state.registry.get(&provider_id) {
            let info = provider.info();
            if !info.capabilities.permission_modes.is_empty()
                && !info.capabilities.permission_modes.contains(&mode)
            {
                return Err(protocol_error(
                    ErrorCode::InvalidParams,
                    format!("mode {mode:?} non supporté par le provider {provider_id}"),
                ));
            }
        }
    }
    if params.provider_id.is_some() || params.model_id.is_some() {
        let provider_id = params
            .provider_id
            .clone()
            .unwrap_or_else(|| detail.summary.provider_id.clone());
        let model_id = params
            .model_id
            .clone()
            .unwrap_or_else(|| detail.summary.model_id.clone());
        if let Some(provider) = state.registry.get(&provider_id)
            && let Ok(models) = provider.list_models(Path::new(&project.path)).await
            && !models.is_empty()
        {
            let model = models
                .iter()
                .find(|model| model.id == model_id)
                .ok_or_else(|| {
                    protocol_error(
                        ErrorCode::InvalidParams,
                        format!("modèle inconnu: {model_id}"),
                    )
                })?;
            if let Some(variant) = params.model_variant.as_deref()
                && !variant.trim().is_empty()
                && !variant.trim().eq_ignore_ascii_case("default")
                && !model
                    .variants
                    .iter()
                    .any(|candidate| candidate.id == variant.trim())
            {
                return Err(protocol_error(
                    ErrorCode::InvalidParams,
                    format!("variant inconnu pour {model_id}: {variant}"),
                ));
            }
        }
    }
    let model_variant = match params.model_variant {
        Some(variant) => {
            let trimmed = variant.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
                Some(None)
            } else {
                Some(Some(trimmed.to_owned()))
            }
        }
        None if params.model_id.is_some() => Some(None),
        None => None,
    };
    state
        .orchestrator
        .update_thread_with_agent(crate::orchestrator::UpdateThreadParams {
            thread_id: params.thread_id,
            title: params.title,
            provider_id: params.provider_id,
            model_id: params.model_id,
            model_variant,
            runtime_mode: params.runtime_mode,
            agent_id,
        })
        .await
        .map_err(orchestrator_error)?;
    let detail = thread_detail(state, params.thread_id).await?;
    to_value(&detail)
}

async fn handle_thread_unarchive(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadUnarchiveParams = parse_params(request)?;
    state
        .orchestrator
        .unarchive_thread(params.thread_id)
        .await
        .map_err(orchestrator_error)?;
    let summary = thread_summary(state, params.thread_id).await?;
    to_value(&summary)
}

async fn handle_thread_organize(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadOrganizeParams = parse_params(request)?;
    let snoozed_until = if params.clear_snooze {
        Some(None)
    } else {
        params.snoozed_until.map(Some)
    };
    state
        .orchestrator
        .organize_thread(
            params.thread_id,
            params.title,
            params.pinned,
            params.settled,
            snoozed_until,
            params.mark_read,
        )
        .await
        .map_err(orchestrator_error)?;
    let summary = thread_summary(state, params.thread_id).await?;
    to_value(&summary)
}

async fn handle_thread_queue_list(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params: ThreadQueueParams = parse_params(request)?;
    to_value(&queue_result(state, params.thread_id).await?)
}

async fn handle_thread_queue_edit(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadQueueEditParams = parse_params(request)?;
    state
        .orchestrator
        .edit_queued_turn(params.thread_id, params.run_id, params.content)
        .await
        .map_err(orchestrator_error)?;
    to_value(&queue_result(state, params.thread_id).await?)
}

async fn handle_thread_queue_remove(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadQueueRunParams = parse_params(request)?;
    state
        .orchestrator
        .remove_queued_turn(params.thread_id, params.run_id)
        .await
        .map_err(orchestrator_error)?;
    to_value(&queue_result(state, params.thread_id).await?)
}

async fn handle_thread_queue_promote(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadQueueRunParams = parse_params(request)?;
    state
        .orchestrator
        .promote_queued_turn(params.thread_id, params.run_id)
        .await
        .map_err(orchestrator_error)?;
    to_value(&queue_result(state, params.thread_id).await?)
}
