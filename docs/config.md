# Configuration

Fichier : `~/.config/rucher/config.toml` (surcharge : variable `RUCHER_CONFIG`).
Données : `~/.rucher` (surcharge : `RUCHER_HOME`), base SQLite `rucher.db`, worktrees dans `worktrees/`.

### Résolution du chemin de configuration et compatibilité Windows

Résolution unique (`rucher_protocol::config`), partagée par le serveur, le CLI,
le store et la TUI (keybindings, thème, notifications) :

- **fichier** : `RUCHER_CONFIG` non vide, sinon `RUCHER_CONFIG_DIR/config.toml`
  si `RUCHER_CONFIG_DIR` est non vide, sinon `~/.config/rucher/config.toml` ;
- **répertoire** : `RUCHER_CONFIG_DIR` non vide, sinon `~/.config/rucher`.

**Décision Windows (aucune migration automatique)** : le canonique reste
`~/.config/rucher` pour ne pas déplacer les installations existantes. Si le
fichier canonique n'existe pas mais que l'ancien fichier plateforme
(`%APPDATA%\rucher\config.toml`, soit `BaseDirs::config_dir()/rucher/config.toml`)
existe, il continue d'être lu **et** écrit (même repli pour le répertoire :
canonique absent et répertoire plateforme présent). Aucun fichier n'est
déplacé : une installation neuve écrit dans le canonique, une ancienne
conserve son emplacement légué tant que le canonique n'existe pas.

La section `[notifications]` suit le même fichier : le serveur l'expose dans
le snapshot `config.get`/`config.update` (défauts si absente ou illisible)
et la TUI l'applique au démarrage, à la reconnexion et lors du chargement ou
de l'enregistrement de `/setup` — avec repli sur la lecture locale du même
fichier, et surcharge `RUCHER_TUI_DESKTOP` toujours appliquée en dernier.

## Configuration automatique

`rucher setup` détecte les agents installés (Codex CLI, OpenCode, Mistral Vibe, Google
Antigravity CLI, Claude CLI via `claude-agent-acp`, DeepSeek Harness via `dsh`,
Grok Build via `grok agent stdio`, Kimi Code via `kimi acp`, Muse Code via
`muse acp`, GitHub Copilot via `copilot --acp --stdio`, Z.ai ZCode via
`zcode-acp-server`) et écrit un `config.toml` minimal avec `enabled = true` pour chacun :
- `--dry-run` affiche le chemin cible et le TOML sans rien écrire ;
- sans `--force`, une configuration existante n'est jamais écrasée ;
- les étapes suivantes (auth, sandbox Windows Codex, `rucher doctor`, lancement) sont
  affichées ; si aucun agent n'est détecté, rien n'est écrit.

`rucher doctor --json` produit le même diagnostic que `rucher doctor` au format JSON
structuré (outils, config, providers/auth/sandbox, agents détectés non configurés,
répertoire de données, suggestions) pour le scripting.

### Menu de configuration dans la TUI (`/setup`)

Dans la TUI, la commande `/setup` (alias `/config`, également entrée de la palette
« Configurer providers, CLI et agents ») ouvre un overlay de configuration qui lit et
écrit `config.toml` via le serveur (`config.get` / `config.update`) :

- onglet **Providers** : activer/désactiver chaque provider et éditer sa CLI
  (`command` et `args` ; `command = "auto"` ou vide redonne la détection automatique,
  et les `args` vides redonnent les arguments par défaut du provider) ;
- onglet **Agents** : définir pour chaque agent `provider`, `model` et `variant`
  (les trois champs de `[agents.<id>]`), par cycles `←`/`→` ou saisie libre, avec le
  catalogue de modèles du provider chargé à la demande.

`s` enregistre : le serveur réécrit `config.toml` et **recharge à chaud** le registre
des providers et le catalogue d'agents, sans redémarrage ni relance de `rucher serve`
(confirmation inline dans l'overlay) ; `r` recharge le snapshot depuis le serveur en
abandonnant le brouillon, `Échap` ferme l'overlay. Au tout premier démarrage de la
TUI, si `config.toml` n'existe pas encore, l'overlay s'ouvre automatiquement avec les
providers détectés pré-activés dans le brouillon (rien n'est écrit tant que `s` n'est
pas pressé ; `Échap` les ignore). Lors d'une réécriture, les sections inconnues du
fichier (`[server]`, `[notifications]`, clés supplémentaires d'un provider ou d'un
agent, etc.) sont préservées, mais les commentaires du fichier ne le sont pas.

```toml
[providers.codex]
enabled = true
# command / args modifiables dans /setup ; absents = auto-détection

[agents.coder]
provider = "codex"
model = "..."
variant = "high"
```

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
`macos-app`, `npm`, `uv-tools`, `user-install`, `desktop`).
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

## Claude CLI (ACP)

Claude Code CLI n'a pas de mode ACP natif : Rucher le pilote via l'adaptateur ACP
officiel `@agentclientprotocol/claude-agent-acp` (binaire `claude-agent-acp`, ACP v1
sur stdio). L'ancien nom `claude-code-acp` est toléré en fallback de résolution.

```toml
[providers.claude]
enabled = true
# command absent ou "auto" : détection automatique de claude-agent-acp
# ordre : command explicite > PATH (claude-agent-acp) > PATH (claude-code-acp)
# command = "claude-agent-acp"
# args omis = [] (aucun argument obligatoire)
# args = ["--dangerously-skip-permissions"]   # FullAccess opt-in explicite
```

- **Installation** : `npm install -g @agentclientprotocol/claude-agent-acp` (binaire
  `claude-agent-acp` dans le `PATH`), ou l'exécutable autonome publié par le projet
  adaptateur (`claude-agent-acp` pour sa plateforme, à placer dans le `PATH` ou à
  désigner via `command`). Claude CLI (`claude`) doit aussi être installé et
  authentifié : c'est lui que l'adaptateur lance en arrière-plan. Rucher ne lance
  jamais `claude` directement en ACP.
- **Authentification** : Claude CLI gère seul ses credentials ; Rucher ne lit ni ne
  copie aucun jeton et ne journalise jamais de secret.
  - Se connecter : `claude auth login`, ou lancer `claude` puis `/login` ; vérifier
    avec `claude auth status` (sonde `rucher doctor`/`rucher setup`, bornée à 5 s :
    exit 0 = authentifié, exit 1 = non authentifié, autre code ou timeout =
    `unchecked`).
  - Variables d'environnement héritées par l'adaptateur (jamais loggées) :
    `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN` ;
    le répertoire de configuration Claude peut être surchargé par
    `CLAUDE_CONFIG_DIR`. Le programme `claude` de la sonde d'auth suit
    `CLAUDE_CODE_EXECUTABLE` s'il est défini, sinon `claude` dans le `PATH`.
  - En l'absence d'identifiants, un tour échoue avec un message actionnable
    (`claude auth login`, `claude` puis `/login`, `ANTHROPIC_API_KEY`).
- **Modèles & variants** : `claude-default` côté Rucher conserve le modèle par
  défaut de la configuration Claude. Le catalogue `provider.models` est dynamique
  (`configOptions` `model` et `effort` de `session/new`, cache court) ; les
  variants d'`effort` sont exposés comme variants du modèle.
- **Modes (`RuntimeMode` → option ACP `mode`)** :

  | Rucher | Claude (`claude-agent-acp`) | Comportement |
  |---|---|---|
  | `ReadOnly` | `plan` | Exigé : si l'option `mode` ou la valeur `plan` est absente, le démarrage échoue explicitement plutôt que de continuer en mode permissif. |
  | `AutoAcceptEdits` | `acceptEdits` (repli `default`) | Éditions approuvées automatiquement, commandes shell demandées. |
  | `Auto` | `default` (repli `plan` **averti**) | Si `default` n'est pas proposé, repli sûr sur `plan` avec avertissement dans l'activité ; `None` si ni `default` ni `plan`. |
  | `FullAccess` | `bypassPermissions` | **Non proposé par défaut** ; exposé seulement si `args` contient `--dangerously-skip-permissions` (le flag process reste l'opt-in, pas de repli permissif). |

- **Reprise** : `session/resume` (sans replay d'historique) si annoncé, sinon
  `session/load` (si `loadSession`) via la reprise générique ACP, sinon
  `session/new` sur session introuvable. Une authentification requise ou une
  connexion morte n'est jamais convertie en repli silencieux.
- **Limites** : pas de mode ACP natif dans Claude Code CLI (tout passe par
  l'adaptateur externe, qui doit être installé) ; `conversation_rollback = false` :
  `thread.rollback` et `thread.rewind` fonctionnent par reconstruction de
  contexte (handoff, session provider invalidée), comme pour les autres
  providers ACP sans rollback natif.

## DeepSeek Harness (ACP)

Rucher pilote **DeepSeek Harness** via son harnais CLI officiel `dsh`
(package npm `@deepseek-ai/dsh`, ou CLI bundlé dans l'application Desktop
DeepSeek Harness), avec le profil ACP `dsh --profile acp`
(ACP v1 sur stdio ; `stdout` est réservé au protocole). Le profil ACP
officiel annonce `sessionCapabilities: { close, list, resume }`, pas de
`session/load`, pas de modes ACP, et `authMethods: []` (authentification
gérée par le harnais lui-même).

```toml
[providers.deepseek]
enabled = true
# command absent ou "auto" : détection automatique de dsh
# ordre : command explicite (fichier ou PATH) > PATH (dsh)
#         > Desktop bundlé (source desktop) :
#           %LOCALAPPDATA%\Programs\DeepSeek Harness\resources\runtime\cli\bin\dsh.cmd (Windows)
#           ~/.local/bin/dsh et ~/Applications/DeepSeek Harness.app/.../dsh (Unix)
#           /usr/local/bin/dsh et /Applications/DeepSeek Harness.app/.../dsh (macOS)
# command = "dsh"
# args omis = ["--profile", "acp"] (+ "--patch <overlay>" auto si compte
# Desktop connecté, voir Authentification) ; un args explicite remplace tout
# args = ["--profile", "acp"]
# Un `--patch` sans chemin (saisi par erreur dans /setup) est réparé en mode
# auto : le chemin de l'overlay y est inséré si le compte Desktop est
# connecté, sinon le token `--patch` nu est retiré (sinon `dsh` échoue au
# démarrage : "option '--patch <path>' argument missing").
```

- **Installation** : `npm install -g @deepseek-ai/dsh` (prérequis :
  Node.js/npm ; le harnais est en preview officielle), ou l'application
  **Desktop DeepSeek Harness**, qui bundle le même CLI hors `PATH` :
  `%LOCALAPPDATA%\Programs\DeepSeek Harness\resources\runtime\cli\bin\dsh.cmd`
  sous Windows (un `.cmd`, pas un `.exe`), `~/.local/bin/dsh` sur Linux et
  `/usr/local/bin/dsh` sur macOS, plus le bundle
  `DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh`. Le menu
  « Manage dsh Command » de l'app Desktop peut aussi enregistrer `dsh`
  dans le `PATH` de l'utilisateur. Vérifier la présence du binaire avec
  `dsh --version` et `dsh --profile acp --help`.
- **Authentification** : le harnais gère seul ses credentials ; Rucher ne
  lit, ne copie ni ne journalise aucun secret.
  - `DEEPSEEK_API_KEY` dans l'environnement du serveur Rucher (héritée par
    le processus enfant), ou dans `$DSH_HOME/.env`
    (`DSH_HOME` vaut `~/.dsh` par défaut) ;
  - ou store `$DSH_HOME/.credentials.yaml`, écrit par `dsh web`
    (**Settings → Models**) lors de la configuration d'un fournisseur.
  - La sonde `rucher doctor`/`rucher setup` ne teste que la présence :
    variable non vide, clé non vide dans `.env`, ou fichier de credentials
    non vide (`metadata` uniquement, contenu jamais lu ni journalisé).
  - En l'absence d'identifiants, un tour échoue avec un message
    actionnable (`DEEPSEEK_API_KEY`, `~/.dsh/.env`, `dsh web` Settings →
    Models) ; Rucher ne tente aucun `authenticate` inventé (`authMethods`
    est vide).
  - **Compte Desktop connecté** : si `$DSH_HOME/.credentials.yaml` contient
    un enregistrement `deepseek-account-platform/default` avec token (le
    login compte de l'app Desktop), le profil `acp` par défaut — qui vise
    `deepseek-official` avec une clé API possiblement invalide — ferait
    échouer les tours (« Authentication Fails, Your api key ... is invalid »).
    En mode auto uniquement (`command` absent/`"auto"` **et** `args` omis),
    Rucher ajoute alors automatiquement
    `--patch $DSH_HOME/rucher-acp-account.patch.yml` : un overlay sans
    secret basculant `agent-default-model` **et** `acp` sur
    `provider: deepseek-account` avec le modèle du profil desktop
    (`profiles/desktop/cordis.patch.yml`, repli `deepseek-flash`).
    L'overlay désactive aussi le provider API key `llm-deepseek`
    (`- id: llm-deepseek, disabled: true`) : ses modèles `deepseek-official`
    ne sont plus exposés. Les threads existants ayant sélectionné un modèle
    explicite `["deepseek-official", X]` sont remappés automatiquement au
    démarrage de session vers `["deepseek-account", X]` (et le catalogue ne
    liste plus les modèles officiels), pour ne pas rebasculer sur la clé
    invalide malgré le patch. L'overlay est (ré)écrit seulement si son
    contenu change ; les profils
    et la configuration DSH existants ne sont jamais modifiés. L'auto-patch
    n'ajoute `--patch <fichier>` que si aucun patch valide n'est fourni ;
    des `args` explicites valides restent respectés. Un `--patch` incomplet
    (sans chemin, ou `--patch=` vide — par erreur de saisie dans `/setup`)
    est réparé/injecté en mode auto, ou retiré si aucun overlay n'est
    disponible, pour éviter l'échec au démarrage de `dsh`.
- **Modèles & variants** : `deepseek-default` côté Rucher conserve le
  modèle actif configuré côté DSH. Le catalogue `provider.models` est
  dynamique (`configOptions` de `session/new`, cache court) : l'option
  `model` expose des modèles groupés par fournisseur, dont les valeurs
  opaques (chaînes JSON, ex. `["deepseek-official","deepseek-v4-pro"]`)
  sont conservées telles quelles comme ids de modèles. Les niveaux
  `reasoning_effort` (catégorie `thought_level`) sont exposés comme
  variants ; la valeur `""` (défaut du fournisseur) est ignorée comme
  variant. La sélection passe par `session/set_config_option` (`model`
  puis `reasoning_effort`), qui renvoie le nouvel état complet.
- **Modes** : DSH n'expose **aucun mode ACP** — seul le mode `Auto` de
  Rucher est annoncé (jamais `ReadOnly` ni `FullAccess`, qui seraient
  mensongers). Les demandes d'approbation passent donc par outil, via
  `session/request_permission` (choix `allow_once`/`reject_once`). Le
  harnais a sa propre variable `DSH_PERMISSION_MODE` (défaut
  `workspace-write`) : `danger-full-access` désactive les approbations
  côté DSH ; elle est **hors** des modes Rucher et n'est jamais posée ni
  surchargée par Rucher.
- **Reprise** : `session/resume` (annoncée par l'agent) restaure l'état
  sans replay d'historique ; `session/load` n'existe pas chez DSH et
  n'est jamais tenté. Le shutdown envoie `session/close` (annoncé)
  avant l'arrêt du processus.
- **Limites** : pas de `session/load`/replay au-delà de `session/resume` ;
  pas de plans, commandes disponibles, terminaux ni élicitation annoncés
  par le profil ACP officiel ; pas de sous-agents ACP (le profil n'émet
  pas `subagent_update`, `subagents = false`) ; `conversation_rollback =
  false` : `thread.rollback` et `thread.rewind` passent par reconstruction
  de contexte (handoff), comme pour les autres providers ACP sans
  rollback natif.

## Grok Build (ACP)

Rucher pilote **Grok Build** (xAI, CLI `grok`) via sa commande ACP
`grok agent stdio` (ACP v1 sur stdio).

```toml
[providers.grok]
enabled = true
# command absent ou "auto" : détection automatique de grok
# ordre : command explicite > PATH (grok) > $GROK_HOME/bin/grok(.exe)
#         > ~/.grok/bin/grok(.exe) (source user-install)
# command = "grok"
# args omis = ["agent", "stdio"] ; un args explicite remplace tout le défaut
# (--model/--always-approve/--yolo/--permission-mode vont après "agent", avant "stdio")
# args = ["agent", "--always-approve", "stdio"]   # FullAccess opt-in explicite
```

- **Installation** : `curl -fsSL https://x.ai/cli/install.sh | bash` (macOS/Linux),
  `irm https://x.ai/cli/install.ps1 | iex` (Windows PowerShell), ou
  `npm install -g @xai-official/grok`. Le binaire arrive souvent dans
  `~/.grok/bin`.
- **Authentification** : après `initialize`, l'agent annonce ses `authMethods`
  (`xai.api_key` si `XAI_API_KEY`/BYOK, `cached_token` si login en cache via
  `grok login`, et une méthode interactive `grok.com`/`oidc`). Un appel
  `authenticate` est **obligatoire** avant `session/new`/`session/prompt`,
  sinon les opérations de session sont rejetées. Rucher choisit :
  `xai.api_key` si `XAI_API_KEY` est définie non vide et annoncée, sinon
  `cached_token` si annoncée, sinon aucun appel (le `session/new` renverra
  alors l'erreur d'auth). L'appel envoie toujours `_meta: { "headless": true }`.
  La variable `RUCHER_GROK_AUTH_METHOD` force la méthode via
  `with_auth_method`. Se connecter : `grok login` (ou `grok login --device-auth`
  en SSH/headless), ou définir `XAI_API_KEY`. La sonde `rucher doctor`/`setup`
  teste la présence de `XAI_API_KEY` ou d'un `$GROK_HOME/auth.json` non vide
  (`metadata` uniquement, contenu jamais lu ni journalisé).
- **Modèles & variants** : `grok-default` côté Rucher conserve le modèle par
  défaut de Grok. Le catalogue `provider.models` est dynamique
  (`configOptions` de `session/new` : `model`, catégorie `model`, et
  `reasoning_effort`, catégorie `thought_level`, valeurs `low`/`medium`/`high`/
  `xhigh`) ; la sélection passe par `session/set_config_option`.
- **Modes (`RuntimeMode` → mode ACP)** :

  | Rucher | Grok Build | Comportement |
  |---|---|---|
  | `ReadOnly` | `plan` | Exigé : erreur explicite si la surface de modes est absente ou `plan` non proposé (jamais de mode permissif silencieux). |
  | `AutoAcceptEdits` | `acceptEdits` (repli `default`/`agent`) | Éditions approuvées automatiquement. |
  | `Auto` | `default` (repli `ask`/`agent`) | Approbations demandées selon la politique Grok. |
  | `FullAccess` | `bypassPermissions` | **Non proposé par défaut** ; exposé seulement si les args contiennent `--always-approve`, `--yolo` ou `--permission-mode=bypassPermissions` (ou la paire) — le flag process reste l'opt-in. |

  Les modes peuvent arriver via l'option `mode` des `configOptions`
  (`session/set_config_option`) ou via `modes.availableModes`
  (`session/set_mode`) ; Rucher préfère la première surface.
- **Reprise** : `resume = true` (reprise générique ACP `session/resume` →
  `session/load` → `session/new` selon les capacités annoncées, repli
  uniquement sur session introuvable) ; `dynamic_models = true`,
  `subagents = false`, `conversation_rollback = false`.
- **Limites** : Grok n'expose pas de surface de modes native complète selon
  les versions (les modes passent par la surface ACP adaptée, quand elle
  existe) ; `thread.rollback`/`thread.rewind` passent par reconstruction de
  contexte (handoff, session provider invalidée), comme pour les autres
  providers ACP sans rollback natif.

## Kimi Code (ACP)

Rucher pilote **Kimi Code** (Moonshot, CLI `kimi`) via sa commande ACP
`kimi acp` (ACP v1 sur stdio ; `loadSession: true`,
`sessionCapabilities: {list, resume, close, delete, fork, additionalDirectories}`,
`promptCapabilities.image: true`).

```toml
[providers.kimi]
enabled = true
# command absent ou "auto" : détection automatique de kimi
# ordre : command explicite > PATH (kimi)
#         > $KIMI_INSTALL_DIR/bin/kimi(.exe) si défini, sinon ~/.kimi-code/bin/kimi(.exe)
#         (Windows : %USERPROFILE%\.kimi-code\bin\kimi.exe), et ~/.local/bin/kimi (Unix)
# command = "kimi"
# args omis = ["acp"] ; un args explicite remplace tout le défaut
# args = ["acp"]
```

- **Installation** : `curl -fsSL https://code.kimi.com/kimi-code/install.sh | bash`,
  Windows PowerShell `irm https://code.kimi.com/kimi-code/install.ps1 | iex`
  (Git for Windows requis), ou `npm install -g @moonshot-ai/kimi-code`
  (Node 22.19+). Le binaire arrive sous `~/.kimi-code/bin`.
- **Authentification** : `kimi login` (OAuth device flow) se lance **dans un
  terminal** — la méthode annoncée est de type `terminal` et Rucher ne
  l'appelle jamais via `authenticate`. Credentials dans
  `$KIMI_CODE_HOME/credentials/*.json` (`KIMI_CODE_HOME` vaut `~/.kimi-code`
  par défaut), ou provider configuré dans `$KIMI_CODE_HOME/config.toml`
  (`[providers.*]` avec `api_key` ou `api_key_env`), ou paire d'env
  `KIMI_MODEL_NAME` + `KIMI_MODEL_API_KEY` (les deux non vides). `KIMI_API_KEY`
  seul est ignoré par la CLI actuelle et n'est pas présenté comme suffisant.
  `session/new`/`session/prompt` non authentifiés échouent en `-32000`
  (`AUTH_REQUIRED`) avec un message actionnable (`kimi login`, config
  provider, paire d'env). La sonde `rucher doctor`/`setup` teste la présence
  (env, au moins un `.json` non vide dans `credentials/`, `[providers.*]`
  avec `api_key`/`api_key_env` non vide parse via TOML) sans jamais lire ni
  journaliser de secret.
- **Modèles & variants** : `kimi-default` côté Rucher conserve le modèle par
  défaut de Kimi. Le catalogue `provider.models` est dynamique
  (`configOptions` de `session/new` : `model`, catégorie `model` ; `thinking`,
  catégorie `thought_level`, valeurs `off`/`on` ou `off`/`low`/`high`/`max`
  selon le modèle) ; la sélection passe par `session/set_config_option`.
- **Modes (`RuntimeMode` → mode ACP)** :

  | Rucher | Kimi Code | Comportement |
  |---|---|---|
  | `ReadOnly` | `plan` | Exigé : erreur explicite si `plan` absent ou surface de modes absente. |
  | `AutoAcceptEdits` | `yolo` (repli `default`) | Auto-approuve les opérations courantes, demande encore pour les actions sensibles. |
  | `Auto` | `default` (repli sûr `plan` **averti**) | Approbations manuelles ; si `default` absent, repli `plan` avec avertissement. |
  | `FullAccess` | `auto` (repli `yolo`) | Approuve automatiquement les opérations sensibles (deny rules honorées côté Kimi). |

  Les modes peuvent arriver via l'option `mode` des `configOptions`
  (catégorie `mode`) et/ou les `modes.availableModes` top-level : Rucher
  utilise `session/set_config_option` si l'option mode existe, sinon
  `session/set_mode`.
- **Reprise** : `resume = true`, `dynamic_models = true`,
  `subagents = false`, `conversation_rollback = false` (reprise générique
  ACP `session/resume`/`session/load` selon les capacités annoncées).
- **Limites** : l'authentification `kimi login` est terminale (pas de
  `authenticate` côté Rucher) ; `thread.rollback`/`thread.rewind` passent par
  reconstruction de contexte (handoff), comme pour les autres providers ACP
  sans rollback natif.

## Muse Code (ACP)

Rucher pilote **Muse Code** — produit **Meta Platforms** (pas Amazon) —
via le CLI `muse` et sa commande ACP `muse acp` (ACP v1 sur stdio).

```toml
[providers.muse]
enabled = true
# command absent ou "auto" : détection automatique de muse
# ordre : command explicite > PATH (muse) > $MUSE_INSTALL_DIR/muse(.exe)
#         ou $MUSE_INSTALL_DIR/bin/muse(.exe)
#         > ~/.local/bin/muse (Unix) / %LOCALAPPDATA%\Programs\muse\muse.exe (Windows)
# command = "muse"
# args omis = ["acp"] ; un args explicite remplace tout le défaut
# args = ["acp", "--trust-workspace"]
```

- **Installation** : macOS/Linux `curl -fsSL https://dev.meta.ai/install.sh | bash` ;
  Windows PowerShell `irm https://dev.meta.ai/install.ps1 | iex`. Le binaire
  arrive sous `~/.local/bin/muse` (Unix) ou
  `%LOCALAPPDATA%\Programs\muse\muse.exe` (Windows) ; `MUSE_INSTALL_DIR`
  peut déplacer l'installation.
- **Options** : après `acp`, `--trust-workspace` (skills/règles + réglages
  MCP), `--model`, `--no-session-log`, `--disable-request-user-input`,
  `-c KEY=VALUE`. Les flags d'approbation (`--yolo`, `--approval-mode`) sont
  **refusés** côté `muse acp` : l'approbation se choisit par mode de session.
- **Authentification** : `muse login` (device code) au terminal,
  `muse auth set` (clé API Meta) ou `META_API_KEY` dans l'environnement du
  serveur Rucher. Credential sauvegardé dans `~/.config/muse/auth.json`
  (schéma v1, map `providers`) — ordre de résolution respecté par la sonde :
  `MUSE_AUTH_PATH`, puis `XDG_CONFIG_HOME/muse/auth.json`, puis
  `$HOME/.config/muse/auth.json` / `%USERPROFILE%\.config\muse\auth.json`.
  Après `muse logout`, le fichier subsiste mais `providers` est vidé : la
  sonde vérifie donc que `providers` est un **objet non vide** (JSON parsé,
  valeurs jamais lues ni journalisées). Côté ACP, l'agent n'annonce qu'une
  méthode de login (URL d'elicitation non supportée par Rucher) : Rucher
  guide vers `muse login` au terminal et n'appelle jamais `authenticate`
  automatiquement. Une session refusée (« log in to Muse before opening a
  session », ou `-32000`) devient une erreur actionnable.
- **Modèles & variants** : `muse-default` côté Rucher conserve le modèle par
  défaut de Muse. Le catalogue `provider.models` est dynamique
  (`configOptions` `model`, catégorie `model`, et effort
  `effort`/`reasoning_effort`, catégorie `thought_level`) ; la sélection
  passe par `session/set_config_option`.
- **Modes (`RuntimeMode` → mode ACP)** :

  | Rucher | Muse Code | Comportement |
  |---|---|---|
  | `Auto` | `onRequest` (repli `promptUnmatched`, `askFirst`, `agent`) | Sans surface/valeur de mode : aucun changement (le défaut Muse est déjà `onRequest`/`promptUnmatched`). |
  | `FullAccess` | `allowAll` (repli `yolo`) | **Exigé** : erreur explicite si aucune surface/valeur n'est trouvée (jamais laisser croire que FullAccess est actif). |
  | `ReadOnly`, `AutoAcceptEdits` | — | **Non supportés** (pas de mode lecture seule/plan ni d'édition spécifique) : seuls `Auto`/`FullAccess` sont exposés. |

  Les valeurs officielles sont `allowAll`, `promptUnmatched`, `onRequest`,
  `denyUnmatched` (alias `askFirst`, `denyUnlisted`, `yolo` tolérés
  s'ils apparaissent). Application via l'option `mode` des `configOptions`
  (`session/set_config_option`) sinon `session/set_mode`.
- **Reprise** : `resume = true`, `dynamic_models = true`,
  `subagents = false`, `conversation_rollback = false`. L'agent annonce
  list/resume/load (avec replay) mais **pas de `session/close`** : Rucher ne
  le force jamais.
- **Limites** : pas de mode lecture seule (un plan Muse n'empêche pas les
  écritures comme chez les autres providers) ; `thread.rollback`/
  `thread.rewind` passent par reconstruction de contexte (handoff), comme
  pour les autres providers ACP sans rollback natif.

## GitHub Copilot (ACP)

Rucher pilote **GitHub Copilot CLI** via sa commande ACP
`copilot --acp --stdio` (ACP v1, public preview, sur stdio).
`--acp --port` serait TCP et est inutilisable ici.

```toml
[providers.copilot]
enabled = true
# command absent ou "auto" : détection automatique de copilot
# ordre : command explicite > PATH (copilot) > ~/.local/bin/copilot (Unix)
# command = "copilot"
# args omis = ["--acp", "--stdio"] ; un args explicite remplace tout le défaut
# args = ["--acp", "--stdio", "--effort=high"]
```

- **Installation** : `npm install -g @github/copilot` (Node 22+),
  `winget install GitHub.Copilot` (Windows), `brew install --cask copilot-cli`,
  ou le script Unix `curl -fsSL https://gh.io/copilot-install | bash`
  (binaire sous `$HOME/.local/bin/copilot`). Options serveur possibles via
  `args` : `--effort=low|medium|high|xhigh|max`, `--available-tools`,
  `--excluded-tools`, `--sandbox`/`--no-sandbox`.
- **Authentification** (ordre documenté par GitHub) : variable d'env
  `COPILOT_GITHUB_TOKEN` (recommandé), `GH_TOKEN` ou `GITHUB_TOKEN` non vide
  — seuls les PAT fine-grained (`github_pat_`) et les jetons `gho_`/`ghu_`
  sont supportés, les PAT classiques `ghp_` sont **refusés** par GitHub —,
  sinon login sauvegardé (`copilot login`, OAuth device/browser ; stocké
  dans le keychain OS ou en clair dans `~/.copilot/config.json`,
  `$COPILOT_HOME/config.json` si `COPILOT_HOME` est défini), sinon
  `gh auth token` en repli. Côté ACP, une session non authentifiée échoue
  (« Authentication required », souvent `-32000`) et Rucher affiche un
  message actionnable (`copilot login` / `--device-code`, variables,
  `gh auth login`) ; aucun `authenticate` n'est appelé automatiquement. La
  sonde `rucher doctor`/`setup` teste la présence (env non vide — nom de la
  variable seulement — ou login dans `config.json` : `loggedInUsers` non
  vide ou `copilot_tokens` non vide, parsé sans jamais journaliser de secret).
- **Modèles & variants** : `copilot-default` côté Rucher conserve le modèle
  par défaut de Copilot. Le catalogue `provider.models` est dynamique
  (`configOptions` de `session/new`/`load` : `model`, `reasoning_effort`
  catégorie `thought_level`, `mode`, `allow_all`, `agent`) ; la sélection
  passe par `session/set_config_option`.
- **Modes (`RuntimeMode` → mode ACP + `allow_all`)** : les identifiants de
  modes Copilot sont des URLs ACP —
  `https://agentclientprotocol.com/protocol/session-modes#agent|#plan|#autopilot`
  (formes courtes `agent`/`plan`/`autopilot`/`interactive` aussi acceptées
  en matching). Il n'y a **pas** de mode édition spécifique : `AutoAcceptEdits`
  n'est pas exposé.

  | Rucher | Copilot | Comportement |
  |---|---|---|
  | `ReadOnly` | mode `#plan` + `allow_all = off` | `plan` **exigé** (erreur explicite si surface absente ou `plan` absent) ; `allow_all` éteint avant/avec le mode (si déjà `off`, aucun envoi). |
  | `Auto` | mode `#agent` (repli `#interactive`) + `allow_all = off` | Si pas de surface de modes, le défaut Copilot est laissé ; `allow_all` éteint s'il est `on`. |
  | `FullAccess` | mode `#agent` (repli `#interactive`) + `allow_all = on` | `allow_all` **requis** : erreur explicite s'il est absent (ne jamais prétendre FullAccess) ; le mode agent est appliqué avant d'allumer `allow_all`. |

  `autopilot` n'est **pas** utilisé : il contrôle la continuation autonome,
  pas les permissions. Le mode passe par l'option `mode` des `configOptions`
  (`session/set_config_option`, configId `mode`) si elle existe, sinon
  `session/set_mode` ; `allow_all` passe toujours par
  `session/set_config_option { configId: "allow_all", value: "on"|"off" }`.
- **Reprise** : `resume = true`, `dynamic_models = true`,
  `subagents = false`, `conversation_rollback = false` (load/resume/close
  selon les capacités annoncées par la version installée).
- **Limites** : ACP Copilot est en **public preview** (les surfaces
  `configOptions`/`modes` peuvent varier selon les versions) ;
  `thread.rollback`/`thread.rewind` passent par reconstruction de contexte
  (handoff), comme pour les autres providers ACP sans rollback natif.

## Z.ai ZCode (ACP)

Rucher pilote **Z.ai ZCode** via le pont ACP communautaire
`zcode-acp-server` : le CLI ZCode n'a **pas** de mode ACP natif (feature
request ouverte côté Z.ai) ; le pont (package npm, Node.js >= 24 requis)
lance `zcode app-server --stdio` en dessous et traduit vers ACP. Rucher
ne résout que le pont — c'est lui qui auto-découvre le CLI ZCode :
`ZCODE_BIN` > `zcode` dans le `PATH` > bundle Desktop
(`%LOCALAPPDATA%\Programs\ZCode\resources\glm\zcode.cjs` sous Windows,
`/Applications/ZCode.app/Contents/Resources/glm/zcode.cjs` sur macOS,
`/opt/ZCode/resources/glm/zcode.cjs` ou `/usr/lib/zcode/glm/zcode.cjs`
sous Linux).

```toml
[providers.zcode]
enabled = true
# command absent ou "auto" : détection automatique de zcode-acp-server
# ordre : command explicite (fichier ou PATH) > PATH (zcode-acp-server)
#         > shim npm Windows %APPDATA%\npm\zcode-acp-server.cmd (source npm)
#         > ~/.local/bin/zcode-acp-server (Unix, source user-install)
# command = "zcode-acp-server"
# args omis = [] (le pont se lance sans argument ; alternative manuelle :
# command = "zcode-acp", args = ["server"])
```

- **Installation** : `npm install -g zcode-acp-server` (Node.js >= 24),
  plus ZCode Desktop ou le CLI ZCode en dessous (auto-découvert par le
  pont, ou `ZCODE_BIN` explicite). Vérifier le pont avec
  `zcode-acp-server --help` (ou la commande configurée).
- **Authentification** : le pont annonce **une seule méthode agent**
  `zcode-credentials` ; `authenticate({ methodId: "zcode-credentials" })`
  est une vérification de disponibilité (credentials présents → `{}`, sinon
  erreur `-32000` actionnable). Rucher l'appelle automatiquement après
  `initialize` si elle est annoncée (sans `_meta`, méthode forçable via
  `RUCHER_ZCODE_AUTH_METHOD`). Les credentials viennent de ZCode
  Desktop/CLI (`$ZCODE_HOME/v2/config.json`, `provider_config.json`,
  `credentials.json` ; `ZCODE_HOME` vaut `~/.zcode` par défaut) ou d'un
  compte privé du pont créé par `zcode-acp setup --provider zai|bigmodel`
  (`$ZCODE_HOME/v2/acp-accounts.json`, owner-only). Aucun login interactif
  côté éditeur. La sonde `rucher doctor`/`setup` teste seulement la
  présence d'un fichier non vide (`metadata` uniquement, contenu jamais
  lu ni journalisé).
- **Modèles & variants** : `zcode-default` côté Rucher conserve le modèle
  par défaut de ZCode. Le catalogue `provider.models` est dynamique
  (`configOptions` de `session/new` : `model`, catégorie `model`, dont les
  valeurs opaques `providerId\modelId` sont conservées telles quelles ;
  `thought`, catégorie `thought_level`, variants d'effort) ; la sélection
  passe par `session/set_config_option`. Un `_meta.zcode.providers`
  éventuel est ignoré.
- **Modes (`RuntimeMode` → mode ACP)** :

  | Rucher | ZCode | Comportement |
  |---|---|---|
  | `ReadOnly` | `plan` | **Exigé** : erreur explicite si la surface ou `plan` est absent. `plan` restreint écritures/commandes, sans sandbox OS strict. |
  | `AutoAcceptEdits` | `edit` (repli `build`) | Éditions du workspace typiquement auto-approuvées, le reste suit `build`. |
  | `Auto` | `build` (repli `guarded`) | Défaut ZCode : demandes d'approbation normales. |
  | `FullAccess` | `yolo` | **Exigé** : erreur explicite si `yolo` absent (pas de repli permissif). `yolo` saute les prompts ordinaires ; deny/hooks peuvent rester. |

  Les autres valeurs connues sont `guarded` (appels ordinaires tolérants,
  commandes dangereuses demandées). `auto` est un mode **interne réservé**
  de ZCode : Rucher ne le choisit jamais. Application via l'option `mode`
  des `configOptions` (`session/set_config_option`) sinon les modes
  top-level (`session/set_mode`).
- **Reprise** : `resume = true`, `dynamic_models = true`,
  `subagents = false`, `conversation_rollback = false` (`loadSession`/
  resume/close selon les capacités annoncées par le pont).
- **Limites** : pont **communautaire** (pas un mode ACP natif de ZCode) —
  les surfaces exposées peuvent varier avec ses versions ; `plan` n'est
  pas un sandbox OS strict ; `thread.rollback`/`thread.rewind` passent par
  reconstruction de contexte (handoff), comme pour les autres providers
  ACP sans rollback natif.

## Agents spécialisés

Rucher embarque un catalogue d'agents spécialisés sélectionnables pour chaque thread
(champ **Agent** de `Ctrl+N`, modifiable via `Ctrl+M`) : un rôle (instructions intégrées),
un mode d'exécution par défaut et, pour `orchestrator`, la capacité à déléguer des
sous-tâches à d'autres agents pendant le run.

`rucher doctor` (texte et `--json`) valide aussi la section `[agents.*]` — syntaxe TOML,
catalogue et agents personnalisés (id/instructions ou `instructions_file`), provider référencé disponible et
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
instructions_file = "consignes/explorer.md"  # alias : instructionsFile ; voir ci-dessous
# name = "Explorer maison"  # surcharges possibles : name, description
# description = "…"
# delegates = false         # autorise/interdit la délégation (défaut selon l'agent)
# enabled = false           # masque l'agent du catalogue (sélection et délégation)
```

- Les `instructions` utilisateur sont **ajoutées** à la suite des instructions intégrées
  de l'agent (bloc « Consignes personnalisées »), jamais en remplacement.
- `instructions_file` désigne un fichier texte dont le contenu est **ajouté de la même
  façon** : après les instructions intégrées, puis après `instructions` inline si les deux
  sont renseignés (un seul bloc « Consignes personnalisées », inline puis contenu du
  fichier, joints par une ligne vide). Un chemin **relatif** est résolu par rapport au
  répertoire contenant `config.toml` ; un chemin **absolu** est accepté tel quel (`~` n'est
  pas développé). Le fichier est relu à chaque construction du catalogue — au démarrage
  du serveur et lors d'un rechargement à chaud via `/setup` (`config.update`) —, son BOM
  UTF-8 éventuel et ses espaces de bord sont retirés, et un contenu vide est traité comme
  absent. Un fichier manquant, illisible ou non UTF-8 produit une erreur de configuration
  explicite nommant l'agent et le chemin. En TOML sous Windows, préférez une chaîne
  littérale à quotes simples, ex. `instructions_file = 'D:\mon\chemin\coder.md'`, ou des
  barres obliques (`D:/mon/chemin/coder.md`) : une chaîne basique entre quotes doubles y
  exigerait `\\` pour chaque antislash.
- Un agent **personnalisé** (id hors catalogue intégré) exige des `instructions` non vides
  **ou** un `instructions_file` au contenu non vide ;
  son id doit respecter `[a-z0-9][a-z0-9_-]*` (64 caractères maximum), son `name` vaut
  l'id par défaut et `delegates = false` par défaut :

```toml
[agents.rust-expert]
instructions = "Expert Rust : explique les choix d'ownership et propose des tests."
```

### Résolution provider/modèle/mode

- **Thread racine** : le provider, le modèle, le variant et le mode sont ceux du thread.
  `Ctrl+N`, `/new` et la commande palette « Nouveau thread » créent immédiatement le
  thread avec l'agent `orchestrator` (ou l'agent nommé par `/new <agent>`), en
  préremplissant provider/modèle/variant/mode depuis les défauts des Paramètres
  surchargés par la configuration de l'agent (modèle/variant résolus via le catalogue
  du provider). Le formulaire de choix reste disponible via `/new --choisir` ou la
  commande palette « Nouveau thread (choisir agent / modèle / worktree) » ; le thread
  reste ensuite librement modifiable avec `/model` ou `Ctrl+M`, et `Maj+Tab` passe à
  l'agent suivant en appliquant ses défauts configurés (provider/modèle/variant/mode).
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
- La configuration `[agents.*]` est relue **au démarrage du serveur** et à chaud via
  `/setup` dans la TUI (`config.update` réécrit le fichier et recharge le catalogue
  sans redémarrage) ; un run interrompu par l'arrêt du serveur n'est pas repris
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
