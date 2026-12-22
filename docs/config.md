# Configuration

Fichier : `~/.config/rucher/config.toml` (surcharge : variable `RUCHER_CONFIG`).
Données : `~/.rucher` (surcharge : `RUCHER_HOME`), base SQLite `rucher.db`, worktrees dans `worktrees/`.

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

## Serveur

```toml
# valeurs par défaut
host = "127.0.0.1"
port = 7878
```

`rucher serve` écrit `~/.rucher/server.json` (`port`, `pid`, `adminToken`).
