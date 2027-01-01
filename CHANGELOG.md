# Changelog

## 0.4.6 - 2027-01-01 - Nouveau thread direct et changement d'agent par Maj+Tab

- **TUI — nouveau thread direct** : `Ctrl+N`, `/new` et la commande palette
  « Nouveau thread » créent immédiatement le thread (sans formulaire) dans le
  projet courant avec l'agent `orchestrator` et les défauts des Paramètres
  surchargés par la configuration de l'agent (provider, modèle/variant résolus
  via le catalogue `provider.models`, mode, worktree ; repli sur les modèles
  statiques si le catalogue échoue) ; validation provider indisponible / aucun
  provider ; si aucun projet, l'ajout de projet s'ouvre puis la création
  reprend automatiquement.
- **TUI — `/new` avec agent** : `/new <agent>` crée directement avec l'agent
  nommé (id exact), avec ses surcharges provider/modèle/variant/mode ; agent
  inconnu → erreur explicite listant les agents disponibles.
- **TUI — formulaire en option** : `/new --choisir` (agent éventuellement
  présélectionné, ex. `/new explorer --choisir`) ou commande palette
  « Nouveau thread (choisir agent / modèle / worktree) » conservent le
  formulaire complet (agent, provider, modèle, variant, mode,
  worktree/réutilisation de worktree).
- **TUI — `Maj+Tab` change d'agent** : dans la vue principale, `Maj+Tab`
  (action keymap `nextAgent`, personnalisable dans `keybindings.toml`) passe
  le thread courant à l'agent suivant (cyclique ; premier agent si le thread
  n'en a pas), en appliquant son provider/modèle/variant/mode configurés
  (`thread.update`, catalogue `provider.models` résolu avec repli statique) ;
  provider/modèle/variant/mode courants conservés quand l'agent ne les
  surcharge pas ; erreurs explicites sans mutation en cas d'échec.
- Docs : `docs/tui.md` et `docs/config.md` mis à jour.

## 0.4.5 - 2027-01-01 - Optimisations, performances et maintenabilité

Mise en œuvre des Étapes 0 à 5 de `docs/TODO_OPTIMIZATIONS.md` (mesures dans
`docs/PERF_BASELINE.md`, dont la section « Après optimisations »). Aucun
changement de schéma SQLite ni d'événements persistés.

- **Étape 0 — Mesure** : bench store large (100 threads × 200 messages ~4 Ko),
  bench de rendu TUI (`cargo bench -p rucher-tui --bench render`, 2 000 messages,
  harnais `render_bench`), test de latence RPC `#[ignore]`
  (`crates/server/tests/perf_load.rs`), scripts RSS Windows/Linux
  (`scripts/measure-rss.ps1`/`.sh`) et `docs/PERF_BASELINE.md`.
- **Étape 1 — Serveur/store** : plus de clone profond de `ThreadState` dans
  l'orchestrateur, `check_invariants` en debug uniquement ; requêtes SQL ciblées
  (`list_thread_summaries`, `get_thread_summary`, `get_run`, `load_queue`,
  `list_checkpoints`, `thread_*_info`, `ThreadSend`, `queue_result`,
  `publish_for_events`), `prepare_cached`, parsing direct des enums, index de
  recherche en caractères ; outbox réveillée par `Notify` avec backoff idle
  progressif (25 ms → 500 ms) et bail mis à jour seulement si nécessaire.
  Comportement borné de l'activité : `activity.list` vaut 500 par défaut
  (1 000 max côté serveur, limite TUI 500), plafond d'activités d'outils racine
  par run (500), résumés tronqués à la source (1 000 caractères), purge à la
  reprise des 2 000 dernières entrées par thread.
- **Étape 2 — TUI** : tick à intervalle fixe (120 ms, `Skip`) et redraw
  conditionnel (un `RunDelta` seul ne redessine pas avant le tick) ; rendu
  transcript fenêtré par blocs à hauteurs visuelles cachées
  (`virtualize_rows_window`, seule la fenêtre visible est matérialisée) ;
  caches Markdown LRU clé par contenu + thème (invalidés au rechargement à chaud),
  Markdown streaming incrémental, blocs sans langage sans syntect, un seul thème
  syntect retenu, parser vt100 libéré à la fermeture d'un terminal ; images en
  `spawn_blocking`, chargements notification/activité asynchrones séquencés.
  Bench de rendu (2 000 messages) : ~88,8 ms → ~1,07 ms sans code,
  ~1,394 s → ~1,41 ms avec blocs Rust.
- **Étape 3 — Protocole, providers, dépendances** : désérialisation empruntée
  à zéro clone (variantes owned explicites) ; trames de notification
  WebSocket pré-sérialisées une seule fois (`subscribe_frames`) ; timeout client
  configurable (défaut 120 s, garde RAII sur `pending`, `RpcError.data`
  préservé, trames rejetées journalisées) ; `attachment.upload` et I/O
  config/images en `spawn_blocking` ; sonde catalogue au `thread.create`
  bornée (4 s, repli `None`) et cache catalogue multi-`cwd` à TTL borné ;
  caches/optimized VCS (`git_common_dir`, diff groupé, lectures bornées,
  requêtes checkpoint ciblées). Dépendances : `tungstenite`/`tokio-tungstenite`
  0.29 alignés sur axum, syntect restreint à
  `default-syntaxes`/`default-themes`/`regex-fancy` (retrait de `yaml-rust`),
  ratatui sans `macros`/`all-widgets`, deps workspace inutilisées retirées,
  profil release `strip = true` ; `Cargo.lock` 469 → 461 packages, binaire
  release final 21 580 800 o (voir `docs/PERF_BASELINE.md`).
- **Étape 4 — Maintenabilité** : schéma et chemins de config unifiés dans
  `rucher-protocol` (`NotificationsConfig`, `ConfigSnapshot.notifications`
  consommé par la TUI et `config.get`/`config.update`) ; sous Windows, le
  chemin canonique `~/.config/rucher` prime, avec repli lecture/écriture sur
  l'ancien `%APPDATA%\rucher` sans migration automatique (voir
  `docs/config.md`). Table de descripteurs providers (11 providers) et
  résolveurs binaires génériques, squelette de session JSON-RPC partagé
  ACP/Codex, `provider_runtime` et `fs_ops` découpés en modules, handlers RPC
  nommés (49), tables de méthodes RPC générées par macro, helpers de
  présentation partagés, erreur commune `RucherError`, `ClientState` supprimé,
  audit `unsafe` documenté (`docs/security.md`), découpage de l'état TUI en
  sous-états (`QueueState`/`TerminalState`/`TranscriptState`) et des panneaux/
  Markdown ; nombreux tests ajoutés (TUI, client, sécurité). Changement de
  protocole : le champ `SubagentInfo.transcript` est retiré du protocole (il
  n'était plus ni chargé ni persisté) ; la colonne SQLite
  `subagents.transcript` est conservée pour compatibilité.
- **Étape 5 — État allégé** : `ThreadState` ne conserve plus en RAM serveur le
  contenu des messages, leurs pièces jointes ni l'usage (événements et SQLite
  inchangés), index `RunId -> index` en O(1) (avec repli) et
  `load_thread_states` réécrit sans `build_detail` (bench large :
  ~210,9 ms → ~32,7 ms). Les chantiers optionnels (connexions SQLite read-only
  dédiées, pool de sessions provider chaudes, sharding/protocole binaire) ont
  été évalués et non retenus au vu des mesures — voir
  `docs/TODO_OPTIMIZATIONS.md` §5.

## 0.4.4 - 2027-01-01 - Autocomplétion des mentions `@fichier`

- TUI : taper `@` au début d'un mot dans le composer ouvre un menu
  d'autocomplétion au-dessus du composer avec les fichiers du workspace du
  thread courant (chargés via `fs.list`), filtrés au fil de la saisie sur le
  nom et le chemin (insensible à la casse, tri exact/préfixe/contient/fuzzy).
  `↑`/`↓` naviguent, `Tab`/`Entrée` insèrent `@chemin/relatif` (espace et
  curseur gérés), `Entrée` sur un chemin déjà complet envoie le message,
  `Échap` ferme le menu sans quitter le composer (un second `Échap` repasse
  en navigation). Fichiers rechargés à chaque nouveau token `@`, cache par
  thread ; les mentions restent résolues en pièces jointes `File` à l'envoi.
- Protocole : `fs.list` accepte un champ optionnel `limit` (défaut serveur
  500, borné à 5000) pour proposer les fichiers des gros dépôts.

## 0.4.3 - 2027-01-01 - Liens fichiers cliquables, instructions_file et compte DeepSeek Desktop

- Agents spécialisés : nouvelle option `instructions_file` pointant vers un
  fichier texte dont le contenu est ajouté aux instructions de l'agent,
  après les instructions intégrées et après `instructions` inline si présent,
  dans un seul bloc « Consignes personnalisées ». Un chemin relatif est
  résolu par rapport au répertoire de `config.toml`, un chemin absolu est
  accepté ; BOM et espaces de bord sont retirés et un contenu vide est traité
  comme absent. Un agent personnalisé peut fournir `instructions`,
  `instructions_file`, ou les deux. Le fichier est relu au démarrage et au
  rechargement à chaud via `/setup` (`config.update`) ; un fichier manquant,
  illisible ou non UTF-8 est une erreur explicite nommant l'agent et le
  chemin. `rucher doctor` (texte et `--json`) valide aussi
  `instructions_file`.
- TUI : références de fichiers cliquables dans le transcript — liens
  Markdown, code inline et chemins nus (`src/app.rs`, `src/app.rs:12`,
  `README.md`, suffixes `#L12`, `file://`) sont soulignés ; `Ctrl+clic
  gauche` dessus ouvre le fichier directement dans le panneau Fichiers du
  workspace du thread (chemin relatif, ou absolu sous le workspace),
  avec défilement à la ligne indiquée. Si le fichier est introuvable ou
  hors du workspace, un toast d'erreur s'affiche sans basculer le panneau.
  Les zones cliquables suivent le wrapping et le défilement du transcript.
- Correctif compte Desktop DeepSeek : quand l'utilisateur est connecté au
  compte DeepSeek via l'app Desktop mais que le profil `acp` par défaut vise
  `deepseek-official` avec une clé API invalide (« Authentication Fails »),
  Rucher détecte le login compte dans `$DSH_HOME/.credentials.yaml`
  (`deepseek-account-platform/default`, présence de token seulement, valeur
  jamais lue/journalisée) et ajoute automatiquement, en mode auto
  uniquement, `--patch $DSH_HOME/rucher-acp-account.patch.yml` : overlay
  sans secret basculant `agent-default-model` et `acp` sur
  `provider: deepseek-account` avec le modèle du profil desktop
  (`deepseek-flash` par défaut). Des `args` explicites désactivent
  l'auto-patch ; les profils DSH existants ne sont jamais modifiés.
  Validé sur un poste Windows réel (prompt → `OK`, `stopReason: end_turn`).
  L'overlay désactive aussi le provider API key `llm-deepseek` et les
  threads existants en `["deepseek-official", X]` sont remappés en
  `["deepseek-account", X]` au démarrage (catalogue filtré en défense en
  profondeur), pour ne pas rebasculer sur la clé invalide.
  Tolérance `--patch` incomplet : un `args = ["--profile", "acp", "--patch"]`
  sans chemin (erreur de saisie `/setup`) ne plante plus `dsh` au démarrage
  — en mode auto, le token `--patch` nu/vide est réparé avec le chemin de
  l'overlay quand il est disponible, retiré sinon ; un patch valide
  existant et les autres `args` explicites valides restent inchangés.

## 0.4.2 - 2026-12-31 - DeepSeek Harness Desktop et Z.ai ZCode

- Détection du CLI bundlé **DeepSeek Harness Desktop** : en mode `auto`,
  après le `PATH`, Rucher cherche aussi le `dsh` livré avec l'app Desktop
  (source `desktop`) —
  `%LOCALAPPDATA%\Programs\DeepSeek Harness\resources\runtime\cli\bin\dsh.cmd`
  sous Windows (un `.cmd`, pas un `.exe`), `~/.local/bin/dsh` sur Linux,
  `/usr/local/bin/dsh` et bundles `DeepSeek Harness.app/.../dsh` sur macOS.
  Utile quand seul le Desktop est installé (pas le package npm global) :
  vérifié sur un poste Windows (`dsh --version` = `0.4.0-rc.2`,
  `dsh --profile acp --help` OK) ; handshake réel
  `probe_deepseek_handshake` OK, sans tour LLM.
- Provider `zcode` (`[providers.zcode]`) : pilotage de Z.ai ZCode via le
  pont ACP communautaire `zcode-acp-server` (package npm, Node.js >= 24 ;
  le CLI ZCode n'a pas de mode ACP natif — le pont lance
  `zcode app-server --stdio`, auto-découvert via `ZCODE_BIN`/PATH/bundle
  Desktop). Commande par défaut `zcode-acp-server` sans argument
  (`zcode-acp server` en configuration manuelle) ; résolution du pont
  `config explicite > PATH > shim npm Windows > ~/.local/bin` (Unix).
  Catalogue dynamique (`configOptions` `model` opaque `providerId\modelId`
  et variants `thought`, `zcode-default`) et modes (`ReadOnly → plan`
  exigé, `AutoAcceptEdits → edit` sinon `build`, `Auto → build` sinon
  `guarded`, `FullAccess → yolo` exigé ; `auto` interne jamais choisi) via
  l'option `mode` ou `session/set_mode`. Authentification du pont vérifiée
  automatiquement (`authenticate("zcode-credentials")`, refus `-32000`
  actionnable : credentials `~/.zcode` / `zcode-acp setup --provider
  zai|bigmodel`) ; aucun secret journalisé (sonde : fichiers non vides,
  `metadata` uniquement). Détection dans `/setup`, `rucher setup` et
  `rucher doctor`. Tests unitaires/fixtures duplex et sonde réelle
  `#[ignore]` fournis ; non validé sur le poste d'implémentation (pont et
  ZCode absents).

## 0.4.1 — 2026-12-31 — Providers Claude/DeepSeek/Grok/Kimi/Muse/Copilot et /setup

- Provider `claude` (`[providers.claude]`) : pilotage de Claude CLI via
  l'adaptateur ACP officiel `@agentclientprotocol/claude-agent-acp` (binaire
  `claude-agent-acp` ; ancien nom `claude-code-acp` toléré en fallback) — Claude
  Code CLI n'a pas de mode ACP natif. Résolution `config explicite > PATH
  (claude-agent-acp) > PATH (claude-code-acp)`, aucun argument par défaut.
  Catalogue dynamique (`configOptions` `model`/`effort`, `claude-default`) et
  modes en repli sûr (`ReadOnly → plan` exigé, `AutoAcceptEdits → acceptEdits`
  sinon `default`, `Auto → default` sinon `plan` averti, `FullAccess →
  bypassPermissions` opt-in via `--dangerously-skip-permissions`). Reprise
  `session/resume` → `session/load` → `session/new`, authentification
  `claude auth login` / `ANTHROPIC_API_KEY` (messages actionnables, aucun secret
  journalisé), détection dans `/setup`, `rucher setup` et `rucher doctor`
  (sonde `claude auth status` bornée à 5 s, codes inconnus classés `unchecked`).
  Tests unitaires/fixtures et sonde réelle `#[ignore]` fournis ; non validé sur
  le poste d'implémentation (binaire adaptateur absent).
- Provider `deepseek` (`[providers.deepseek]`) : pilotage de DeepSeek
  Harness via son harnais CLI officiel `dsh` (package npm
  `@deepseek-ai/dsh`), profil ACP `dsh --profile acp` (arguments par
  défaut `["--profile", "acp"]`, un `args` explicite les remplace).
  Résolution `config explicite > PATH (dsh)`. Catalogue dynamique
  (`configOptions` `model` groupés par fournisseur — valeurs opaques
  JSON conservées telles quelles — et variants `reasoning_effort`, valeur
  `""` ignorée) ; pas de modes ACP (seul `Auto` exposé, approbations par
  outil) ; reprise `session/resume` sans replay (`session/load`
  inexistant), `session/close` au shutdown ; authentification gérée par
  le harnais (`DEEPSEEK_API_KEY`, `$DSH_HOME/.env`,
  `$DSH_HOME/.credentials.yaml`, aucun `authenticate` inventé), détection
  dans `/setup`, `rucher setup` et `rucher doctor`. Tests
  unitaires/fixtures et sonde réelle `#[ignore]` fournis ; non validé sur
  le poste d'implémentation (`dsh` absent).
- Provider `grok` (`[providers.grok]`) : pilotage de Grok Build (xAI) via
  `grok agent stdio` (arguments par défaut `["agent", "stdio"]`, un `args`
  explicite les remplace). Résolution `config explicite > PATH (grok) >
  $GROK_HOME/bin/grok(.exe) > ~/.grok/bin/grok(.exe)`. Catalogue dynamique
  (`configOptions` `model`/`reasoning_effort`, `grok-default`) et modes en
  repli sûr (`ReadOnly → plan` exigé, `AutoAcceptEdits → acceptEdits` sinon
  `default`/`agent`, `Auto → default` sinon `ask`/`agent`, `FullAccess →
  bypassPermissions` opt-in via `--always-approve`/`--yolo`/
  `--permission-mode…`), applicables via l'option `mode` des `configOptions`
  ou les modes top-level (`session/set_mode`, infrastructure réutilisable
  pour Muse/Copilot). Authentification ACP obligatoire avant
  `session/new` : `authenticate` automatique (`xai.api_key` si `XAI_API_KEY`
  définie et annoncée, sinon `cached_token`), toujours avec
  `_meta.headless`, méthode forçable par `RUCHER_GROK_AUTH_METHOD` ; messages
  d'erreur actionnables (`grok login` / `--device-auth` / `XAI_API_KEY`),
  aucun secret journalisé. Détection dans `/setup`, `rucher setup` et
  `rucher doctor` (sonde `XAI_API_KEY` / `$GROK_HOME/auth.json` non vide,
  `metadata` uniquement). Tests unitaires/fixtures duplex et sonde réelle
  `#[ignore]` fournis ; `grok` 0.2.118 installé sur le poste
  d'implémentation mais non validé réellement.
- Provider `kimi` (`[providers.kimi]`) : pilotage de Kimi Code (Moonshot)
  via `kimi acp` (arguments par défaut `["acp"]`). Résolution `config
  explicite > PATH (kimi) > $KIMI_INSTALL_DIR/bin/kimi(.exe)` (si défini)
  sinon `~/.kimi-code/bin/kimi(.exe)`, et `~/.local/bin/kimi` sous Unix.
  Catalogue dynamique (`configOptions` `model`/`thinking`/`mode`,
  `kimi-default`) et modes (`ReadOnly → plan` exigé, `AutoAcceptEdits →
  yolo` sinon `default`, `Auto → default` sinon `plan` averti, `FullAccess
  → auto` sinon `yolo`), applicables via l'option `mode` ou les modes
  top-level (`session/set_mode`). Authentification terminale `kimi login`
  (jamais appelée via `authenticate`) ou provider configuré
  (`api_key`/`api_key_env` dans `$KIMI_CODE_HOME/config.toml`) ou paire
  `KIMI_MODEL_NAME` + `KIMI_MODEL_API_KEY` ; messages d'erreur actionnables,
  aucun secret journalisé. Détection dans `/setup`, `rucher setup` et
  `rucher doctor` (sonde présence env/credentials/config, valeurs jamais
  lues ni affichées). Tests unitaires/fixtures duplex et sonde réelle
  `#[ignore]` fournis ; non validé sur le poste d'implémentation
  (`kimi` absent).
- Provider `muse` (`[providers.muse]`) : pilotage de Muse Code (Meta
  Platforms — produit Meta, pas Amazon) via `muse acp` (arguments par
  défaut `["acp"]`). Résolution `config explicite > PATH (muse) >
  $MUSE_INSTALL_DIR/muse(.exe)` (ou `bin/`) `> ~/.local/bin/muse` (Unix) /
  `%LOCALAPPDATA%\Programs\muse\muse.exe` (Windows). Catalogue dynamique
  (`configOptions` `model`/`effort`, `muse-default`) ; seuls `Auto`
  (`onRequest`, défaut Muse) et `FullAccess` (`allowAll`, exigé — erreur
  explicite sinon) sont exposés, sans lecture seule ni mode édition ;
  reprise load/resume, pas de `session/close` forcé. Authentification
  terminale `muse login` / `muse auth set` / `META_API_KEY` (credential
  `~/.config/muse/auth.json` vérifié `providers` non vide, aucun secret
  journalisé) ; refus « log in to Muse »/`-32000` actionnables.
  Détection dans `/setup`, `rucher setup` et `rucher doctor`. Tests
  unitaires/fixtures duplex et sonde réelle `#[ignore]` fournis ; non
  validé sur le poste d'implémentation (`muse` absent).
- Provider `copilot` (`[providers.copilot]`) : pilotage de GitHub Copilot
  CLI via `copilot --acp --stdio` (arguments par défaut
  `["--acp", "--stdio"]`). Résolution `config explicite > PATH (copilot) >
  ~/.local/bin/copilot` (Unix). Catalogue dynamique (`configOptions`
  `model`/`reasoning_effort`/`mode`/`allow_all`, `copilot-default`) ; modes
  URLs ACP + `allow_all` (`ReadOnly → #plan` exigé + `off` d'abord,
  `Auto → #agent` + `off`, `FullAccess → #agent` + `on` requis — erreur
  explicite sinon ; `autopilot` jamais utilisé, pas d'`AutoAcceptEdits`),
  via l'option `mode` ou `session/set_mode`. Authentification `copilot
  login` / `COPILOT_GITHUB_TOKEN` (PAT fine-grained `github_pat_`/`gho_`/
  `ghu_` ; `ghp_` refusé par GitHub) / `gh auth login`, refus « Authentication
  required »/`-32000` actionnables, aucun secret journalisé (sonde :
  présence env ou login `config.json` booléen). Détection dans `/setup`,
  `rucher setup` et `rucher doctor`. Tests unitaires/fixtures duplex et
  sonde réelle `#[ignore]` fournis ; non validé sur le poste
  d'implémentation (CLI absent — seul un shim VS Code non fonctionnel est
  dans le `PATH`).
## 0.4.0 — 2026-12-31 — Time travel unifié et TUI

- Restauration unifiée à la frontière d'un run (`RestoreRequested/Completed/Failed` dans
  le domaine pur, calcul des runs/messages retirés par position) derrière un exécuteur
  unique côté serveur : snapshot de sécurité (`refs/rucher/safety/...`, 5/thread) →
  rollback conversationnel natif si supporté (sinon handoff avec invalidation de session
  dans la même transaction) → restauration Git exacte (les fichiers créés après le
  checkpoint et non ignorés sont supprimés, les ignorés jamais touchés) →
  `RestoreCompleted`/`RestoreFailed`. `thread.rollback` et `thread.rewind` attendent la
  fin d'exécution avant de répondre (le thread est occupé pendant la restauration) ;
  le rollback de checkpoint n'est plus refusé pour les providers sans rollback natif
  ni les agents délégants (stratégie Handoff).
- Checkpoints capturés pour tout run terminal (échec/annulation/interruption inclus) et
  baseline à la création du worktree ; `thread.fork` avec worktree démarre la nouvelle
  branche au commit du checkpoint du point de coupure ; refs des checkpoints retirés
  supprimées ; restauration interrompue par un redémarrage soldée sans troncature
  (domaine intact, ref safety présentée). Migration SQLite v7 (`pending_restore`) ;
  protocole v3 inchangé côté wire.
- TUI : le succès du rollback n'est affiché qu'après la réponse RPC, avec le détail
  restauré appliqué comme pour le rewind.
- TUI : sortie via la commande slash `/exit` (alias `/quit`) plutôt qu'au clavier
  (`quit` n'a plus de raccourci par défaut, mais reste personnalisable) ; `Ctrl+C`
  copie désormais la sélection active (ou le texte du composer au focus) sans quitter,
  `Ctrl+Y` continuant de copier le composer.

## 0.3.1 — 2026-12-30 — Images jointes (copier/coller, glisser-déposer) et fiabilité

- Pièces jointes images (protocole v3) : `ModelInfo.supportsImages`,
  `MessageAttachment::Image` et RPC `attachment.upload` — l'image est stockée
  sous `<data_dir>/attachments/` par son SHA-256 (déduplication, limite 8 Mio,
  WebSocket porté à 16 Mio), les blobs sont validés à l'envoi (jamais de chemin
  arbitraire côté client) et un message à texte vide est accepté s'il porte une
  pièce jointe image. Formats acceptés côté serveur : PNG, JPEG, GIF, WebP.
- Providers : ACP envoie les images en blocs `image` base64 (capacité
  `promptCapabilities.image` propagée à `info()` et au catalogue dynamique,
  rejet explicite si l'agent ne l'annonce pas) ; Codex en `localImage`
  (capacité lue dans `inputModalities`) ; le provider `fake` fait écho aux
  images par des marqueurs `[image: …]`.
- TUI : collage d'image depuis le presse-papiers (`Ctrl+V`, `Alt+V` sous
  Windows car Windows Terminal intercepte `Ctrl+V`) et glisser-déposer
  (chemins collés, ou détectés à l'envoi quand le terminal insère le chemin
  comme du texte) via `arboard` ; redimensionnement/ré-encodage des images
  trop grandes (côté max 1568 px, PNG/JPEG, BMP ré-encodé) ; garde par la
  capacité du modèle (repli fichier ou texte sinon) ; bracketed paste actif
  hors Windows uniquement ; `docs/tui.md` mis à jour.
- Orchestration : prompt de délégation durci — l'orchestrateur peut utiliser
  les outils de lecture seule du provider, les outils mutants et d'exécution
  lui sont interdits, et seul `<rucher-delegation>` est exécuté par Rucher ;
  nouveau thread créé sans titre explicite (repli sur l'auto-titre au premier
  message).

## 0.3.0 — 2026-12-30 — Agents spécialisés, orchestration et TUI enrichie

- Agents spécialisés natifs : catalogue intégré de 10 agents (dont `orchestrator`
  délégant ; sélection `Ctrl+N`/`Ctrl+M`, affichés dans l'en-tête), configuration
  `[agents.<id>]` de `config.toml` relue au démarrage du serveur (surcharges
  provider/modèle/mode, instructions ajoutées aux instructions intégrées, agents
  personnalisés), orchestration multi-tours par blocs `<rucher-delegation>` du
  superviseur (sous-agents séquentiels, 4 tours/run au plus, 12 au total,
  profondeur 1), permissions des sous-agents routées vers le run parent, et
  validation par `doctor`/`setup` (`[agents.*]`, warnings par agent sur
  provider/mode). Limite : rollback conversationnel natif désactivé pour les
  threads pilotés par un agent délégant (rewind/handoff disponible).
- TUI : sous-agents affichés dans le transcript du run parent (nom, statut en
  direct, tâche en cours ou résumé résultant ; au-delà de 30 sous-agents, les
  plus anciens sont indiqués avec renvoi au panneau Sous-agents), visibles par
  défaut hors mode Zen.
- Titres automatiques : un thread créé sans titre s'appelle « Nouveau thread » et
  reçoit au premier message utilisateur un titre dérivé du contenu (60 caractères
  maximum), jamais écrasé s'il a été renommé entre-temps.
- Notifications : bureau natives côté TUI (runs longs ≥ `long_run_seconds`,
  permissions d'un autre thread) et webhooks serveur Slack/Discord/Telegram/ntfy
  configurables (`[notifications]`), en plus du bip `RUCHER_TUI_BELL=1`.
- Templates et commandes slash : fichiers Markdown chargés depuis
  `~/.config/rucher/commands/` (`$ARGUMENTS`, `$1..$9`), fusionnés dans le menu
  slash du composer ; commandes provider ACP (`available_commands_update`) dans
  ce même menu et checklist du plan ACP (`plan.updated`, persistée par thread)
  affichée au-dessus du composer.
- Recherche : palette globale sur tous les projets (`thread.search` sans
  `projectId`, bascule de projet à l'ouverture du résultat) et recherche code
  type ripgrep dans le panneau Fichiers (`fs.search` : regex ou littéral,
  smart-case, dossiers ignorés, binaires exclus).
- Fichiers et export : opérations `fs.mkdir`, `fs.rename`, `fs.move`,
  `fs.delete` (scope `operate`, validation workspace/liens/racine) et actions
  `n`/`R`/`m`/`d` dans le panneau Fichiers ; export de thread Markdown/JSON
  (`thread.export`, `/export [md|json]` vers `~/.rucher/exports/`).
- TUI : actions à la souris dans les panneaux Diff, Fichiers et Activité (clic sur un
  fichier, le périmètre de diff, une entrée de fichier ou d'activité, les onglets de
  filtre ; molette pour défiler le diff / le fichier ouvert ou déplacer la sélection).
- TUI : copie de texte depuis le transcript et le composer (glisser à la souris avec
  surbrillance et copie au relâchement, `Ctrl+C` sur une sélection active, `Ctrl+Y` pour
  copier le composer, `y` dans le transcript pour copier la dernière réponse, `y` dans
  les actions de message, commandes palette `copy-composer` / `copy-response`) via le
  presse-papiers natif (`arboard`) avec repli OSC 52.
- Fiabilité : `thread.rewind` et `thread.archive` valident l'état du thread et le
  provider avant toute mutation disque (le worktree n'est plus supprimé sur un thread
  refusé, les fichiers ne sont plus restaurés si le rollback provider échoue),
  `handoff_context` conserve les messages les plus récents et la balise de fin en
  excluant les tours encore en file, deltas et sorties PTY coalescés (bus de
  notifications élargi), décodage UTF-8 incrémental et code de sortie réel des
  terminaux, jetons appairés hachés persistés dans SQLite, client HTTP CLI borné
  (timeout, taille de réponse, chunked), activité TUI plafonnée à 500 entrées et
  sorties terminal filtrées sur le thread courant, `list_projects`/`get_project`
  ciblés, tri `fs.list` conservé à la troncature, modules `acp/` et CLI découpés,
  `Swatinem/rust-cache` et `macos-15-intel` dans `release.yml`.
- Provider `antigravity` (`[providers.antigravity]`) : pilotage d'Antigravity CLI via
  `agy acp` (ACP v1 sur stdio). Résolution `agy` (`config > PATH > %LOCALAPPDATA%\agy\bin\agy.exe`
  ou `~/.local/bin/agy`), args par défaut `["acp"]`, `AGY_CLI_DISABLE_AUTO_UPDATE=true` posé sur
  les processus enfants. Catalogue dynamique (`configOptions` `model` / `thought_level`, options
  groupées) et modes en repli sûr (`ReadOnly → plan` exigé, `AutoAcceptEdits → accept-edits`,
  `Auto → auto` sinon `default` averti, `FullAccess` opt-in via
  `--dangerously-skip-permissions`). Reprise `session/resume` → `session/load` → `session/new`
  (repli uniquement sur session introuvable), authentification `agy login` / `GEMINI_API_KEY`
  (repli `authenticate("gemini-api-key")`, méthode `type: "terminal"` jamais appelée, jamais de
  secret en JSON), `session/close` best-effort, usage tokens mappé, message actionnable en cas
  d'auth requise (`-32000`). ACP : `_meta` OpenCode limité au flavor OpenCode, `tool_call_update`
  `cancelled`, contenus en tableau/diff, options `select` groupées, `initialize` sans extension
  `subagents` pour Antigravity, `initialize` lu (`loadSession`/`sessionCapabilities.resume`/`close`).
- `rucher doctor` / `rucher setup` : détection Antigravity, auth (clé API, ADC,
  `agy login --status` borné à 5 s, codes inconnus classés `unchecked`), suggestions
  d'installation, `[providers.antigravity]` généré.
- Rollback de checkpoint : capacité `conversation_rollback` évaluée sur le provider courant du
  registre (corrige un booléen obsolète après `thread.update` entre providers de capacités
  différentes).
- Git : les branches de worktree utilisent l'identifiant complet du thread
  (`rucher/<thread-id>`) au lieu de ses 8 premiers caractères. Les UUID v7 partageant leur
  préfixe temporel, deux threads créés dans la même minute dans un même dépôt entraient en
  collision (`git worktree add` en échec) ; les worktrees existants conservent leur branche
  enregistrée.
- Tests : fixtures ACP Antigravity (modes, `thought_level`, reprise, auth, catalogue), test
  processus réel via `rucher-supervise-helper acp`, test RPC de changement de provider +
  rollback, sondes réelles `#[ignore]` et `scripts/real-provider-smoke.sh` (SKIP propre si
  `agy` absent/non authentifié). Validé sur Windows avec Antigravity CLI 1.6.4 (OAuth Google) :
  handshake, catalogue (`gemini-helium`, `gemini-4-hydrogen` avec variants `low`→`xhigh`),
  tour simple, outil/permission PowerShell, reprise stricte inter-processus (`session/resume`).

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
