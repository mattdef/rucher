# Rucher

Rucher est un workspace Rust produisant un binaire unique `rucher` : serveur local propriétaire de l'état, providers d'agents de code (ACP, Codex, `fake`) et TUI terminal.

## Démarrage rapide

```sh
cargo install --path apps/rucher
# en développement / démo avec le provider fake :
RUCHER_FAKE_PROVIDER=1 rucher          # démarre un serveur local si besoin puis ouvre la TUI
```

Autres commandes :

```sh
rucher serve [--host 127.0.0.1] [--port 7878]
rucher pair                              # génère un code de pairing local (TTL 5 min, usage unique)
rucher attach <hôte:port> --pair <code>  # ou --token <jeton>
rucher doctor                            # versions git/gh, config, providers, répertoires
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

## Keybindings TUI

La TUI fonctionne en deux modes : **édition** (par défaut, toute la saisie va dans le
composer) et **navigation** (`Échap`, pour utiliser les raccourcis sans bloquer les
lettres dans le message). En navigation, `Entrée`, `Tab` ou le fait de taper un
caractère revient en édition.

| Touche | Action |
|---|---|
| `Entrée` | En édition : envoyer le message · En navigation : reprendre la saisie |
| `Ctrl+J` / `Alt+Entrée` | Nouvelle ligne dans le composer |
| `Échap` | En édition → navigation · En navigation → effacer le statut / fermer overlay |
| `↑` / `↓` | Sélectionner un thread (navigation) |
| `Ctrl+N` | Nouveau thread (projet, provider, modèle, variant, mode ReadOnly/Auto/FullAccess, worktree si dépôt Git) |
| `Ctrl+P` | Ajouter un projet (chemin d'un dépôt Git ou d'un répertoire local), depuis la TUI principale ou `Ctrl+N` |
| `r` | Recharger projets, providers et threads (navigation) |
| `PgUp` / `PgDn` / `Home` / `End` | Défiler le transcript / reprendre le suivi du flux (navigation) |
| `d` | Panneau diff du worktree |
| `a` | Panneau activité |
| `c` | Committer toutes les modifications (message) |
| `p` / `P` | Push de la branche / création de PR via `gh` |
| `o` / `s` / `r` (modale permission) | Autoriser une fois / toujours pour la session / refuser |
| `?` | Aide |
| `Ctrl+T` | Terminal PTY local (ouvrir / revenir à la TUI) |
| `Ctrl+C` | Quitter |

## Architecture

```
apps/rucher        binaire unique (serve, attach, pair, doctor)
crates/protocol    JSON-RPC 2.0 versionné et DTOs partagés
crates/core        domaine pur : ThreadState, Command, decide, Event, Effect
crates/store       SQLite (WAL, migrations, projections, outbox, rétention)
crates/providers   capacités, registre, fake, ACP, Codex, supervision, JSON-RPC stdio
crates/vcs         git/gh : worktrees, diff, commit/push/PR, checkpoints/rollback
crates/server      orchestrateur, workers d'effets, runtime providers, VCS, RPC/auth
crates/client      client WebSocket asynchrone (notifications, reconnexion)
crates/tui         TUI ratatui/crossterm
```

## Développement

```sh
cargo check --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p rucher -- --version
```

Prérequis : Rust stable `1.99.1` (épinglé par `rust-toolchain.toml`), `git` ; `gh` optionnel pour les PR.

## État / limites connues

- Rendu Markdown du transcript avec coloration syntaxique des blocs de code (`pulldown-cmark` + `syntect`), blocs non fermés gérés ; pas encore de virtualisation ni de throttle dédié.
- TUI opérationnelle : ajout de projet (`Ctrl+P`) dépôt Git ou répertoire local, nouveau thread avec choix du mode d'exécution (`ReadOnly`/`Auto`/`FullAccess`), modes édition/navigation pour ne plus confondre saisie et raccourcis, composer multi-ligne à hauteur dynamique, défilement du transcript (`PgUp`/`PgDn`/`Home`/`End` avec suivi automatique), rechargement à chaud (`r`), ajout de projet aussi en CLI (`rucher project add|list`).
- Projets locaux sans Git : `project.add` accepte un répertoire existant (stocké avec `isGit=false`, migration SQLite v2) ; le provider démarre dans ce répertoire, `useWorktree=true` est refusé explicitement, worktree désactivé dans `Ctrl+N`, et les actions Git (`diff`/`commit`/`push`/`PR`) renvoient « thread sans worktree Git ». Les checkpoints/rollback restent réservés aux threads avec worktree Git.
- Le terminal PTY (`Ctrl+T`, shell local au process TUI) utilise `portable-pty` + `vt100` avec redimensionnement dynamique et rendu cellules/couleurs ; pas de `tui-term` ni test automatisé de session shell.
- `rucher` sans sous-commande démarre désormais serveur + TUI dans le même process ; `attach --pair` mémorise le jeton dans `~/.rucher/tokens.json` (0600 Unix).
- Reprise provider : l’identifiant de conversation (fake/ACP/Codex) est persisté par thread dans `meta` et repassé en `resume_id` au run suivant ; rollback conversationnel : hook appelé avant Git (succès par défaut, adaptateurs réels à câbler).
- Archivage RPC `thread.archive`, purge des vieux checkpoints (10/thread) et des effets outbox terminés ; stderr provider pas encore remonté dans l’activité.
- Adaptateurs ACP/Codex validés par fixtures ; tests réels `#[ignore]` fournis. Codex réel testé sur Windows le 22/12/2026 (Codex CLI 0.180.0-alpha.5/WindowsApps) : tour simple OK, exécution de commande PowerShell + création de fichier en `FullAccess` OK, scénario Rucher complet (orchestrateur → Codex → fichier dans worktree → checkpoint Git → commit) OK. Le catalogue Codex (`provider.models` via `model/list`) expose les modèles et leurs variants `reasoningEffort` (sélectionnés à la création du thread via `Ctrl+N`). En mode `Auto`/`workspace-write`, la même commande a échoué sous le sandbox Windows de Codex (aucune approbation demandée) ; privilégier `FullAccess` ou vérifier le sandbox Codex sur la machine.
- **OpenCode** : provider `opencode` (`opencode acp`), installé v2.6.7 via npm sur le PC ; auto-détection npm/PATH/`~/.opencode/bin` ; mode forcé via `session/set_config_option` (`Auto/FullAccess → build`, `ReadOnly → plan`) car le `default_agent` local est `plan`. Le catalogue des modèles et de leurs variants est chargé dynamiquement par `provider.models` (session ACP éphémère, cache court) et sélectionné à la création du thread (`Ctrl+N`, champs Modèle et Variant). Tests réels validés : tour « OK », commande PowerShell réelle créant un fichier (outils `execute`, `TurnCompleted`), `session/load` OK.
- **Mistral Vibe** : provider `vibe` sur `vibe-acp` (ACP), installé par `uv tool install mistral-vibe` et auto-détecté (PATH puis `~/.local/bin` / `%APPDATA%\uv\tools\mistral-vibe`) ; `capabilities.resume = false`. Le catalogue des modèles et de leurs variants (`thinking`) est chargé dynamiquement par `provider.models` et sélectionné à la création du thread (`Ctrl+N`). Handshake ACP + `session/new` réels validés sur Windows, ainsi que la création de session avec modèle + variant ; le prompt nécessite une `MISTRAL_API_KEY` valide dans `~/.vibe/.env` (celle présente sur cette machine a renvoyé « Invalid API key »).
- **Résolution auto du binaire Codex** : sans `command` (ou `command = "auto"`), Rucher résout `config explicite > PATH > alias WindowsApps > package Store OpenAI.Codex (version la plus récente) > bundles macOS`, revalide si le chemin disparaît et retente après échec de spawn. `rucher doctor` affiche la source (`windows-store` sur cette machine).
- La CI multi-OS est poussée : `ubuntu-latest` et `windows-latest` verts, `macos-latest` annulé par l'infrastructure (pas d'échec de step).

## Licence

MIT — voir [LICENSE](LICENSE).
