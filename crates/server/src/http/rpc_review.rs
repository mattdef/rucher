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

pub(super) async fn dispatch(
    state: &Arc<AppState>,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    match &request.method {
        Method::ThreadFork => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadForkParams = parse_params(request)?;
            let source = thread_detail(state, params.thread_id).await?;
            let project = project_for_thread(state, &source).await?;
            ensure_project_directory(&project)?;
            let cut_index = match params.from_message_id {
                Some(message_id) => source
                    .messages
                    .iter()
                    .position(|message| message.id == message_id)
                    .ok_or_else(|| {
                        protocol_error(ErrorCode::NotFound, "message de fork introuvable")
                    })?,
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
            let worktree = if params.use_worktree && project.is_git {
                Some(
                    state
                        .vcs
                        .create_worktree(&project, new_thread_id)
                        .await
                        .map_err(vcs_error)?,
                )
            } else {
                source
                    .summary
                    .worktree
                    .clone()
                    .filter(|_| params.use_worktree)
            };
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
        Method::ThreadRewind => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadRewindParams = parse_params(request)?;
            let detail = thread_detail(state, params.thread_id).await?;
            let target = detail
                .messages
                .iter()
                .find(|message| message.id == params.from_message_id)
                .ok_or_else(|| protocol_error(ErrorCode::NotFound, "message introuvable"))?;
            // 1) Validation pure, avant toute mutation (provider ou
            //    filesystem) : miroir de `decide::rewind_thread` (thread
            //    actif et au repos ; le message cible est déjà résolu).
            ensure_thread_idle(&detail)?;
            // Résolution du checkpoint à restaurer (lecture seule).
            let restore_target: Option<(PathBuf, String)> = if params.restore_files {
                let worktree = detail.summary.worktree.as_ref().ok_or_else(|| {
                    protocol_error(ErrorCode::InvalidState, "thread sans worktree Git")
                })?;
                let checkpoint = detail
                    .checkpoints
                    .iter()
                    .filter(|checkpoint| checkpoint.created_at <= target.created_at)
                    .max_by_key(|checkpoint| checkpoint.created_at)
                    .ok_or_else(|| {
                        protocol_error(
                            ErrorCode::InvalidState,
                            "aucun checkpoint antérieur au message",
                        )
                    })?;
                Some((PathBuf::from(&worktree.path), checkpoint.commit.clone()))
            } else {
                None
            };
            // 2) Rollback conversationnel provider AVANT la restauration des
            //    fichiers (même ordre que `VcsExecutor::rollback`) : son
            //    échec ne doit pas laisser les fichiers déjà restaurés.
            // Un thread piloté par un agent délégant n'a pas de rollback
            // conversationnel natif (plusieurs tours provider par run) : il
            // passe par la reconstruction de contexte (handoff) ci-dessous.
            let native_rollback = state
                .registry
                .get(&detail.summary.provider_id)
                .is_some_and(|provider| provider.info().capabilities.conversation_rollback)
                && !agent_delegates(state, detail.summary.agent_id.as_deref());
            if let Some(provider) = state.registry.get(&detail.summary.provider_id)
                && native_rollback
            {
                let cutoff = target
                    .run_id
                    .and_then(|run_id| {
                        detail
                            .runs
                            .iter()
                            .find(|run| run.id == run_id)
                            .map(|run| run.created_at)
                    })
                    .unwrap_or(target.created_at);
                let turns = detail
                    .runs
                    .iter()
                    .filter(|run| run.created_at >= cutoff && run.started_at.is_some())
                    .count();
                if turns > 0 {
                    let resume_id = crate::provider_runtime::stored_resume_id(
                        &state.store,
                        params.thread_id,
                        &detail.summary.provider_id,
                    )
                    .await;
                    provider
                        .rollback_conversation(params.thread_id, resume_id, turns)
                        .await
                        .map_err(|err| protocol_error(ErrorCode::ProviderError, err.to_string()))?;
                }
            }
            // 3) Restauration des fichiers, une fois le provider validé.
            if let Some((path, commit)) = &restore_target {
                state
                    .vcs
                    .restore_checkpoint(path, commit)
                    .await
                    .map_err(vcs_error)?;
            }
            // 4) Commit de domaine (revalidation par l'acteur).
            state
                .orchestrator
                .rewind_thread(
                    params.thread_id,
                    params.from_message_id,
                    params.restore_files,
                )
                .await
                .map_err(orchestrator_error)?;
            if !native_rollback {
                // Pas de rewind natif côté provider (ex. ACP) : la prochaine session
                // repart d'une conversation vierge et reçoit le contexte borné des
                // messages restants (handoff) au lieu de recharger l'ancienne session.
                let key = format!("provider_session:{}", params.thread_id);
                state.store.delete_meta(key).await.map_err(store_error)?;
            }
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail)
        }
        Method::ThreadSearch => {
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
        Method::ThreadCommits => {
            check_scopes(scopes, Scopes::READ)?;
            let params: ThreadCommitsParams = parse_params(request)?;
            let (_detail, path) = thread_worktree(state, params.thread_id).await?;
            let commits = state
                .vcs
                .list_commits(&path, params.limit.unwrap_or(50))
                .await
                .map_err(vcs_error)?;
            to_value(&ThreadCommitsResult { commits })
        }
        Method::ThreadCheckpointDiff => {
            check_scopes(scopes, Scopes::READ)?;
            let params: ThreadCheckpointDiffParams = parse_params(request)?;
            let (detail, path) = thread_worktree(state, params.thread_id).await?;
            let checkpoint = detail
                .checkpoints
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
        Method::FsList => {
            check_scopes(scopes, Scopes::READ)?;
            let params: FsListParams = parse_params(request)?;
            let root = thread_workspace(state, params.thread_id).await?;
            let entries = tokio::task::spawn_blocking(move || {
                fs_ops::list_entries(&root, params.path.as_deref(), 500)
            })
            .await
            .map_err(|err| blocking_join_error("fs.list", err))?
            .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            to_value(&FsListResult { entries })
        }
        Method::FsRead => {
            check_scopes(scopes, Scopes::READ)?;
            let params: FsReadParams = parse_params(request)?;
            let root = thread_workspace(state, params.thread_id).await?;
            let file = tokio::task::spawn_blocking(move || {
                fs_ops::read_file(&root, &params.path, 256 * 1024)
            })
            .await
            .map_err(|err| blocking_join_error("fs.read", err))?
            .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            to_value(&file)
        }
        Method::FsWrite => {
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
            .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            to_value(&FsWriteResult { path, hash })
        }
        Method::TerminalList => {
            check_scopes(scopes, Scopes::READ)?;
            let params: TerminalListParams = parse_params(request)?;
            to_value(&TerminalListResult {
                terminals: state.terminals.list(params.thread_id),
            })
        }
        Method::TerminalCreate => {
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
        Method::TerminalInput => {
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
        Method::TerminalResize => {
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
        Method::TerminalClose => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: TerminalCloseParams = parse_params(request)?;
            let terminals = state.terminals.clone();
            tokio::task::spawn_blocking(move || {
                terminals.close(params.thread_id, &params.terminal_id)
            })
            .await
            .map_err(|err| blocking_join_error("terminal.close", err))?
            .map_err(|err| protocol_error(ErrorCode::NotFound, err))?;
            to_value(&TerminalOkResult { ok: true })
        }
        Method::SettingsGet => {
            check_scopes(scopes, Scopes::READ)?;
            let _params: SettingsGetParams =
                optional_params::<SettingsGetParams>(request)?.unwrap_or_default();
            to_value(&settings_result(state).await?)
        }
        Method::SettingsUpdate => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: SettingsUpdateParams = parse_params(request)?;
            let serialized = serde_json::to_string(&params.defaults).map_err(|err| {
                protocol_error(ErrorCode::InternalError, format!("sérialisation: {err}"))
            })?;
            state
                .store
                .set_meta("settings.defaults".to_owned(), serialized)
                .await
                .map_err(store_error)?;
            to_value(&settings_result(state).await?)
        }
        Method::AgentRestartSession => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: AgentRestartSessionParams = parse_params(request)?;
            let _ = thread_detail(state, params.thread_id).await?;
            let key = format!("provider_session:{}", params.thread_id);
            state.store.delete_meta(key).await.map_err(store_error)?;
            to_value(&AgentRestartSessionResult { cleared: true })
        }
        Method::PermissionRespond => {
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
        Method::ThreadDiff => {
            check_scopes(scopes, Scopes::READ)?;
            let params: ThreadDiffParams = parse_params(request)?;
            let (detail, path) = thread_worktree(state, params.thread_id).await?;
            let diff = match params.scope {
                DiffScope::Uncommitted => state.vcs.diff(&path).await.map_err(vcs_error)?,
                DiffScope::Turn => {
                    let checkpoint = match params.run_id {
                        Some(run_id) => detail
                            .checkpoints
                            .iter()
                            .find(|checkpoint| checkpoint.run_id == run_id)
                            .cloned(),
                        None => detail.checkpoints.last().cloned(),
                    };
                    let Some(checkpoint) = checkpoint else {
                        return Err(protocol_error(
                            ErrorCode::InvalidState,
                            "aucun checkpoint pour ce tour",
                        ));
                    };
                    let previous = detail
                        .checkpoints
                        .iter()
                        .position(|item| item.id == checkpoint.id)
                        .and_then(|index| index.checked_sub(1))
                        .and_then(|index| detail.checkpoints.get(index));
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
        Method::ThreadCommit => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadCommitParams = parse_params(request)?;
            let message = params.message.trim();
            if message.is_empty() {
                return Err(protocol_error(ErrorCode::InvalidParams, "message vide"));
            }
            let (_detail, path) = thread_worktree(state, params.thread_id).await?;
            let result: ThreadCommitResult = state
                .vcs
                .commit_all(&path, message)
                .await
                .map_err(vcs_error)?;
            to_value(&result)
        }
        Method::ThreadPush => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadPushParams = parse_params(request)?;
            let (_detail, path) = thread_worktree(state, params.thread_id).await?;
            let result = state.vcs.push(&path).await.map_err(vcs_error)?;
            to_value(&result)
        }
        Method::ThreadPr => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadPrParams = parse_params(request)?;
            let (_detail, path) = thread_worktree(state, params.thread_id).await?;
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
        Method::ThreadExport => {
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
            let result =
                crate::export::export_thread(&detail, project.as_ref(), &activity, params.format);
            to_value(&result)
        }
        Method::FsMkdir => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: FsMkdirParams = parse_params(request)?;
            let root = thread_workspace(state, params.thread_id).await?;
            let path = tokio::task::spawn_blocking(move || fs_ops::create_dir(&root, &params.path))
                .await
                .map_err(|err| blocking_join_error("fs.mkdir", err))?
                .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            to_value(&FsMkdirResult { path })
        }
        Method::FsRename => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: FsRenameParams = parse_params(request)?;
            let root = thread_workspace(state, params.thread_id).await?;
            let (from, to) = tokio::task::spawn_blocking(move || {
                fs_ops::rename_entry(&root, &params.path, &params.new_path)
            })
            .await
            .map_err(|err| blocking_join_error("fs.rename", err))?
            .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            to_value(&FsRenameResult { from, to })
        }
        Method::FsMove => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: FsMoveParams = parse_params(request)?;
            let root = thread_workspace(state, params.thread_id).await?;
            let (from, to) = tokio::task::spawn_blocking(move || {
                fs_ops::move_entry(&root, &params.from, &params.to)
            })
            .await
            .map_err(|err| blocking_join_error("fs.move", err))?
            .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            to_value(&FsMoveResult { from, to })
        }
        Method::FsDelete => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: FsDeleteParams = parse_params(request)?;
            let root = thread_workspace(state, params.thread_id).await?;
            let path = tokio::task::spawn_blocking(move || {
                fs_ops::delete_entry(&root, &params.path, params.recursive)
            })
            .await
            .map_err(|err| blocking_join_error("fs.delete", err))?
            .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            to_value(&FsDeleteResult { path })
        }
        Method::FsSearch => {
            check_scopes(scopes, Scopes::READ)?;
            let params: FsSearchParams = parse_params(request)?;
            let root = thread_workspace(state, params.thread_id).await?;
            let result = tokio::task::spawn_blocking(move || {
                fs_ops::search_files(
                    &root,
                    &params.query,
                    params.path.as_deref(),
                    params.case_sensitive,
                    params.regex,
                    params.max_results.unwrap_or(200) as usize,
                )
            })
            .await
            .map_err(|err| blocking_join_error("fs.search", err))?
            .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            to_value(&result)
        }
        Method::AttachmentUpload => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: AttachmentUploadParams = parse_params(request)?;
            let result =
                crate::attachments::store_base64_image(&state.store, &params.data, params.label)
                    .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            to_value(&result)
        }
        Method::ActivityList => {
            check_scopes(scopes, Scopes::READ)?;
            let params = optional_params::<ActivityListParams>(request)?.unwrap_or_default();
            let entries = state
                .store
                .list_activity(params.thread_id, params.limit)
                .await
                .map_err(store_error)?;
            to_value(&ActivityListResult { entries })
        }
        _ => Err(protocol_error(
            ErrorCode::InvalidRequest,
            "méthode non routée",
        )),
    }
}
