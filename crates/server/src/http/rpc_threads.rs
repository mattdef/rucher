use super::*;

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
        Method::Initialize => {
            let params: InitializeParams = parse_params(request)?;
            params.validate()?;
            to_value(&InitializeResult {
                protocol_version: PROTOCOL_VERSION,
                server_name: "rucher".to_owned(),
                server_version: env!("CARGO_PKG_VERSION").to_owned(),
            })
        }
        Method::ProviderList => {
            check_scopes(scopes, Scopes::READ)?;
            to_value(&ProviderListResult {
                providers: state.registry.list(),
            })
        }
        Method::AgentList => {
            check_scopes(scopes, Scopes::READ)?;
            to_value(&rucher_protocol::AgentListResult {
                agents: state.registry.agents().list(),
            })
        }
        Method::ProviderModels => {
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
        Method::ProjectList => {
            check_scopes(scopes, Scopes::READ)?;
            let projects = state.store.list_projects().await.map_err(store_error)?;
            to_value(&ProjectListResult { projects })
        }
        Method::ProjectAdd => {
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
                        .ok_or_else(|| {
                            store_error(StoreError::ProjectAlreadyExists(project.path))
                        })?;
                    to_value(&existing)
                }
                Err(err) => Err(store_error(err)),
            }
        }
        Method::ThreadCreate => {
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
            let catalog = match provider.list_models(Path::new(&project.path)).await {
                Ok(models) if !models.is_empty() => Some(models),
                Ok(_) => None,
                Err(err) => {
                    tracing::warn!(
                        provider = %params.provider_id,
                        error = %err,
                        "catalogue modèles indisponible pour thread.create"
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
        Method::ThreadList => {
            check_scopes(scopes, Scopes::READ)?;
            let params =
                optional_params::<ThreadListParams>(request)?.unwrap_or(ThreadListParams {
                    project_id: None,
                    include_archived: false,
                });
            let mut threads: Vec<ThreadSummary> = state
                .store
                .list_threads(params.include_archived)
                .await
                .map_err(store_error)?
                .into_iter()
                .filter(|summary| {
                    params
                        .project_id
                        .is_none_or(|project_id| summary.project_id == project_id)
                })
                .collect();
            threads.sort_by_key(|summary| std::cmp::Reverse(summary.updated_at));
            to_value(&ThreadListResult { threads })
        }
        Method::ThreadGet => {
            check_scopes(scopes, Scopes::READ)?;
            let params: ThreadGetParams = parse_params(request)?;
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail)
        }
        Method::ThreadSend => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadSendParams = parse_params(request)?;
            crate::attachments::validate_image_attachments(&state.store, &params.attachments)
                .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            let detail = thread_detail(state, params.thread_id).await?;
            let project = project_for_thread(state, &detail).await?;
            ensure_project_directory(&project)?;
            // Auto-titre : le premier message utilisateur nomme un thread
            // encore au titre par défaut (un titre explicite ou un second
            // message ne le modifient jamais). Échec non bloquant.
            let needs_title = detail.summary.title.trim() == rucher_protocol::DEFAULT_THREAD_TITLE
                && !detail
                    .messages
                    .iter()
                    .any(|message| message.role == MessageRole::User)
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
        Method::ThreadStop => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadStopParams = parse_params(request)?;
            state
                .orchestrator
                .stop(params.thread_id)
                .await
                .map_err(orchestrator_error)?;
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail.summary)
        }
        Method::ThreadRollback => {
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
        Method::ThreadArchive => {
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
        Method::ThreadUpdate => {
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
                .update_thread_with_agent(
                    params.thread_id,
                    params.title,
                    params.provider_id,
                    params.model_id,
                    model_variant,
                    params.runtime_mode,
                    agent_id,
                )
                .await
                .map_err(orchestrator_error)?;
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail)
        }
        Method::ThreadUnarchive => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadUnarchiveParams = parse_params(request)?;
            state
                .orchestrator
                .unarchive_thread(params.thread_id)
                .await
                .map_err(orchestrator_error)?;
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail.summary)
        }
        Method::ThreadOrganize => {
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
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail.summary)
        }
        Method::ThreadQueueList => {
            check_scopes(scopes, Scopes::READ)?;
            let params: ThreadQueueParams = parse_params(request)?;
            to_value(&queue_result(state, params.thread_id).await?)
        }
        Method::ThreadQueueEdit => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadQueueEditParams = parse_params(request)?;
            state
                .orchestrator
                .edit_queued_turn(params.thread_id, params.run_id, params.content)
                .await
                .map_err(orchestrator_error)?;
            to_value(&queue_result(state, params.thread_id).await?)
        }
        Method::ThreadQueueRemove => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadQueueRunParams = parse_params(request)?;
            state
                .orchestrator
                .remove_queued_turn(params.thread_id, params.run_id)
                .await
                .map_err(orchestrator_error)?;
            to_value(&queue_result(state, params.thread_id).await?)
        }
        Method::ThreadQueuePromote => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadQueueRunParams = parse_params(request)?;
            state
                .orchestrator
                .promote_queued_turn(params.thread_id, params.run_id)
                .await
                .map_err(orchestrator_error)?;
            to_value(&queue_result(state, params.thread_id).await?)
        }
        _ => Err(protocol_error(
            ErrorCode::InvalidRequest,
            "méthode non routée",
        )),
    }
}
