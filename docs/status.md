# État, validation des providers et limites connues

Ce document rassemble l'état détaillé et les résultats de validation réels, déplacés
du README pour le garder lisible.

## Fonctionnalités

- Projets Git (worktree par thread optionnel, checkpoints/rollback, diff, commit, push, PR)
  et répertoires locaux sans Git (`isGit=false`, worktree/diff/commit/push/PR désactivés
  explicitement, migration SQLite v2). Un thread Git créé sans worktree
  (`useWorktree=false`) opère sur le dépôt du projet (diff/commits/commit/push/PR,
  checkpoints, baseline et restauration de fichiers) ; les fichiers non suivis ont un
  patch de nouveau fichier généré sans modifier l’index Git.
- Terminal PTY serveur (`terminal.*`, panneau Terminal) avec `portable-pty`/`vt100`,
  redimensionnement dynamique, rendu cellules/couleurs et arrêt de l'arbre de processus
  (Job Objects Windows / groupe de process Unix) ; test automatisé des descendants tués.
- `rucher` sans sous-commande démarre serveur + TUI dans le même process ; `attach --pair`
  mémorise le jeton dans `~/.rucher/tokens.json` (0600 Unix, DACL propriétaire + SYSTEM
  sur Windows) ; côté serveur, les jetons appairés sont persistés hachés dans SQLite
  (`meta` `auth:tokens`) et restent valides après un redémarrage.
- Reprise provider : identifiant de conversation (fake/ACP/Codex) persisté par thread dans
  `meta`, repassé en `resume_id` au run suivant ; si `session/load` échoue côté ACP
  (session disparue ou non matérialisée, ex. Vibe avant le premier message), repli sur
  `session/new` au lieu de bloquer le thread. Time travel unifié (`thread.rollback` et
  `thread.rewind` partagent la même machine à états positionnelle
  `RestoreRequested/Completed/Failed`, snapshot de sécurité avant restauration exacte) :
  rollback conversationnel natif Codex via `thread/revert` quand le provider le supporte
  (nombre de tours par runs retirés) ; sinon (ACP `conversation_rollback = false`, agents
  délégants) restauration Handoff acceptée : session provider invalidée, la suivante
  repart vierge avec le contexte borné des messages restants. La réponse RPC n'arrive
  qu'après exécution complète (ou erreur), et le thread est occupé pendant la restauration.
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
  `~/.codex/auth.json`, `opencode auth list`, Antigravity : `GEMINI_API_KEY`, ADC
  (`AGY_ADC_AUTH`/`GOOGLE_CLOUD_PROJECT`) puis `agy login --status` borné à 5 s), sonde
  `windowsSandbox/readiness` du Codex sur Windows, détecte les agents installés non configurés,
  et affiche une section « Suggestions » actionnable. `rucher doctor --json` expose le même
  rapport structuré (scripting) ; il valide aussi la section `[agents.*]` (rapport JSON
  `agents`/`config.agentsError`, warnings par agent sur provider/mode). `rucher setup [--dry-run] [--force]` détecte les agents
  installés (Codex CLI, OpenCode, Mistral Vibe, Antigravity CLI) et écrit `config.toml` (sans
  écraser sans `--force`, écriture atomique), puis affiche les étapes d'auth/sandbox restantes.
- Agents spécialisés natifs : catalogue de 10 agents intégrés (`agent.list`, sélection
  `Ctrl+N`/`Ctrl+M`, affichés dans l'en-tête), configuration `[agents.<id>]` de
  `config.toml` relue au démarrage du serveur (surcharges provider/modèle/mode,
  instructions ajoutées aux instructions intégrées, agents personnalisés), orchestration
  par blocs `<rucher-delegation>` du superviseur multi-tours (sous-agents séquentiels,
  4 tours/run, 12 au total, profondeur 1), sous-agents visibles dans le panneau Sous-agents avec
  permissions routées vers le run parent. Limite : rollback conversationnel natif
  désactivé pour les threads pilotés par un agent délégant (rewind/handoff disponible).
- UX streaming : deltas `run.delta` bufferisés par run et appliqués au tick (120 ms) ;
  cache de rendu Markdown par run pour le message en cours.
- UX TUI : aide contextuelle `?` selon le focus/panneau courant (touches effectives de
  `keybindings.toml`) ; rechargement à chaud de `theme.toml` et `keybindings.toml`
  (surveillance des mtimes, au plus une vérification par seconde, toast de confirmation).
- Titres automatiques : un thread créé sans titre s'appelle « Nouveau thread » et reçoit
  au premier message utilisateur un titre dérivé du contenu (60 caractères max, jamais
  écrasé s'il a été renommé).
- Notifications : bureau natives côté TUI (runs longs ≥ `long_run_seconds`, permissions
  d'un autre thread) + webhooks serveur Slack/Discord/Telegram/ntfy configurables
  (`[notifications]`), en plus du bip `RUCHER_TUI_BELL=1`.
- Templates et commandes : commandes slash personnalisées Markdown chargées depuis
  `~/.config/rucher/commands/` (`$ARGUMENTS`, `$1..$9`), commandes provider ACP
  (`available_commands_update`) dans le menu du composer et checklist du plan ACP
  (`plan.updated`, persistée par thread) au-dessus du composer.
- Recherche : palette globale sur tous les projets (`thread.search` sans `projectId`,
  bascule de projet à l'ouverture) et recherche code type ripgrep dans le panneau Fichiers
  (`fs.search` : regex/littéral, smart-case, dossiers ignorés, binaires exclus).
- Fichiers : opérations complètes `fs.mkdir`, `fs.rename`, `fs.move`, `fs.delete` (scope
  operate, validation workspace/liens/racine) et actions `n`/`R`/`m`/`d` dans le panneau
  Fichiers ; export de thread Markdown/JSON (`thread.export`, `/export [md|json]` vers
  `~/.rucher/exports/`).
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
- **Google Antigravity** : provider `antigravity` (`agy acp`, ACP v1, serveur officiel
  Antigravity CLI). Résolution `agy` : `config explicite > PATH > %LOCALAPPDATA%\agy\bin\agy.exe`
  (Windows) / `~/.local/bin/agy` (macOS/Linux) — jamais `Antigravity.exe` (GUI) ni
  `language_server.exe`/`agentapi.bat`. Catalogue dynamique (`configOptions` `model` et
  `thought_level`, options groupées prises en charge, échec de variants par modèle non fatal) ;
  modes en repli sûr (`ReadOnly → plan` exigé, `AutoAcceptEdits → accept-edits`, `Auto → auto`
  sinon `default` avec avertissement, `FullAccess` opt-in via `--dangerously-skip-permissions`) ;
  reprise `session/resume` (sans replay) → `session/load` → `session/new` sur session
  introuvable uniquement, avec erreurs d'auth `-32000` actionnables (`agy login` /
  `GEMINI_API_KEY` + `authenticate("gemini-api-key")` en repli si la clé est dans l'env) ;
  `session/close` best-effort au shutdown ; `AGY_CLI_DISABLE_AUTO_UPDATE=true` posé par défaut ;
  usage tokens mappé depuis la réponse `session/prompt`. Fixtures duplex (`configOptions`
  groupées, `thought_level`, modes, reprise/fallback, auth, catalogue) + test processus réel
  `rucher-supervise-helper acp` (args par défaut `["acp"]`, usage) en CI.
  **Validations réelles (Windows, 27/12/2026, `agy` 1.6.4, connecté via Google OAuth)** :
  `agy login --status` = `Signed in as … (Google OAuth)` (exit 0) ; `probe_antigravity_handshake`
  OK (sessions `AutoAcceptEdits` → `accept-edits`, `ReadOnly` → `plan`, `Auto` → `auto` sur ce
  poste Windows 11 26200, sans repli) ; `probe_antigravity_catalog` OK : modèles exposés
  `gemini-helium` et `gemini-4-hydrogen`, variants `low`/`medium`/`high`/`xhigh` (modèle courant
  = défaut Antigravity) ; `real_antigravity_simple_turn` OK (`TextDelta("OK")`,
  `TurnCompleted` avec usage réel, ex. 12 385/24 tokens) ; `probe_antigravity_resume` OK
  (reprise stricte `session/resume` entre deux processus `agy`, même `sessionId`, rappel du mot
  mémorisé au tour 1) ; `real_antigravity_tool_command_on_machine` OK en `accept-edits` :
  `ThinkingDelta`, `tool_call` `execute`, permission `AllowOnce`, fichier créé et relu par
  PowerShell, `DONE` ; `crates/server/tests/real_antigravity.rs` OK (modèle `gemini-helium` +
  variant `low` ; reprise de session multi-tours avec même `resumeId`). `rucher doctor` :
  `provider antigravity : disponible source: user-install`, `auth: authentifié (agy login --status)` ;
  `rucher setup` détecte `antigravity (user-install)` et écrit `[providers.antigravity]`.

## Limites connues

- Le rollback conversationnel **natif** reste limité aux providers qui le supportent
  (Codex, fake) ; pour ACP (dont Antigravity), `thread.rollback` comme `thread.rewind`
  restaurent fichiers et conversation par reconstruction de contexte (handoff) : le
  checkpoint n'est plus refusé. La capacité est relue sur le provider courant du registre,
  y compris après un changement de provider via `thread.update` (le booléen stocké à la
  création du thread peut être obsolète) ; elle ne choisit que la stratégie (Native vs
  Handoff), plus l'acceptation.
- Antigravity : conversations de l'App/IDE de bureau non rechargeables via `agy acp`
  (`-32002`), quota partagé entre surfaces, pas d'élucidation formulaire ACP en v1 (questions
  en clair dans le chat).
- Voir [docs/tui.md](tui.md#limites-connues) pour les limites de la TUI (parité cœur hors
  périmètre, modes de permission, sous-agents, rendu Markdown).
- `cargo audit` : deux avertissements « unmaintained » transitifs (bincode, yaml-rust via
  syntect), aucune vulnérabilité ouverte connue.
