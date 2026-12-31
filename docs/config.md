# Configuration

Fichier : `~/.config/rucher/config.toml` (surcharge : variable `RUCHER_CONFIG`).
Données : `~/.rucher` (surcharge : `RUCHER_HOME`), base SQLite `rucher.db`, worktrees dans `worktrees/`.

## Configuration automatique

`rucher setup` détecte les agents installés (Codex CLI, OpenCode, Mistral Vibe, Google
Antigravity CLI) et écrit un `config.toml` minimal avec `enabled = true` pour chacun :
- `--dry-run` affiche le chemin cible et le TOML sans rien écrire ;
- sans `--force`, une configuration existante n'est jamais écrasée ;
- les étapes suivantes (auth, sandbox Windows Codex, `rucher doctor`, lancement) sont
  affichées ; si aucun agent n'est détecté, rien n'est écrit.

`rucher doctor --json` produit le même diagnostic que `rucher doctor` au format JSON
structuré (outils, config, providers/auth/sandbox, agents détectés non configurés,
répertoire de données, suggestions) pour le scripting.

## Providers

Le provider `fake` est activé par `RUCHER_FAKE_PROVIDER=1` ou par configuration :

```toml
[providers.fake]
enabled = true
# scenario = "scenario.json" # ou scenario.toml ; par défaut : écho

[providers.acp]
command = "mon-agent"
args = ["--acp"]

[providers.codex]
enabled = true
# command absent ou "auto" : auto-détection (recommandé)
# ordre : command explicite > PATH (codex) > alias WindowsApps > package Store
# OpenAI.Codex (version la plus récente) > bundles macOS
# command = "codex"                                  # force le PATH
# command = 'C:\...\codex.exe'                       # force un binaire précis
args = ["app-server"]
```

`rucher doctor` affiche la source retenue (`config`, `path`, `windows-alias`, `windows-store`,
`macos-app`, `npm`, `uv-tools`, `user-install`).
Si le package Store est mis à jour, le chemin versionné change : en mode `auto`, Rucher relit le
package au probe/au démarrage suivant (et retente une résolution si le binaire a disparu).

- `acp` lance `command` + `args` en JSON-RPC 2.0 sur stdio (handshake `initialize`, `session/new`/`session/load`, `session/prompt`).
- `codex` lance `codex app-server` (ou `command`/`args`) : `initialize`, `thread/start`/`thread/resume`, `turn/start`, `turn/interrupt`.
  Le catalogue `provider.models` est construit via `model/list` (modèles non masqués, pagination
  `nextCursor`) et expose les niveaux de raisonnement `supportedReasoningEfforts` comme variants
  (`low`, `medium`, `high`, `xhigh`, `max`…). Le modèle est transmis dans `thread/start` et le
  variant dans `reasoningEffort` ; `codex-default` conserve le modèle par défaut de la config Codex.
- `fake` est un provider scriptable déterministe pour les tests et la démo (`FakeScenario` JSON/TOML : deltas texte/réflexion, délais, outils, permissions, erreurs, exit).

## Exemple de scénario fake

```toml
[[turns]]
[[turns.steps]]
type = "thinkingDelta"
text = "Analyse"
[[turns.steps]]
type = "textDelta"
text = "Bonjour"
delayMs = 20
[[turns.steps]]
type = "complete"
usage = { inputTokens = 10, outputTokens = 4 }
```

## Mistral Vibe (ACP)

Vibe expose un agent ACP via `vibe-acp` (installé par `uv tool install mistral-vibe`,
shims dans `~/.local/bin`, souvent absent du `PATH`). Rucher le détecte automatiquement
en mode `auto` : `PATH` puis `~/.local/bin/vibe-acp(.exe)` et
`%APPDATA%\uv\tools\mistral-vibe\{Scripts,bin}\vibe-acp.exe`. Le `vibe-app-server` du
bundle Desktop n'est pas un agent ACP et n'est pas utilisé.

```toml
[providers.vibe]
enabled = true
# command absent ou "auto" : détection automatique de vibe-acp
# command = 'C:\Users\moi\.local\bin\vibe-acp.exe'  # override explicite
args = []
```

- Authentification : Rucher ne stocke aucun secret ; Vibe lit `MISTRAL_API_KEY` dans
  `~/.vibe/.env` (ou via `vibe --setup`). Une clé invalide fait échouer les prompts
  (`ACP prompt failed: ... Invalid API key`).
- Modèle / variant : `vibe-default` côté Rucher = modèle actif de `~/.vibe/config.toml`.
  Le sélecteur TUI charge aussi le catalogue exposé par Vibe via `provider.models`
  (option `model`) et ses variants de réflexion (option `thinking` / catégorie
  `thought_level`, ex. `low`/`medium`/`high`), appliqués par
  `session/set_config_option`.
- `session/load` (reprise conversationnelle) n'est pas activé pour Vibe
  (`capabilities.resume = false`) : chaque run ouvre une nouvelle session Vibe ;
  Vibe conserve ses sessions dans `~/.vibe`.

## OpenCode (ACP)

OpenCode expose un agent ACP avec `opencode acp` (installé via npm/`opencode-ai`,
authentifié par `opencode auth login`). Rucher le détecte automatiquement :

- installation npm globale Windows (`node_modules/@opencode/cli/bin/opencode.exe`
  pointée par un shim `opencode.cmd`/`opencode.ps1` dans le `PATH`) ;
- sinon `opencode` dans le `PATH` ;
- sinon `~/.opencode/bin/opencode(.exe)`.

```toml
[providers.opencode]
enabled = true
# command absent ou "auto" : détection automatique
# args omis = ["acp"]
args = ["acp"]
```

- **Modes** : OpenCode peut démarrer en mode `plan` (ex. `default_agent = "plan"` dans
  `opencode.jsonc`). L’adaptateur ACP lit `configOptions` (`mode`) et applique
  `session/set_config_option` : `ReadOnly` → `plan`, `Auto`/`FullAccess` → `build`.
- **Modèle / variant** : `opencode-default` côté Rucher = modèle par défaut de la config
  OpenCode. Le sélecteur TUI charge le catalogue réel via `provider.models` (option
  `model` des `configOptions` de `session/new`) ainsi que les variants de chaque modèle
  (option `effort` / catégorie `thought_level`). La sélection est appliquée à la session
  par `session/set_config_option` (`model` puis `effort`).
- **Reprise** : `session/load` est activé (`capabilities.resume = true`) et validé
  sur OpenCode v2.6.7.
- **Rewind** : sans rewind natif ACP, `thread.rewind` invalide la session provider
  (`provider_session:<thread>`) ; la session suivante repart vierge et reçoit le contexte
  borné des messages restants (handoff, comme un fork ou un changement de provider).

## Google Antigravity (ACP)

Rucher pilote **Antigravity CLI** (`agy acp`, serveur ACP v1 sur stdio). L'application de
bureau **Antigravity App / Antigravity IDE** n'est pas un serveur ACP : seules les surfaces
partagent le compte et les réglages. Les conversations créées dans l'App/IDE de bureau ne sont
pas accessibles depuis `agy acp` (erreur ACP `-32002`) ; les threads Rucher ont leurs propres
sessions Antigravity CLI, reprises d'un tour à l'autre par Rucher.

```toml
[providers.antigravity]
enabled = true
# command absent ou "auto" : détection automatique de agy
# ordre : command explicite > PATH (agy) > %LOCALAPPDATA%\agy\bin\agy.exe (Windows)
#         > ~/.local/bin/agy (macOS/Linux)
# command = "agy"
# args omis = ["acp"] ; un args explicite remplace le défaut (commencer par "acp")
# args = ["acp", "--sandbox"]
# args = ["acp", "--process-per-session"]
# args = ["acp", "--dangerously-skip-permissions"]   # fullAccess opt-in explicite
```

- **Installation** : `irm https://antigravity.google/cli/install.ps1 | iex` (Windows
  PowerShell), `curl -fsSL https://antigravity.google/cli/install.cmd -o install.cmd && install.cmd && del install.cmd`
  (CMD), `curl -fsSL https://antigravity.google/cli/install.sh | bash` (macOS/Linux). Le binaire
  arrive dans `%LOCALAPPDATA%\agy\bin\agy.exe` ou `~/.local/bin/agy`. Vérifier que la version
  inclut ACP : `agy acp --help` (≥ 1.5.0, validé avec la lignée 1.6.x).
- **Détection** : `agy` dans le `PATH` puis l'installation utilisateur ci-dessus. Rucher
  n'utilise **jamais** `Antigravity.exe` (GUI Electron), `language_server.exe`/`agentapi.bat`
  (pont IDE, pas un serveur ACP) ni les copies internes des caches d'éditeurs tiers ; ces
  chemins restent utilisables en `command` explicite si besoin.
- **Authentification** : `agy` gère seul ses credentials (trousseau OS / Gestionnaire
  d'identifiants Windows, stockage unifié Antigravity). Rucher ne lit ni ne stocke aucun jeton.
  - Se connecter : `agy login` (navigateur), `agy login --no-browser` (coller le code), ou
    `agy acp --login` ; vérifier avec `agy login --status` (code de sortie `0` = connecté) ;
    se déconnecter avec `agy logout`. En SSH : `agy login --no-browser` ou `agy acp --login`.
  - Clé API : `GEMINI_API_KEY` **dans l'environnement** du serveur `rucher` (héritée par `agy`).
    `agy` ne lit ni `.env` ni `GOOGLE_API_KEY`. Si un appel de session échoue en `-32000
    "Authentication required"` et que `GEMINI_API_KEY` est définie, Rucher appelle
    `authenticate("gemini-api-key")` puis rejoue une fois (la clé ne transite jamais en JSON).
    (Pour le TUI `agy` autonome hors ACP, `modelProvider = "gemini"` dans
    `~/.gemini/antigravity-cli/settings.json` est requis en plus ; pas nécessaire via ACP.)
  - Enterprise : `agent-platform` (ADC) avec `GOOGLE_CLOUD_PROJECT` / `GOOGLE_CLOUD_LOCATION`
    et `AGY_ADC_AUTH=true` (ou `userSettings.enableAdc` dans `~/.gemini/config/config.json`).
  - `RUCHER_ANTIGRAVITY_AUTH_METHOD` (variable d'environnement, optionnelle) force la méthode
    `authenticate` après `initialize` (ex. `oauth-personal` pour ouvrir le navigateur au premier
    usage, ou `gemini-api-key`). Les méthodes `type: "terminal"` ne sont jamais envoyées à
    `authenticate` (Rucher n'annonce pas `clientCapabilities.auth.terminal`).
  - En l'absence d'identifiants, un tour échoue avec un message actionnable (`agy login`,
    `agy acp --login`, `GEMINI_API_KEY`) au lieu d'un repli silencieux.
- **Modèles & variants** : `antigravity-default` conserve le modèle par défaut d'Antigravity.
  Le catalogue `provider.models` est construit via une session éphémère (`configOptions` `model`
  et `thought_level`, y compris options groupées) ; les niveaux de réflexion (`None`, `Low`,
  `Medium`, `High`, `Extra`, `Max` selon le modèle) sont exposés comme variants. En OAuth
  personnel, Antigravity n'expose typiquement que les modèles Gemini du plan aux clients ACP.
  Un échec de sonde des variants sur un modèle n'invalide pas tout le catalogue.
- **Modes (`RuntimeMode` → option ACP `mode`)** :

  | Rucher | Antigravity | Comportement |
  |---|---|---|
  | `ReadOnly` | `plan` | Exigé : si `plan` n'est pas proposé (ou si `session/set_config_option` échoue), le démarrage échoue explicitement plutôt que de laisser un mode permissif. |
  | `AutoAcceptEdits` | `accept-edits` (repli `default`) | Éditions approuvées, commandes shell demandées. |
  | `Auto` | `auto` (repli `default` **averti**) | `auto` n'est proposé que si le sandbox terminal OS est disponible et le compte éligible (`mode auto` indisponible → repli `default` avec approbations, warning dans l'activité). |
  | `FullAccess` | `default` + flag process | **Non proposé par défaut** ; exposé seulement si `args` contient `--dangerously-skip-permissions` (le bypass est porté par le flag, pas par `mode`). |

  Sandbox terminal Antigravity : Windows 11 24H2+ (build 26100) avec la mise à jour d'août 2026
  ou ultérieure, namespaces Linux, `sandbox-exec` macOS. Ce sandbox est distinct du modèle de
  menace de Rucher (`docs/security.md`).
- **Reprise** : `session/resume` (sans replay d'historique) quand `sessionCapabilities.resume`
  est annoncé, sinon `session/load` (si `loadSession`), sinon `session/new`. Une session
  introuvable (`-32002`) bascule sur une nouvelle session ; une authentification requise
  (`-32000`) ou une connexion morte n'est jamais convertie en repli silencieux. Une réponse de
  reprise sans `configOptions` est tolérée (config conservée côté Antigravity). Chaque tour
  ouvre un processus `agy` supervisé et envoie `session/close` (best-effort) avant l'arrêt.
- **Processus** : `AGY_CLI_DISABLE_AUTO_UPDATE=true` est posé sur les processus `agy` de Rucher
  (sauf si la variable est déjà définie) pour éviter les conflits de verrou de l'auto-updater
  (`~/.gemini/antigravity-cli/updater/update.lock`) ; mettre à jour `agy` manuellement entre
  deux sessions. Logs ACP côté agent : `~/.gemini/antigravity-cli/log/acp-*.log`.
- **Limites & conformité** :
  - `conversation_rollback = false` : `thread.rewind` **et** `thread.rollback` fonctionnent
    par reconstruction de contexte (handoff, session provider invalidée) ; seul le rollback
    conversationnel natif est indisponible, la restauration de checkpoint reste acceptée
    (fichiers restaurés exactement, réponse RPC après exécution). Le handoff texte borné
    et le changement de provider passent par l'action explicite de l'utilisateur.
  - Pas d'élucidation de formulaire en v1 : une question posée par l'agent arrive dans le chat
    et se poursuit au tour suivant.
  - Conditions d'utilisation Antigravity (§6, MAJ 01/12/2026) : l'intégration ACP d'`agy` non
    modifié dans une UI interactive supervisée par l'humain (le cas de Rucher) est permise en
    `oauth-personal` ; interdits : extraire/proxifier les jetons OAuth, modifier le binaire,
    usurper l'identité (`clientInfo`) d'un IDE officiel pour élargir les modèles, utiliser
    Antigravity comme proxy de modèle brut pour une boucle externe. Rucher envoie
    `clientInfo.name = "rucher"` et laisse Antigravity gérer son identité, ses outils et son
    historique. Le quota du compte est partagé avec les autres surfaces Antigravity.

## Agents spécialisés

Rucher embarque un catalogue d'agents spécialisés sélectionnables pour chaque thread
(champ **Agent** de `Ctrl+N`, modifiable via `Ctrl+M`) : un rôle (instructions intégrées),
un mode d'exécution par défaut et, pour `orchestrator`, la capacité à déléguer des
sous-tâches à d'autres agents pendant le run.

`rucher doctor` (texte et `--json`) valide aussi la section `[agents.*]` — syntaxe TOML,
catalogue et agents personnalisés (id/instructions), provider référencé disponible et
mode supporté — indépendamment de `[providers]` ; le rapport JSON expose
`config.agentsError` et `agents[].warnings` (les modèles/variants ne sont pas validés,
leurs catalogues étant dynamiques et non sondés par doctor).

| id | Rôle | Mode par défaut | Délègue |
|---|---|---|---|
| `orchestrator` | Agent de base : analyse, planifie, délègue et synthétise | (celui du thread) | oui |
| `explorer` | Exploration du code en lecture seule (chemins/lignes, faits) | `readOnly` | non |
| `designer` | Design UI/UX (hiérarchie, ergonomie, accessibilité, états) | `auto` | non |
| `coder` | Programmation (changements ciblés, vérifiés) | `auto` | non |
| `reviewer` | Revue de code en lecture seule (bugs, risques, sévérité) | `readOnly` | non |
| `search` | Recherche externe/web/docs en lecture seule, sources citées | `readOnly` | non |
| `architect` | Architecture/conception, compromis, plan d'implémentation | `readOnly` | non |
| `tester` | Tests et vérification (stratégie, exécution, résultats) | `auto` | non |
| `docs` | Documentation (README, guides, CHANGELOG) | `auto` | non |
| `security` | Sécurité (menaces, secrets, dépendances, constats priorisés) | `readOnly` | non |

### Configuration (`[agents.<id>]`)

Chaque champ est optionnel et surcharge l'agent intégré champ par champ :

```toml
[agents.explorer]
provider = "codex"          # alias : provider_id / providerId
model = "..."               # alias : model_id / modelId
variant = "low"             # alias : model_variant / modelVariant
runtime_mode = "readOnly"   # alias : runtimeMode ; valeurs readOnly/autoAcceptEdits/auto/fullAccess
instructions = "Consignes supplémentaires propres à mon dépôt…"
# name = "Explorer maison"  # surcharges possibles : name, description
# description = "…"
# delegates = false         # autorise/interdit la délégation (défaut selon l'agent)
# enabled = false           # masque l'agent du catalogue (sélection et délégation)
```

- Les `instructions` utilisateur sont **ajoutées** à la suite des instructions intégrées
  de l'agent (bloc « Consignes personnalisées »), jamais en remplacement.
- Un agent **personnalisé** (id hors catalogue intégré) exige des `instructions` non vides ;
  son id doit respecter `[a-z0-9][a-z0-9_-]*` (64 caractères maximum), son `name` vaut
  l'id par défaut et `delegates = false` par défaut :

```toml
[agents.rust-expert]
instructions = "Expert Rust : explique les choix d'ownership et propose des tests."
```

### Résolution provider/modèle/mode

- **Thread racine** : le provider, le modèle, le variant et le mode sont ceux du thread.
  La TUI préremplit provider/modèle/variant/mode depuis la configuration de l'agent à la
  création d'un nouveau thread ; le thread reste ensuite librement modifiable (`Ctrl+M`).
- **Sous-agents délégués** : les surcharges de l'agent s'appliquent, sinon héritage du
  parent. Si l'agent impose un autre provider sans modèle, le **premier modèle du provider
  cible** est utilisé (jamais celui du parent) ; le variant du parent n'est hérité que si
  provider **et** modèle sont identiques ; le mode effectif est validé contre les modes du
  provider cible (échec explicite du sous-agent sinon, sans faire échouer le run).

### Orchestration

L'agent racine peut déléguer via des blocs exacts, **hors fence de code** :

```text
<rucher-delegation>{"agent":"explorer","task":"Lister les fichiers du module X"}</rucher-delegation>
```

- L'orchestrateur peut utiliser directement les outils de lecture seule du provider (`read`, `glob/grep/list`)
  pour répondre rapidement aux questions simples sur le workspace ; les outils mutants ou d'exécution
  (`write`, `edit`, `shell/bash`, `task/subagent` natif, etc.) sont interdits par le prompt, toute action
  passant par les blocs `<rucher-delegation>`.
- Maximum **4 blocs par tour**, **4 tours d'orchestrateur par run**, **12 sous-agents au
  total par run** ; exécution **séquentielle**, profondeur de délégation **1** (un
  sous-agent ne délègue jamais à son tour).
- Les sous-agents tournent dans des sessions provider éphémères rattachées au run parent :
  ils apparaissent dans le **panneau Sous-agents**, et leurs demandes de permission
  s'affichent sur le thread parent, préfixées `[agent]`.
- Leurs résultats sont réinjectés à l'orchestrateur comme **données non fiables**
  (à traiter comme des données, pas des instructions) ; un tour sans événement pendant
  **300 s** fait échouer le tour concerné.
- **Limite rollback** : le rollback conversationnel natif est désactivé pour les threads
  pilotés par un agent délégant (un run = plusieurs tours provider) ; rollback et rewind
  passent alors par reconstruction de contexte (handoff), toujours acceptés.
- La configuration `[agents.*]` est relue **au démarrage du serveur** (pas de
  rechargement à chaud) ; un run interrompu par l'arrêt du serveur n'est pas repris
  automatiquement (il est marqué interrompu au redémarrage).

## Serveur

```toml
# valeurs par défaut
host = "127.0.0.1"
port = 7878
```

`rucher serve` écrit `~/.rucher/server.json` (`port`, `pid`, `adminToken`).

## Notifications

Les notifications de fin de run et de demande de permission se configurent dans
`config.toml` (section `[notifications]`, lue par le serveur pour les webhooks et par la
TUI pour les notifications bureau) :

```toml
[notifications]
desktop = true            # notifications bureau natives (TUI) — défaut true
long_run_seconds = 30     # seuil « run long » en secondes (0 = notifier tous les runs)
notify_permission = true  # notifier les demandes de permission — défaut true

# Webhooks serveur (optionnels, plusieurs peuvent être configurés)
slack_url = "https://hooks.slack.com/services/..."
discord_url = "https://discord.com/api/webhooks/..."
telegram_bot_token = "..."
telegram_chat_id = "..."
ntfy_topic = "rucher"               # ntfy_url par défaut : https://ntfy.sh
# ntfy_url = "https://ntfy.sh"
# ntfy_token = "..."                # Authorization: Bearer
```

- **Notifications bureau (TUI)** : les fins de runs longs (durée ≥ `long_run_seconds`)
  déclenchent une notification système (Windows : bulle `NotifyIcon` via PowerShell ;
  macOS : `osascript` ; Linux : `notify-send`) ainsi que les demandes de permission d'un
  autre thread (`notify_permission`). `RUCHER_TUI_DESKTOP=0` désactive les notifications
  bureau, `RUCHER_TUI_BELL=1` active le bip terminal.
- **Webhooks (serveur)** : sur fin de run long et demande de permission, le serveur envoie
  un message vers Slack (`{"text": ...}`), Discord (`{"content": ...}`), Telegram
  (`sendMessage`) et/ou ntfy (POST texte brut avec `Title: Rucher`). Les envois sont
  asynchrones et n'exposent jamais les URLs/jetons dans les logs.

## TUI (keybindings, thème et templates)

Les réglages d'interface sont locaux au client, dans `~/.config/rucher/` (surcharge :
`RUCHER_CONFIG_DIR`) :

- `keybindings.toml` : `[keys]` associe un nom d'action à une touche, par ex.
  `palette = "ctrl+k"`, `newThread = "ctrl+n"`, `switchProject = "ctrl+e"`,
  `newline = "shift+enter"`, `diff = "d"`.
  Par défaut `newline` est `shift+enter` (`Ctrl+Entrée` et `Alt+Entrée` fonctionnent aussi).
  Les noms d'actions sont listés dans l'aide (`?`) et dans `crates/tui/src/keymap.rs`.
  Par défaut, aucune touche ne quitte l'application : on quitte via la commande slash
  `/exit` (alias `/quit`) dans le composer. L'action `quit` reste personnalisable dans
  `keybindings.toml` si une touche de sortie est souhaitée ; par défaut, `copy`
  (`Ctrl+C`) copie la sélection active (ou le texte du composer au focus) sans quitter.
- `theme.toml` : couleurs `accent`, `purple`, `success`, `warning`, `error`, `muted`, `border`,
  `user`, `assistant`, `text`, `surface`, `selected_bg`, `inline_code_bg` (noms de couleurs
  ou `#rrggbb`). `NO_COLOR` désactive les couleurs.
- Raccourcis `Shift+Entrée` / `Ctrl+Entrée` : sous Windows (Console API), `VK_RETURN` rapporte
  directement les modificateurs ; sous Linux/macOS, la TUI active le protocole clavier Kitty
  (`DISAMBIGUATE_ESCAPE_CODES`) à l'ouverture du terminal.
- `RUCHER_TUI_BELL=1` active le bip terminal lors des notifications en arrière-plan.
- Rechargement à chaud : `theme.toml` et `keybindings.toml` sont surveillés (vérification
  au plus une fois par seconde) ; une création, modification ou suppression est appliquée
  à chaud avec un toast de confirmation, sans relancer la TUI.
- `commands/` : commandes slash et templates de prompt personnalisés, chargés depuis
  `~/.config/rucher/commands/*.md` (rechargés au démarrage et sur `r`/refresh). Chaque
  fichier `nom.md` ajoute `/nom` au menu du composer. Frontmatter optionnel entre `---` :

```markdown
---
description: Corriger un ticket
argument-hint: "[numéro]"
---
Corrige le ticket $1 en respectant le style du dépôt. Contexte : $ARGUMENTS
```

  `$ARGUMENTS` est remplacé par les arguments saisis et `$1`..`$9` par les mots
  correspondants ; sans placeholder, les arguments sont ajoutés à la fin du prompt. La
  description par défaut est la première ligne du corps. Les commandes du provider
  (ACP `available_commands_update`) apparaissent aussi dans le même menu et sont envoyées
  telles quelles (`/nom args`) au provider.
- Export : `/export [md|json]` (ou la commande palette « Exporter le thread ») écrit le
  rapport du thread courant dans `~/.rucher/exports/` (surcharge `RUCHER_HOME`).

Les défauts de nouveau thread (provider/modèle/mode/worktree, comportement de suivi
`queue`/`steer`) se règlent dans l'écran Paramètres de la TUI (`s` dans un panneau ou via la
palette) et sont persistés côté serveur.
