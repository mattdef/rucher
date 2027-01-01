use super::*;

pub(super) fn handles(method: &Method) -> bool {
    matches!(
        method,
        Method::ThreadFork
            | Method::ThreadRewind
            | Method::ThreadSearch
            | Method::ThreadCommits
            | Method::ThreadCheckpointDiff
            | Method::FsList
            | Method::FsRead
            | Method::FsWrite
            | Method::TerminalList
            | Method::TerminalCreate
            | Method::TerminalInput
            | Method::TerminalResize
            | Method::TerminalClose
            | Method::SettingsGet
            | Method::SettingsUpdate
            | Method::AgentRestartSession
            | Method::PermissionRespond
            | Method::ThreadDiff
            | Method::ThreadCommit
            | Method::ThreadPush
            | Method::ThreadPr
            | Method::ActivityList
            | Method::ThreadExport
            | Method::FsMkdir
            | Method::FsRename
            | Method::FsMove
            | Method::FsDelete
            | Method::FsSearch
            | Method::AttachmentUpload
    )
}

/// Plafond d'entrées de `fs.list` : 500 par défaut, borné à `1..=5000`
/// quand le client demande une autre limite.
fn fs_list_limit(limit: Option<u32>) -> usize {
    limit.unwrap_or(500).clamp(1, 5_000) as usize
}

/// Plafond serveur de `activity.list` : 500 par défaut, borné à `1..=1000`
/// quand le client demande une autre limite.
fn activity_list_limit(limit: Option<u32>) -> u32 {
    limit.unwrap_or(500).clamp(1, 1_000)
}

pub(super) async fn dispatch(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    match &request.method {
        Method::ThreadFork => handle_thread_fork(state, scopes, request).await,
        Method::ThreadRewind => handle_thread_rewind(state, scopes, request).await,
        Method::ThreadSearch => handle_thread_search(state, scopes, request).await,
        Method::ThreadCommits => handle_thread_commits(state, scopes, request).await,
        Method::ThreadCheckpointDiff => handle_thread_checkpoint_diff(state, scopes, request).await,
        Method::FsList => handle_fs_list(state, scopes, request).await,
        Method::FsRead => handle_fs_read(state, scopes, request).await,
        Method::FsWrite => handle_fs_write(state, scopes, request).await,
        Method::TerminalList => handle_terminal_list(state, scopes, request).await,
        Method::TerminalCreate => handle_terminal_create(state, scopes, request).await,
        Method::TerminalInput => handle_terminal_input(state, scopes, request).await,
        Method::TerminalResize => handle_terminal_resize(state, scopes, request).await,
        Method::TerminalClose => handle_terminal_close(state, scopes, request).await,
        Method::SettingsGet => handle_settings_get(state, scopes, request).await,
        Method::SettingsUpdate => handle_settings_update(state, scopes, request).await,
        Method::AgentRestartSession => handle_agent_restart_session(state, scopes, request).await,
        Method::PermissionRespond => handle_permission_respond(state, scopes, request).await,
        Method::ThreadDiff => handle_thread_diff(state, scopes, request).await,
        Method::ThreadCommit => handle_thread_commit(state, scopes, request).await,
        Method::ThreadPush => handle_thread_push(state, scopes, request).await,
        Method::ThreadPr => handle_thread_pr(state, scopes, request).await,
        Method::ThreadExport => handle_thread_export(state, scopes, request).await,
        Method::FsMkdir => handle_fs_mkdir(state, scopes, request).await,
        Method::FsRename => handle_fs_rename(state, scopes, request).await,
        Method::FsMove => handle_fs_move(state, scopes, request).await,
        Method::FsDelete => handle_fs_delete(state, scopes, request).await,
        Method::FsSearch => handle_fs_search(state, scopes, request).await,
        Method::AttachmentUpload => handle_attachment_upload(state, scopes, request).await,
        Method::ActivityList => handle_activity_list(state, scopes, request).await,
        _ => Err(protocol_error(
            ErrorCode::InvalidRequest,
            "méthode non routée",
        )),
    }
}

async fn handle_thread_fork(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadForkParams = parse_params(request)?;
    let source = thread_detail(state, params.thread_id).await?;
    ensure_no_pending_restore(&source)?;
    let project = project_for_thread(state, &source).await?;
    ensure_project_directory(&project)?;
    let cut_index = match params.from_message_id {
        Some(message_id) => source
            .messages
            .iter()
            .position(|message| message.id == message_id)
            .ok_or_else(|| protocol_error(ErrorCode::NotFound, "message de fork introuvable"))?,
        None => source.messages.len().saturating_sub(1),
    };
    let copied: Vec<rucher_protocol::Message> = source
        .messages
        .iter()
        .take(cut_index + 1)
        .map(|message| rucher_protocol::Message {
            id: rucher_protocol::MessageId::new(),
            thread_id: ThreadId::new(),
            run_id: None,
            role: message.role,
            content: message.content.clone(),
            usage: message.usage,
            attachments: message.attachments.clone(),
            created_at: message.created_at,
        })
        .collect();
    let new_thread_id = ThreadId::new();
    // Point de départ du worktree du fork : commit du dernier
    // checkpoint dont le tour est ENTIÈREMENT inclus dans la copie
    // (dernier message du run ≤ point de coupure), sinon baseline du
    // thread source, sinon HEAD. Un fork depuis le message
    // utilisateur du run N choisit donc le checkpoint N-1 (état avant
    // le run N), jamais celui du run N (état après).
    let start_commit: Option<String> = source
        .checkpoints
        .iter()
        .filter_map(|checkpoint| {
            let last_index = source
                .messages
                .iter()
                .rposition(|message| message.run_id == Some(checkpoint.run_id))?;
            (last_index <= cut_index).then(|| (last_index, checkpoint.commit.clone()))
        })
        .max_by_key(|(index, _)| *index)
        .map(|(_, commit)| commit);
    let mut start_commit = start_commit;
    // La baseline n'est résolue que si un worktree sera créé : un
    // fork sans worktree ne doit pas échouer si celui de la source
    // a disparu.
    if start_commit.is_none()
        && params.use_worktree
        && project.is_git
        && let Some(source_worktree) = source.summary.worktree.as_ref()
    {
        start_commit = state
            .vcs
            .resolve_ref(
                Path::new(&source_worktree.path),
                &rucher_vcs::Vcs::baseline_ref(params.thread_id),
            )
            .await
            .map_err(vcs_error)?;
    }
    let worktree = if params.use_worktree && project.is_git {
        let created = state
            .vcs
            .create_worktree_at(&project, new_thread_id, start_commit.as_deref())
            .await
            .map_err(vcs_error)?;
        if let Err(err) = state
            .vcs
            .capture_baseline(Path::new(&created.path), new_thread_id)
            .await
        {
            tracing::warn!(thread_id = %new_thread_id, error = %err, "fork baseline capture failed");
        }
        Some(created)
    } else {
        source
            .summary
            .worktree
            .clone()
            .filter(|_| params.use_worktree)
    };
    // Fork sans worktree d'un projet Git : baseline sur le dépôt
    // projet, pour pouvoir restaurer avant le premier tour.
    if worktree.is_none()
        && project.is_git
        && let Err(err) = state
            .vcs
            .capture_baseline(Path::new(&project.path), new_thread_id)
            .await
    {
        tracing::warn!(thread_id = %new_thread_id, error = %err, "fork baseline capture failed (fork sans worktree)");
    }
    let conversation_rollback = state
        .registry
        .get(&source.summary.provider_id)
        .map(|provider| provider.info().capabilities.conversation_rollback)
        .unwrap_or(false);
    let config = rucher_core::ThreadConfig {
        project_id: source.summary.project_id,
        title: params
            .title
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| format!("Fork — {}", source.summary.title)),
        provider_id: source.summary.provider_id.clone(),
        model_id: source.summary.model_id.clone(),
        model_variant: source.summary.model_variant.clone(),
        agent_id: source.summary.agent_id.clone(),
        runtime_mode: source.summary.runtime_mode,
        worktree,
        conversation_rollback,
    };
    if let Err(err) = state
        .orchestrator
        .create_thread_with_id(new_thread_id, config)
        .await
    {
        let _ = state
            .vcs
            .remove_worktree(&project, new_thread_id, true)
            .await;
        return Err(orchestrator_error(err));
    }
    let seeded: Vec<rucher_protocol::Message> = copied
        .into_iter()
        .map(|mut message| {
            message.thread_id = new_thread_id;
            message
        })
        .collect();
    if !seeded.is_empty()
        && let Err(err) = state
            .orchestrator
            .seed_messages(new_thread_id, seeded)
            .await
    {
        return Err(orchestrator_error(err));
    }
    let detail = thread_detail(state, new_thread_id).await?;
    to_value(&detail)
}

async fn handle_thread_rewind(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadRewindParams = parse_params(request)?;
    let detail = thread_detail(state, params.thread_id).await?;
    // Restauration de fichiers : refusée seulement sans dépôt Git
    // (projet local sans Git). Un dépôt Git sans worktree est
    // résolu sur le répertoire du projet par `thread_git_path`.
    if params.restore_files {
        thread_git_path(state, params.thread_id).await?;
    }
    // Même machine à états que `thread.rollback` : `decide` calcule
    // la frontière par position, l'exécuteur VCS unique restaure,
    // et la réponse n'arrive qu'après `RestoreCompleted`.
    let conversation_rollback = state
        .registry
        .get(&detail.summary.provider_id)
        .is_some_and(|provider| provider.info().capabilities.conversation_rollback);
    let delegates = agent_delegates(state, detail.summary.agent_id.as_deref());
    state
        .orchestrator
        .restore_to_message_wait(crate::orchestrator::RestoreToMessageWaitParams {
            thread_id: params.thread_id,
            from_message_id: params.from_message_id,
            conversation_rollback,
            agent_delegates: delegates,
            restore_files: params.restore_files,
        })
        .await
        .map_err(orchestrator_error)?;
    let detail = thread_detail(state, params.thread_id).await?;
    to_value(&detail)
}

async fn handle_thread_search(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params: ThreadSearchParams = parse_params(request)?;
    let result: ThreadSearchResult = state
        .store
        .search_threads(
            params.query,
            params.project_id,
            params.include_archived,
            params.limit,
        )
        .await
        .map_err(store_error)?;
    to_value(&result)
}

async fn handle_thread_commits(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params: ThreadCommitsParams = parse_params(request)?;
    let (_info, path) = thread_git_path(state, params.thread_id).await?;
    let commits = state
        .vcs
        .list_commits(&path, params.limit.unwrap_or(50))
        .await
        .map_err(vcs_error)?;
    to_value(&ThreadCommitsResult { commits })
}

async fn handle_thread_checkpoint_diff(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params: ThreadCheckpointDiffParams = parse_params(request)?;
    let (_info, path) = thread_git_path(state, params.thread_id).await?;
    let checkpoints = state
        .store
        .list_checkpoints(params.thread_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| {
            protocol_error(
                ErrorCode::NotFound,
                format!("thread {} introuvable", params.thread_id),
            )
        })?;
    let checkpoint = checkpoints
        .iter()
        .find(|checkpoint| checkpoint.id == params.checkpoint_id)
        .ok_or_else(|| protocol_error(ErrorCode::NotFound, "checkpoint introuvable"))?;
    let diff = state
        .vcs
        .diff_revs(&path, &checkpoint.commit, None)
        .await
        .map_err(vcs_error)?;
    to_value(&diff)
}

async fn handle_fs_list(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params: FsListParams = parse_params(request)?;
    let root = thread_workspace(state, params.thread_id).await?;
    let limit = fs_list_limit(params.limit);
    let entries = tokio::task::spawn_blocking(move || {
        fs_ops::list_entries(&root, params.path.as_deref(), limit)
    })
    .await
    .map_err(|err| blocking_join_error("fs.list", err))?
    .map_err(|err| protocol_error(ErrorCode::InvalidParams, err.to_string()))?;
    to_value(&FsListResult { entries })
}

async fn handle_fs_read(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params: FsReadParams = parse_params(request)?;
    let root = thread_workspace(state, params.thread_id).await?;
    let file =
        tokio::task::spawn_blocking(move || fs_ops::read_file(&root, &params.path, 256 * 1024))
            .await
            .map_err(|err| blocking_join_error("fs.read", err))?
            .map_err(|err| protocol_error(ErrorCode::InvalidParams, err.to_string()))?;
    to_value(&file)
}

async fn handle_fs_write(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: FsWriteParams = parse_params(request)?;
    let root = thread_workspace(state, params.thread_id).await?;
    let path = params.path.clone();
    let hash = tokio::task::spawn_blocking(move || {
        fs_ops::write_file(
            &root,
            &params.path,
            &params.content,
            params.expected_hash.as_deref(),
            1024 * 1024,
        )
    })
    .await
    .map_err(|err| blocking_join_error("fs.write", err))?
    .map_err(|err| protocol_error(ErrorCode::InvalidParams, err.to_string()))?;
    to_value(&FsWriteResult { path, hash })
}

async fn handle_terminal_list(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params: TerminalListParams = parse_params(request)?;
    to_value(&TerminalListResult {
        terminals: state.terminals.list(params.thread_id),
    })
}

async fn handle_terminal_create(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: TerminalCreateParams = parse_params(request)?;
    let root = thread_workspace(state, params.thread_id).await?;
    let terminals = state.terminals.clone();
    let orchestrator = state.orchestrator.clone();
    let info = tokio::task::spawn_blocking(move || {
        terminals.create(
            params.thread_id,
            &root,
            params.shell,
            params.cols,
            params.rows,
            orchestrator,
        )
    })
    .await
    .map_err(|err| blocking_join_error("terminal.create", err))?
    .map_err(|err| protocol_error(ErrorCode::InternalError, err))?;
    to_value(&info)
}

async fn handle_terminal_input(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: TerminalInputParams = parse_params(request)?;
    let terminals = state.terminals.clone();
    tokio::task::spawn_blocking(move || {
        terminals.input(params.thread_id, &params.terminal_id, &params.data)
    })
    .await
    .map_err(|err| blocking_join_error("terminal.input", err))?
    .map_err(|err| protocol_error(ErrorCode::NotFound, err))?;
    to_value(&TerminalOkResult { ok: true })
}

async fn handle_terminal_resize(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: TerminalResizeParams = parse_params(request)?;
    let terminals = state.terminals.clone();
    tokio::task::spawn_blocking(move || {
        terminals.resize(
            params.thread_id,
            &params.terminal_id,
            params.cols,
            params.rows,
        )
    })
    .await
    .map_err(|err| blocking_join_error("terminal.resize", err))?
    .map_err(|err| protocol_error(ErrorCode::NotFound, err))?;
    to_value(&TerminalOkResult { ok: true })
}

async fn handle_terminal_close(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: TerminalCloseParams = parse_params(request)?;
    let terminals = state.terminals.clone();
    tokio::task::spawn_blocking(move || terminals.close(params.thread_id, &params.terminal_id))
        .await
        .map_err(|err| blocking_join_error("terminal.close", err))?
        .map_err(|err| protocol_error(ErrorCode::NotFound, err))?;
    to_value(&TerminalOkResult { ok: true })
}

async fn handle_settings_get(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let _params: SettingsGetParams =
        optional_params::<SettingsGetParams>(request)?.unwrap_or_default();
    to_value(&settings_result(state).await?)
}

async fn handle_settings_update(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: SettingsUpdateParams = parse_params(request)?;
    let serialized = serde_json::to_string(&params.defaults)
        .map_err(|err| protocol_error(ErrorCode::InternalError, format!("sérialisation: {err}")))?;
    state
        .store
        .set_meta("settings.defaults".to_owned(), serialized)
        .await
        .map_err(store_error)?;
    to_value(&settings_result(state).await?)
}

async fn handle_agent_restart_session(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: AgentRestartSessionParams = parse_params(request)?;
    let _ = thread_detail(state, params.thread_id).await?;
    let key = format!("provider_session:{}", params.thread_id);
    state.store.delete_meta(key).await.map_err(store_error)?;
    to_value(&AgentRestartSessionResult { cleared: true })
}

async fn handle_permission_respond(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: PermissionRespondParams = parse_params(request)?;
    state
        .orchestrator
        .respond_permission(params.thread_id, params.permission_id, params.decision)
        .await
        .map_err(orchestrator_error)?;
    to_value(&PermissionRespondResult {
        permission_id: params.permission_id,
        decision: params.decision,
    })
}

async fn handle_thread_diff(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params: ThreadDiffParams = parse_params(request)?;
    let (_info, path) = thread_git_path(state, params.thread_id).await?;
    let diff = match params.scope {
        DiffScope::Uncommitted => state.vcs.diff(&path).await.map_err(vcs_error)?,
        DiffScope::Turn => {
            let checkpoints = state
                .store
                .list_checkpoints(params.thread_id)
                .await
                .map_err(store_error)?
                .ok_or_else(|| {
                    protocol_error(
                        ErrorCode::NotFound,
                        format!("thread {} introuvable", params.thread_id),
                    )
                })?;
            let checkpoint = match params.run_id {
                Some(run_id) => checkpoints
                    .iter()
                    .find(|checkpoint| checkpoint.run_id == run_id)
                    .cloned(),
                None => checkpoints.last().cloned(),
            };
            let Some(checkpoint) = checkpoint else {
                return Err(protocol_error(
                    ErrorCode::InvalidState,
                    "aucun checkpoint pour ce tour",
                ));
            };
            let previous = checkpoints
                .iter()
                .position(|item| item.id == checkpoint.id)
                .and_then(|index| index.checked_sub(1))
                .and_then(|index| checkpoints.get(index));
            if let Some(previous) = previous {
                state
                    .vcs
                    .diff_revs(&path, &previous.commit, Some(&checkpoint.commit))
                    .await
                    .map_err(vcs_error)?
            } else {
                state
                    .vcs
                    .diff_commit(&path, &checkpoint.commit)
                    .await
                    .map_err(vcs_error)?
            }
        }
        DiffScope::Branch => state
            .vcs
            .diff_against_base(&path, params.base.as_deref())
            .await
            .map_err(vcs_error)?,
        DiffScope::Commit => {
            let commit = params.commit.as_deref().ok_or_else(|| {
                protocol_error(ErrorCode::InvalidParams, "hash de commit manquant")
            })?;
            state
                .vcs
                .diff_commit(&path, commit)
                .await
                .map_err(vcs_error)?
        }
    };
    to_value(&diff)
}

async fn handle_thread_commit(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadCommitParams = parse_params(request)?;
    let message = params.message.trim();
    if message.is_empty() {
        return Err(protocol_error(ErrorCode::InvalidParams, "message vide"));
    }
    let (_info, path) = thread_git_path(state, params.thread_id).await?;
    let result: ThreadCommitResult = state
        .vcs
        .commit_all(&path, message)
        .await
        .map_err(vcs_error)?;
    to_value(&result)
}

async fn handle_thread_push(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadPushParams = parse_params(request)?;
    let (_info, path) = thread_git_path(state, params.thread_id).await?;
    let result = state.vcs.push(&path).await.map_err(vcs_error)?;
    to_value(&result)
}

async fn handle_thread_pr(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: ThreadPrParams = parse_params(request)?;
    let (_info, path) = thread_git_path(state, params.thread_id).await?;
    let result = state
        .vcs
        .create_pr(
            &path,
            params.title.as_deref(),
            params.body.as_deref(),
            params.draft,
        )
        .await
        .map_err(vcs_error)?;
    to_value(&result)
}

async fn handle_thread_export(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params: ThreadExportParams = parse_params(request)?;
    let detail = thread_detail(state, params.thread_id).await?;
    let project = state
        .store
        .get_project(detail.summary.project_id)
        .await
        .map_err(store_error)?;
    let activity = state
        .store
        .list_activity(Some(params.thread_id), None)
        .await
        .map_err(store_error)?;
    let result = crate::export::export_thread(&detail, project.as_ref(), &activity, params.format);
    to_value(&result)
}

async fn handle_fs_mkdir(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: FsMkdirParams = parse_params(request)?;
    let root = thread_workspace(state, params.thread_id).await?;
    let path = tokio::task::spawn_blocking(move || fs_ops::create_dir(&root, &params.path))
        .await
        .map_err(|err| blocking_join_error("fs.mkdir", err))?
        .map_err(|err| protocol_error(ErrorCode::InvalidParams, err.to_string()))?;
    to_value(&FsMkdirResult { path })
}

async fn handle_fs_rename(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: FsRenameParams = parse_params(request)?;
    let root = thread_workspace(state, params.thread_id).await?;
    let (from, to) = tokio::task::spawn_blocking(move || {
        fs_ops::rename_entry(&root, &params.path, &params.new_path)
    })
    .await
    .map_err(|err| blocking_join_error("fs.rename", err))?
    .map_err(|err| protocol_error(ErrorCode::InvalidParams, err.to_string()))?;
    to_value(&FsRenameResult { from, to })
}

async fn handle_fs_move(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: FsMoveParams = parse_params(request)?;
    let root = thread_workspace(state, params.thread_id).await?;
    let (from, to) =
        tokio::task::spawn_blocking(move || fs_ops::move_entry(&root, &params.from, &params.to))
            .await
            .map_err(|err| blocking_join_error("fs.move", err))?
            .map_err(|err| protocol_error(ErrorCode::InvalidParams, err.to_string()))?;
    to_value(&FsMoveResult { from, to })
}

async fn handle_fs_delete(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: FsDeleteParams = parse_params(request)?;
    let root = thread_workspace(state, params.thread_id).await?;
    let path = tokio::task::spawn_blocking(move || {
        fs_ops::delete_entry(&root, &params.path, params.recursive)
    })
    .await
    .map_err(|err| blocking_join_error("fs.delete", err))?
    .map_err(|err| protocol_error(ErrorCode::InvalidParams, err.to_string()))?;
    to_value(&FsDeleteResult { path })
}

async fn handle_fs_search(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params: FsSearchParams = parse_params(request)?;
    let root = thread_workspace(state, params.thread_id).await?;
    let result = tokio::task::spawn_blocking(move || {
        fs_ops::search_files(fs_ops::SearchFilesParams {
            root: &root,
            query: &params.query,
            path: params.path.as_deref(),
            case_sensitive: params.case_sensitive,
            regex: params.regex,
            max_results: params.max_results.unwrap_or(200) as usize,
        })
    })
    .await
    .map_err(|err| blocking_join_error("fs.search", err))?
    .map_err(|err| protocol_error(ErrorCode::InvalidParams, err.to_string()))?;
    to_value(&result)
}

async fn handle_attachment_upload(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::OPERATE)?;
    let params: AttachmentUploadParams = parse_params(request)?;
    // Base64 + SHA-256 + écriture disque : hors du runtime async.
    let store = state.store.clone();
    let data = params.data;
    let label = params.label;
    let result = tokio::task::spawn_blocking(move || {
        crate::attachments::store_base64_image(&store, &data, label)
    })
    .await
    .map_err(|err| blocking_join_error("attachment.upload", err))?
    .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
    to_value(&result)
}

async fn handle_activity_list(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    check_scopes(scopes, Scopes::READ)?;
    let params = optional_params::<ActivityListParams>(request)?.unwrap_or_default();
    let limit = activity_list_limit(params.limit);
    let entries = state
        .store
        .list_activity(params.thread_id, Some(limit))
        .await
        .map_err(store_error)?;
    to_value(&ActivityListResult { entries })
}

#[cfg(test)]
mod tests {
    use super::{activity_list_limit, fs_list_limit};

    #[test]
    fn activity_list_limit_defaults_to_500_and_is_bounded() {
        assert_eq!(activity_list_limit(None), 500);
        assert_eq!(activity_list_limit(Some(0)), 1);
        assert_eq!(activity_list_limit(Some(42)), 42);
        assert_eq!(activity_list_limit(Some(1_000)), 1_000);
        assert_eq!(activity_list_limit(Some(u32::MAX)), 1_000);
    }

    #[test]
    fn fs_list_limit_defaults_to_500_and_is_bounded() {
        assert_eq!(fs_list_limit(None), 500);
        assert_eq!(fs_list_limit(Some(0)), 1);
        assert_eq!(fs_list_limit(Some(42)), 42);
        assert_eq!(fs_list_limit(Some(5000)), 5000);
        assert_eq!(fs_list_limit(Some(u32::MAX)), 5000);
    }
}
