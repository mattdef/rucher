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
rucher serve [--host 127.0.0.1] [--port 7878]
rucher pair                              # génère un code de pairing local (TTL 5 min, usage unique)
rucher attach <hôte:port> --pair <code>  # ou --token <jeton>
rucher doctor                            # diagnostic actionnable (outils, config, auth, sandbox, suggestions)
rucher completions <bash|zsh|fish|powershell|elvish>  # script de complétion shell
rucher project add <chemin>              # enregistre un dépôt Git ou un répertoire local (idempotent)
rucher project list                      # liste les projets (type git/local)
```

`rucher` sans sous-commande démarre le serveur local s'il n'y en a pas déjà un (sinon
s'attache au serveur existant via `~/.rucher/server.json`) puis ouvre la TUI. Un projet
peut aussi être ajouté directement dans la TUI avec `Ctrl+P` (saisie du chemin d'un dépôt
Git **ou d'un répertoire local**).

- **Dépôt Git** : worktree par thread optionnel (`Ctrl+N`), checkpoints/rollback, diff,
  commit, push et PR disponibles.
- **Répertoire local** (sans Git) : l'agent travaille directement dans le répertoire
  (aucun worktree, pas de checkpoints/diff/commit/push/PR Git ; la TUI l'indique et
  désactive le worktree).

Configuration : `~/.config/rucher/config.toml` (voir [docs/config.md](docs/config.md)).
Données : `~/.rucher` (base SQLite, `server.json`, worktrees). Sécurité : [docs/security.md](docs/security.md).

## TUI

Raccourcis clavier, panneaux, palette/recherche, revue, organisation et limites :
voir [docs/tui.md](docs/tui.md).

## Architecture

```
apps/rucher        binaire unique (serve, attach, pair, doctor)
crates/protocol    JSON-RPC 2.0 versionné (v2) et DTOs partagés
crates/core        domaine pur : ThreadState, Command, decide, Event, Effect
crates/store       SQLite (WAL, migrations, projections, outbox, rétention)
crates/providers   capacités, registre, fake, ACP, Codex, supervision, JSON-RPC stdio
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
bash scripts/real-provider-smoke.sh   # sondes réelles installées (catalogues/handshakes)
RUCHER_SMOKE_TURNS=1 bash scripts/real-provider-smoke.sh  # + tours LLM simples
cargo run -p rucher -- --version
```

Prérequis : Rust stable `1.99.1` (épinglé par `rust-toolchain.toml` et lu par la CI), `git` ; `gh` optionnel pour les PR.

## État / limites connues

- Version `0.2.0` : protocole v2, TUI parité cœur, providers ACP (OpenCode, Mistral Vibe)
  et Codex avec catalogue dynamique, sous-agents et stderr dans l'activité, rollback
  conversationnel natif Codex, terminal PTY serveur.
- Expérience : streaming throttlé (deltas bufferisés au tick 120 ms + cache Markdown par
  run), ouverture externe des fichiers (`o` dans le panneau Fichiers), `rucher doctor`
  actionnable (auth providers, sandbox Windows, suggestions), archives précompilées +
  complétions shell + `cargo binstall`.
- Limites principales : pas de rewind conversationnel natif ACP ; Codex `Auto` nécessite un
  sandbox Windows configuré (échec explicite sinon, `FullAccess` disponible) ; le prompt
  Mistral Vibe dépend de l'offre Mistral du compte ; voir [docs/status.md](docs/status.md)
  pour l'état détaillé, les validations réelles et [docs/tui.md](docs/tui.md#limites-connues)
  pour les limites de la TUI.
- CI Linux + Windows sur toolchain épinglée, `cargo audit`, smoke tests réels optionnels
  (`workflow_dispatch` self-hosted) ; macOS best-effort non couvert par la CI.

## Licence

MIT — voir [LICENSE](LICENSE).
