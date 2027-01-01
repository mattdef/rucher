# Rucher

Rucher est un workspace Rust produisant un binaire unique `rucher` : serveur local propriétaire de l'état, providers d'agents de code (ACP, Codex, `fake`) et TUI terminal.

## Démarrage rapide

```sh
cargo install --path apps/rucher
# ou binaire précompilé depuis les releases GitHub (Windows/Linux/macOS) :
cargo binstall --manifest-path apps/rucher/Cargo.toml rucher
# en développement / démo avec le provider fake :
RUCHER_FAKE_PROVIDER=1 rucher          # démarre un serveur local si besoin puis ouvre la TUI
```

Autres commandes :

```sh
rucher serve [--host 127.0.0.1] [--port 7878] [--log-file <chemin>] [--log-level info]
rucher pair                              # génère un code de pairing local (TTL 5 min, usage unique)
rucher attach <hôte:port> --pair <code>  # ou --token <jeton>
rucher doctor                            # diagnostic actionnable (outils, config, auth, sandbox, suggestions)
rucher doctor --json                     # même diagnostic en JSON structuré (scripting)
rucher setup [--dry-run] [--force]       # détecte les agents et écrit config.toml
rucher completions <bash|zsh|fish|powershell|elvish>  # script de complétion shell
rucher project add <chemin>              # enregistre un dépôt Git ou un répertoire local (idempotent)
rucher project list                      # liste les projets (type git/local)
```

`rucher` sans sous-commande démarre le serveur local s'il n'y en a pas déjà un (sinon
s'attache au serveur existant via `~/.rucher/server.json`) puis ouvre la TUI. Le répertoire
courant de lancement est enregistré comme projet par défaut (racine Git si dépôt) et
devient le projet courant ; `Ctrl+E` permet de changer de projet, et seuls les threads du
projet courant sont affichés. Un projet peut aussi être ajouté directement dans la TUI
avec `Ctrl+P` (saisie du chemin d'un dépôt Git **ou d'un répertoire local**).

- **Dépôt Git** : worktree par thread optionnel (`Ctrl+N`), checkpoints/rollback, diff,
  commit, push et PR disponibles.
- **Répertoire local** (sans Git) : l'agent travaille directement dans le répertoire
  (aucun worktree, pas de checkpoints/diff/commit/push/PR Git ; la TUI l'indique et
  désactive le worktree).

Configuration : `~/.config/rucher/config.toml` (voir [docs/config.md](docs/config.md)).
Données : `~/.rucher` (base SQLite, `server.json`, worktrees). Sécurité : [docs/security.md](docs/security.md).
Service, logs, accès distant et paquets : [docs/ops.md](docs/ops.md).

## TUI

Raccourcis clavier, panneaux, palette/recherche, revue, organisation et limites :
voir [docs/tui.md](docs/tui.md).

## Architecture

```
apps/rucher        binaire unique (serve, attach, pair, doctor, setup)
crates/protocol    JSON-RPC 2.0 versionné (v2) et DTOs partagés
crates/core        domaine pur : ThreadState, Command, decide, Event, Effect
crates/store       SQLite (WAL, migrations, projections, outbox, rétention)
crates/providers   capacités, registre, fake, ACP (OpenCode, Vibe, Antigravity, Claude via adaptateur officiel, DeepSeek Harness, Grok Build, Kimi Code, Muse Code, GitHub Copilot, Z.ai ZCode via pont communautaire), Codex, supervision, JSON-RPC stdio
crates/vcs         git/gh : worktrees, diff, commit/push/PR, checkpoints/rollback
crates/server      orchestrateur, workers d'effets, runtime providers, VCS, RPC/auth
crates/client      client WebSocket asynchrone (notifications, reconnexion)
crates/tui         TUI ratatui/crossterm (modules effects/render découpés en sous-modules)
```

## Développement

```sh
cargo check --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo audit                    # base RustSec (dépendances)
cargo deny check               # licences, bans, sources et avis RustSec (deny.toml)
cargo bench -p rucher-core --bench decide -- --quick
cargo bench -p rucher-store --bench store -- --quick
cargo bench -p rucher-tui --bench markdown -- --quick   # micro-benchmarks criterion
cargo bench -p rucher-tui --bench render -- --quick     # rendu transcript complet (2000 messages, harnais render_bench)
bash scripts/real-provider-smoke.sh   # sondes réelles installées (catalogues/handshakes)
RUCHER_SMOKE_TURNS=1 bash scripts/real-provider-smoke.sh  # + tours LLM simples
cargo run -p rucher -- --version
```

Prérequis : Rust stable `1.99.1` (épinglé par `rust-toolchain.toml` et lu par la CI), `git` ; `gh` optionnel pour les PR.

Performance : baseline et relevés avant/après optimisations (benches store/TUI,
latence RPC sous flux, procédure RSS) dans [docs/PERF_BASELINE.md](docs/PERF_BASELINE.md) ;
plan et décisions dans [docs/TODO_OPTIMIZATIONS.md](docs/TODO_OPTIMIZATIONS.md).

## État / limites connues

- Version 0.4.6 : création directe de thread par `Ctrl+N`/`/new [agent]` avec `orchestrator` et les défauts configurés (provider, modèle/variant via le catalogue `provider.models` avec repli statique, mode, worktree), formulaire conservé via `/new --choisir`/palette, et changement d'agent cyclique par `Maj+Tab` avec ses provider/modèle/variant/mode configurés — voir CHANGELOG.md.
- Version 0.4.5 : optimisations de performance et de mémoire (requêtes SQL ciblées, rendu TUI fenêtré, `ThreadState` allégé, trames WS pré-sérialisées) et refactor de maintenabilité (config unifiée, descripteurs providers, découpages de modules, erreurs partagées) — voir CHANGELOG.md et docs/PERF_BASELINE.md.
- Version `0.4.4` : autocomplétion des mentions `@fichier` dans le composer de la TUI (menu filtré des fichiers du workspace, `Tab`/`Entrée` pour insérer `@chemin/relatif`, `Échap` pour fermer).
- Version `0.4.3` : références de fichiers cliquables dans le transcript (`Ctrl+clic gauche` → panneau Fichiers), option `instructions_file` pour les agents spécialisés et correctif compte Desktop DeepSeek Harness (auto-patch `deepseek-account`).
- Version `0.4.2` : détection du CLI bundlé DeepSeek Harness Desktop
  (`dsh.cmd` sous Windows, source `desktop`) et provider Z.ai ZCode via le
  pont communautaire `zcode-acp-server`.
- Version `0.4.1` : nouveaux providers ACP Claude CLI (via l'adaptateur officiel
  `claude-agent-acp`), DeepSeek Harness (`dsh --profile acp`), Grok Build
  (`grok agent stdio`), Kimi Code (`kimi acp`), Muse Code (Meta, `muse acp`) et
  GitHub Copilot (`copilot --acp --stdio`), et menu de configuration `/setup` dans
  la TUI (édition de `config.toml` avec rechargement à chaud).
- Version `0.4.0` : time travel unifié (checkpoints, rollback, rewind, fork),
  sortie de la TUI via `/exit` (`Ctrl+C` pour copier), protocole v3 (pièces jointes images
  par collage/glisser-déposer), TUI parité cœur, providers ACP (OpenCode, Mistral Vibe,
  Google Antigravity via `agy acp`) et Codex avec catalogue dynamique, sous-agents et stderr
  dans l'activité, rollback conversationnel natif Codex, rewind ACP par reconstruction de
  contexte borné, terminal PTY serveur.
- Agents spécialisés natifs : catalogue intégré (dont `orchestrator` délégant), configuration
  `[agents.<id>]`, orchestration par délégation dans le superviseur provider — voir
  [docs/config.md#agents-spécialisés](docs/config.md#agents-spécialisés).
- Expérience : streaming throttlé (deltas bufferisés au tick 120 ms + cache Markdown par
  run), ouverture externe des fichiers (`o` dans le panneau Fichiers), aide contextuelle et
  rechargement à chaud de `theme.toml`/`keybindings.toml`, `rucher setup` (config
  automatique), `rucher doctor [--json]` actionnable (auth providers, sandbox Windows,
  suggestions), benchmarks `criterion`, archives précompilées + complétions shell +
  `cargo binstall`.
- Limites principales : le rollback/rewind de checkpoint est unifié (time travel) —
  restauration exacte des fichiers depuis un snapshot de sécurité, réponse RPC seulement
  après exécution ; le rollback conversationnel natif reste réservé aux providers qui le
  supportent (Codex, fake), les autres (ACP) et les agents délégants passent par
  reconstruction de contexte (handoff, session invalidée) ; Codex `Auto` nécessite un sandbox Windows
  configuré (échec explicite sinon, `FullAccess` disponible) ; le prompt Mistral Vibe
  dépend de l'offre Mistral du compte ; voir [docs/status.md](docs/status.md) pour l'état
  détaillé, les validations réelles et [docs/tui.md](docs/tui.md#limites-connues) pour les
  limites de la TUI.
- CI Linux + Windows sur toolchain épinglée, `cargo audit`, `cargo deny`, couverture
  informative et smoke tests réels optionnels (`workflow_dispatch` self-hosted) ; macOS
  best-effort non couvert par la CI. Releases : archives + `SHA256SUMS` + bundle de
  manifestes Homebrew/Scoop/winget/AUR (`docs/ops.md`).

## Licence

MIT — voir [LICENSE](LICENSE).
