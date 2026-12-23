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

## [Unreleased] — TUI parité cœur (protocole v2)

- Protocole JSON-RPC v2 : `thread.update`, `thread.organize`, `thread.unarchive`, `thread.fork`,
  `thread.rewind`, `thread.search`, `thread.queue.*`, `thread.commits`, `thread.checkpointDiff`,
  `fs.*`, `terminal.*`, `settings.*`, `agent.restartSession` ; notifications `queue.updated`,
  `terminal.output/exited`, `subagent.updated` ; champs d'organisation/usage sur les threads.
- Domaine : mise à jour de configuration, organisation, file (édition/suppression/promotion),
  rewind, fork par seed de messages, archivage/désarchivage ; migration SQLite v4 (organisation,
  file ordonnée, pièces jointes) et v5 (sous-agents).
- Serveur : diff par périmètre (non commité, tour, branche vs base, commit), commits locaux,
  diff de checkpoint, fichiers (`fs.*` avec validation stricte des chemins et conflit par hash),
  terminaux PTY serveur persistants (réponse DSR ConPTY), réglages serveur, handoff texte borné
  en cas de changement de provider, sous-agents, activité `Tool`.
- TUI refondue en modules : palette/recherche, panneaux/onglets, keybindings et thème
  configurables, transcript avec cache de rendu/recherche/scrollbar, toasts/undo, file,
  fork/rewind/rollback, commentaires de revue, fichiers (visualisation/édition), terminaux
  serveur, activité filtrable, sous-agents, paramètres, défauts de nouveau thread, multi-sélection.
- Tests : scénario d'intégration RPC « parité cœur », tests fichiers/sécurité, VCS diff/commits,
  round-trip protocole v2, TUI snapshots/layouts.
