# Changelog

## 0.1.0

- Workspace Rust `rucher` : protocole JSON-RPC 2.0 versionné, domaine pur event-sourced, store SQLite (WAL, projections, outbox à deux voies, rétention du journal, récupération au redémarrage).
- Orchestrateur acteur et workers d'effets (`provider` / `vcs`).
- Providers par capacités : `fake` scriptable, adaptateur ACP sur stdio, adaptateur Codex app-server, supervision des process (Job Objects Windows, groupes de process Unix, stderr borné).
- Git : worktrees par thread, diff/commit/push/PR, checkpoints sur refs cachées `refs/rucher/checkpoints/...`, rollback des fichiers suivis.
- Serveur HTTP/WebSocket axum : santé, pairing à usage unique, jetons hachés, scopes, RPC complet.
- Client Rust asynchrone (notifications continues, reconnexion) et CLI `rucher serve|pair|attach|doctor`.
- TUI ratatui : threads, streaming texte/réflexion, composer multi-ligne, permissions, diff, activité, commit/push/PR, aide, nouveau thread (modèle et variant dynamiques pour OpenCode, Mistral Vibe et Codex via `provider.models`).
- Licence MIT.
