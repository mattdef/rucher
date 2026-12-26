# Configuration

Fichier : `~/.config/rucher/config.toml` (surcharge : variable `RUCHER_CONFIG`).
Données : `~/.rucher` (surcharge : `RUCHER_HOME`), base SQLite `rucher.db`, worktrees dans `worktrees/`.

## Configuration automatique

`rucher setup` détecte les agents installés (Codex CLI, OpenCode, Mistral Vibe) et écrit
un `config.toml` minimal avec `enabled = true` pour chacun :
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

`rucher doctor` affiche la source retenue (`config`, `path`, `windows-alias`, `windows-store`, `macos-app`).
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

## Serveur

```toml
# valeurs par défaut
host = "127.0.0.1"
port = 7878
```

`rucher serve` écrit `~/.rucher/server.json` (`port`, `pid`, `adminToken`).

## TUI (keybindings et thème)

Les réglages d'interface sont locaux au client, dans `~/.config/rucher/` (surcharge :
`RUCHER_CONFIG_DIR`) :

- `keybindings.toml` : `[keys]` associe un nom d'action à une touche, par ex.
  `palette = "ctrl+k"`, `newThread = "ctrl+n"`, `switchProject = "ctrl+e"`,
  `newline = "shift+enter"`, `diff = "d"`.
  Par défaut `newline` est `shift+enter` (`Ctrl+Entrée` et `Alt+Entrée` fonctionnent aussi).
  Les noms d'actions sont listés dans l'aide (`?`) et dans `crates/tui/src/keymap.rs`.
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

Les défauts de nouveau thread (provider/modèle/mode/worktree, comportement de suivi
`queue`/`steer`) se règlent dans l'écran Paramètres de la TUI (`s` dans un panneau ou via la
palette) et sont persistés côté serveur.
