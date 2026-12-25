# État, validation des providers et limites connues

Ce document rassemble l'état détaillé et les résultats de validation réels, déplacés
du README pour le garder lisible.

## Fonctionnalités

- Projets Git (worktree par thread optionnel, checkpoints/rollback, diff, commit, push, PR)
  et répertoires locaux sans Git (`isGit=false`, worktree/diff/commit/push/PR désactivés
  explicitement, migration SQLite v2).
- Terminal PTY serveur (`terminal.*`, panneau Terminal) avec `portable-pty`/`vt100`,
  redimensionnement dynamique, rendu cellules/couleurs et arrêt de l'arbre de processus
  (Job Objects Windows / groupe de process Unix) ; test automatisé des descendants tués.
- `rucher` sans sous-commande démarre serveur + TUI dans le même process ; `attach --pair`
  mémorise le jeton dans `~/.rucher/tokens.json` (0600 Unix, DACL propriétaire + SYSTEM
  sur Windows).
- Reprise provider : identifiant de conversation (fake/ACP/Codex) persisté par thread dans
  `meta`, repassé en `resume_id` au run suivant ; si `session/load` échoue côté ACP
  (session disparue ou non matérialisée, ex. Vibe avant le premier message), repli sur
  `session/new` au lieu de bloquer le thread. Rollback conversationnel : Codex natif via
  `thread/revert` (nombre de tours calculé depuis checkpoint/messages) ; ACP sans rewind
  natif (`conversation_rollback = false`) : `thread.rewind` reste disponible et invalide
  la session provider, la suivante repart vierge avec le contexte borné des messages
  restants (handoff).
- Archivage RPC `thread.archive`, purge des vieux checkpoints (10/thread) et des effets
  outbox terminés ; stderr provider remonté dans l'activité (`ActivityKind::ProviderStderr`,
  plafonné à 100 lignes/run, en plus de l'anneau borné de 200 lignes).
- CI : `ubuntu-latest` et `windows-latest` (fmt, clippy `-D warnings`, tests, build release)
  sur la toolchain épinglée lue depuis `rust-toolchain.toml` ; jobs `cargo audit`,
  `cargo deny check` (licences/bans/sources/avis, `deny.toml`) et couverture informative
  (`cargo llvm-cov`, résumé + LCOV en artefact) ;
  `macos-latest` retiré de la matrice (jobs annulés par l'infrastructure, aucune couverture
  réelle) — support macOS best-effort non testé en CI. Job manuel `workflow_dispatch`
  (`RUCHER_REAL_PROVIDERS=1`, runner self-hosted) exécutant `scripts/real-provider-smoke.sh`.
- Distribution : workflow `release.yml` sur tag `v*` (ou dispatch manuel) produisant des
  archives `rucher-<version>-<target>.tgz` / `.zip` pour Linux x64, Windows x64, macOS
  arm64/x64, avec binaire, `completions/` (bash, zsh, fish, powershell, elvish), README et
  LICENSE ; `SHA256SUMS` (vérifié en CI) et bundle
  `rucher-<version>-packaging.tar.gz` avec manifestes Homebrew, Scoop, winget et AUR
  générés par `scripts/render-package-manifests.sh` (publication vers les index externes
  manuelle, voir `docs/ops.md`) ; métadonnées `[package.metadata.binstall]` pour
  `cargo binstall --manifest-path apps/rucher/Cargo.toml rucher` et sous-commande
  `rucher completions <shell>`.
- Exploitation : `rucher serve` journalise via `tracing` (stderr par défaut, `--log-file`
  avec rotation quotidienne UTC et 14 fichiers conservés, `--log-level` /
  `RUCHER_LOG` / `RUCHER_LOG_FILE`), arrêt gracieux SIGINT + SIGTERM (Unix) ; modèles
  systemd (`packaging/systemd/rucher.service`) et tâche planifiée Windows
  (`packaging/windows/install-rucher-task.ps1`) ; documentation service, accès distant
  (SSH/reverse proxy TLS) et export de diagnostic (`rucher doctor --json`) dans
  `docs/ops.md`.
- Onboarding : `rucher doctor` vérifie outils (`git`/`gh`), config TOML, providers
  disponibles, authentification (clé `MISTRAL_API_KEY` dans l'env ou `~/.vibe/.env`,
  `~/.codex/auth.json`, `opencode auth list`), sonde `windowsSandbox/readiness` du Codex
  sur Windows, détecte les agents installés non configurés, et affiche une section
  « Suggestions » actionnable. `rucher doctor --json` expose le même rapport structuré
  (scripting). `rucher setup [--dry-run] [--force]` détecte les agents installés et écrit
  `config.toml` (sans écraser sans `--force`, écriture atomique), puis affiche les étapes
  d'auth/sandbox restantes.
- UX streaming : deltas `run.delta` bufferisés par run et appliqués au tick (120 ms) ;
  cache de rendu Markdown par run pour le message en cours.
- UX TUI : aide contextuelle `?` selon le focus/panneau courant (touches effectives de
  `keybindings.toml`) ; rechargement à chaud de `theme.toml` et `keybindings.toml`
  (surveillance des mtimes, au plus une vérification par seconde, toast de confirmation).
- Performance : benchmarks `criterion` dans `crates/core/benches/decide.rs`,
  `crates/store/benches/store.rs` et `crates/tui/benches/markdown.rs` (ex.
  `cargo bench -p rucher-core --bench decide -- --quick`, et de même pour
  `rucher-store --bench store` et `rucher-tui --bench markdown`).
- Fiabilité : verrous `Mutex` récupérés en cas de poison (serveur + providers + client +
  vcs), aucun `unwrap`/`expect`/`unreachable!` sur les chemins de requête, erreurs RNG
  propagées proprement, DACL Windows sur les fichiers de jetons, tests de propriétés
  déterministes sur `decide()` (16 séquences × 250 commandes, invariants + déterminisme)
  et sur les enveloppes JSON-RPC, fuzz léger de la connexion WebSocket ; tests de sortie
  provider en plein run et de reprise après redémarrage (run orphelin interrompu, tour en
  file promu).
- Sécurité : `fs.*` durci et testé (traversées `..`/absolu/lecteur/NUL, noms réservés
  Windows et flux alternatifs, liens symboliques et jonctions hors workspace ignorés par
  `fs.list`, casse Windows) ; test table-driven des scopes `read`/`operate` sur toutes
  les méthodes RPC et du scope `admin` HTTP ; rate-limit `/pair/redeem` vérifié en HTTP
  (401 puis 429) ; test de capture `tracing` (jetons, codes de pairing, jeton invalide et
  clé API factice absents des logs) ayant conduit à plafonner `tungstenite` /
  `tokio_tungstenite` à `warn` (leurs traces de handshake incluent l'en-tête
  `Authorization`).

## Providers : validations réelles

- Adaptateurs ACP/Codex validés par fixtures ; tests réels `#[ignore]` fournis.
- **Codex** : testé sur Windows le 22/12/2026 (Codex CLI 0.180.0-alpha.5/WindowsApps) :
  tour simple OK, commande PowerShell + création de fichier en `FullAccess` OK, scénario
  Rucher complet (orchestrateur → Codex → fichier worktree → checkpoint → commit) OK.
  Catalogue (`provider.models` via `model/list`) avec variants `reasoningEffort`. En mode
  `Auto`, Rucher vérifie `windowsSandbox/readiness` avant `thread/start` : si
  `notConfigured`/`updateRequired`, échec immédiat avec message actionnable (configurer le
  sandbox Windows ou utiliser `FullAccess`). `rucher doctor` sonde ce statut et signale un
  sandbox non prêt ; sur ce PC (CODEX_HOME réel), readiness = `ready`, `FullAccess` validé.
- **OpenCode** : provider `opencode` (`opencode acp`), v2.6.7 via npm sur le PC ;
  auto-détection npm/PATH/`~/.opencode/bin` ; mode forcé via
  `session/set_config_option` (`Auto/FullAccess → build`, `ReadOnly → plan`) car le
  `default_agent` local est `plan`. Catalogue modèles/variants dynamique (`provider.models`,
  session ACP éphémère, cache court), sélection à la création du thread (`Ctrl+N`).
  Sous-agents : sessions enfants exposées via `_meta["opencode/child-session"]` sur les
  `session/update`, mappées vers le panneau Sous-agents (chunks texte enfant exclus du
  transcript parent). Tests réels validés : tour « OK », commande PowerShell réelle créant
  un fichier (outils `execute`, `TurnCompleted`), `session/load` OK.
- **Mistral Vibe** : provider `vibe` sur `vibe-acp` (ACP), installé par
  `uv tool install mistral-vibe` (v3.2.9 sur ce PC), auto-détecté (PATH puis
  `~/.local/bin` / `%APPDATA%\uv\tools\mistral-vibe`) ; `capabilities.resume = true`
  (Vibe 3+ annonce `loadSession` ; si la session n'est pas encore matérialisée,
  `session/load` échoue et Rucher bascule sur `session/new`). Catalogue modèles/variants
  (`thinking`) dynamique ; si l'agent n'expose aucune option (modèles verrouillés par
  l'offre), le modèle courant est tout de même listé. Modes Vibe mappés
  (`ReadOnly → ask`, `Auto → smart-approve`, `AutoAcceptEdits → accept-edits`,
  `FullAccess → auto-approve`). Validé sur ce PC : handshake, catalogue
  (`mistral-5-0-nano` variants `low/high/max`) et session modèle + variant OK ; le prompt
  échoue encore côté Vibe avec `-31012: Mistral 5 Nano (Preview) requires a plan upgrade`
  (clé API valide, offre Mistral insuffisante).
- **Résolution auto du binaire Codex** : sans `command` (ou `command = "auto"`), Rucher
  résout `config explicite > PATH > alias WindowsApps > package Store OpenAI.Codex
  (version la plus récente) > bundles macOS`, revalide si le chemin disparaît et retente
  après échec de spawn. `rucher doctor` affiche la source (`windows-store` sur cette
  machine).

## Limites connues

- Le rollback de checkpoint conversationnel reste limité aux providers avec rollback
  natif (Codex, fake) ; pour ACP, `thread.rewind` fonctionne par reconstruction de contexte
  mais le rollback de checkpoint est refusé (`RollbackUnsupported`).
- Voir [docs/tui.md](tui.md#limites-connues) pour les limites de la TUI (parité cœur hors
  périmètre, modes de permission, sous-agents, rendu Markdown).
- `cargo audit` : deux avertissements « unmaintained » transitifs (bincode, yaml-rust via
  syntect), aucune vulnérabilité ouverte connue.
