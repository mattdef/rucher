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

## 0.2.0 — 2026-12-25 — TUI parité cœur (protocole v2)

- Maintenabilité : découpage des gros modules en sous-modules (`tui/effects`, `tui/render`,
  `server/http`, `store/projections`), suppression des `unwrap` restants des chemins TUI
  (`params_value` + `NonZeroU16`), README allégé (détails déplacés dans `docs/tui.md` et
  `docs/status.md`), plan synchronisé sur le protocole v2, version du workspace passée à
  `0.2.0`.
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
- Transcript TUI chronologique (messages, runs en streaming et messages en file au bon
  endroit), appels d'outils et réflexion masqués par défaut et affichables à la demande
  (`F9`/`F10`, palette, `/tools` et `/thinking`).
- ACP : les notifications `session/update` de replay émises par `session/load` (OpenCode,
  Vibe) sont ignorées au démarrage de session ; un nouveau tour n'accumule plus les
  anciennes réponses de l'historique dans sa réponse.
- Tests : scénario d'intégration RPC « parité cœur », tests fichiers/sécurité, VCS diff/commits,
  round-trip protocole v2, TUI snapshots/layouts.
- Expérience/diffusion : streaming TUI bufferisé au tick (120 ms) + cache Markdown du
  message en cours, ouverture externe d'un fichier depuis le panneau Fichiers (`o`),
  `rucher doctor` enrichi (auth Codex/Vibe/OpenCode, sonde sandbox Windows Codex,
  détection des agents non configurés, suggestions), sous-commande `rucher completions`,
  workflow de release multi-plateformes (archives `.tgz`/`.zip` + complétions) et
  métadonnées `cargo binstall`.
- Fiabilité/sécurité : verrous `Mutex` récupérés en cas de poison (serveur + providers),
  suppression des `unwrap`/`expect`/`unreachable!` des chemins de requête, erreurs RNG
  propagées proprement, `server.json` et `tokens.json` protégés par DACL Windows
  (`D:P(A;;FA;;;OW)(A;;FA;;;SY)`) en plus du mode `0600` Unix, CI alignée sur la toolchain
  épinglée + job `cargo audit`, macOS retiré de la matrice, script de smoke providers réels,
  tests de propriétés déterministes (`decide()` et enveloppes JSON-RPC) + fuzz léger WS.
- Providers : stderr des process providers remonté en temps réel dans l'activité
  (`ActivityKind::ProviderStderr`, plafond par run) ; sous-agents réels ACP
  (`subagent_update`, sessions enfants OpenCode) et Codex (`collabAgentToolCall`,
  `subAgentActivity`) avec passage `completed` en fin de tour ; Codex : rollback
  conversationnel natif via `thread/revert` et échec explicite en mode `Auto` si
  `windowsSandbox/readiness` n'est pas prêt ; Vibe : reprise `session/load` avec repli
  `session/new` si la session n'existe pas, catalogue robuste aux options vides et
  mapping des nouveaux modes.
