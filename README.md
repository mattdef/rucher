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
| `Maj+Entrée` / `Ctrl+Entrée` (ou `Alt+Entrée`) | Nouvelle ligne dans le composer |
| `←` / `→` / `Home` / `End` / `Ctrl+←` / `Ctrl+→` | Déplacer le curseur dans le composer (mot par mot avec `Ctrl`) |
| `Ctrl+W` / `Ctrl+U` | Effacer le mot précédent / depuis le début de la ligne dans le composer |
| `Échap` | En édition → navigation · En navigation → effacer le statut / fermer overlay |
| `F4` puis `↑` / `↓`, `Entrée` | Choisir un thread dans la liste puis ouvrir le composer (`Ctrl+K` permet aussi de chercher un thread) |
| Souris | Clic sur un thread pour l'ouvrir, clic sur une zone pour lui donner le focus, molette pour défiler le transcript ou la liste des threads |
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
- Le terminal PTY serveur (`terminal.*`, panneau Terminal de la TUI) utilise `portable-pty` côté serveur et `vt100` côté client, avec redimensionnement dynamique, rendu cellules/couleurs et arrêt de l'arbre de processus (Job Objects Windows / groupe de process Unix) à la fermeture ; test automatisé vérifiant que les descendants sont tués.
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

## TUI — parité cœur avec T3 Code (browser/desktop)

La TUI a été refondue en modules (`state`, `update`, `render`, `keymap`, `theme`, `commands`) et
couvre le cœur du pilotage d'agents :

- **Palette `Ctrl+K`** (commandes, threads, projets) et **recherche globale `Ctrl+F`**
  (threads, branches, projets, messages via `thread.search`).
- **Panneaux/onglets** (`F2`/`F3`, `F7`) : Diff, Fichiers, Activité, Terminal serveur,
  Sous-agents, Checkpoints, Paramètres.
- **Contrôle du thread** : `Ctrl+M` change provider/modèle/variant/mode à chaud
  (`thread.update`, handoff texte borné si changement de provider) ; `Ctrl+Q` gère la file
  (éditer, supprimer, promouvoir) ; `Ctrl+O` fork/rewind/citation de message ; rollback par
  checkpoint depuis le panneau Checkpoints.
- **Composer** : rappel du prompt (`↑` vide), stash (`Ctrl+S`), slash commands (`/help`,
  `/new`, `/diff`, `/files`, `/activity`, `/terminal`, `/settings`, `/model`, `/mode`,
  `/stop`, `/queue`, `/fork`, `/rewind`, `/rollback`, `/search <q>`), mentions `@fichier`,
  pièces jointes et citations avec commentaire de revue.
- **Revue** : diff par périmètre (`non commité`, `dernier tour`, `branche vs base`, `commit`),
  filtre de diff, commentaires inline, visualiseur/éditeur de fichiers (`fs.*`, conflit par
  hash, chemins validés) et checkpoints/rollback.
- **Organisation** : sections Épinglés / Actifs / En pause / Terminés / Archivés, pin, settle,
  snooze, wake, archive/désarchive, renommage, multi-sélection (`Espace`), actions de groupe,
  undo (`Ctrl+Z`).
- **Outils** : terminaux PTY persistants côté serveur (multi-terminaux, reconnexion),
  activité structurée avec tool calls et filtres, sous-agents (capacité provider), usage/contexte
  dans la barre de statut, écran Paramètres (défauts de nouveau thread, providers, chemins,
  redémarrage de session agent).
- **Personnalisation** : `~/.config/rucher/keybindings.toml` (`[keys] action = "ctrl+k"`),
  `~/.config/rucher/theme.toml` (couleurs), respect de `NO_COLOR`, toasts, confirmations et
  notifications optionnelles (`RUCHER_TUI_BELL=1`).

### Keybindings principaux (défauts)

| Touche | Action |
|---|---|
| `Ctrl+K` / `Ctrl+F` | Palette de commandes / recherche globale |
| `Ctrl+N` | Nouveau thread (défauts des Paramètres appliqués) |
| `Ctrl+M` | Modifier provider / modèle / variant / mode du thread |
| `Ctrl+Q` | File de messages (éditer / supprimer / promouvoir) |
| `Ctrl+O` | Actions sur les messages (fork, rewind, citer) |
| `Ctrl+B` / `Ctrl+R` / `Ctrl+G` | Fork / rewind / rollback dernier checkpoint |
| `Ctrl+X` / `Ctrl+Z` | Arrêter le run / annuler la dernière action |
| `F2` / `F3` | Ouvrir-fermer / onglet de panneau suivant |
| `F4`–`F7` | Focus sidebar (threads) / transcript / composer / panneau |
| `d` / `e` / `a` / `t` / `k` / `s` | Panneaux Diff / Fichiers / Activité / Terminal / Checkpoints / Paramètres |
| `c` / `p` / `P` | Commit / push / PR |
| `?` | Aide (raccourcis effectifs) |
| `Ctrl+C` | Quitter |

### Limites connues de la parité cœur

- Les navigateurs intégrés, previews riches (HTML/PDF/images), voice/SnapShots, mobile/relay,
  workflows/schedules, multi-repo, side chats, `/goal`, revue de PR distante et intégrations
  issues restent hors périmètre (voir le plan `rucher-tui-parite-coeur`).
- Les modes de permission sont limités aux modes réellement exposés par le provider
  (`AutoAcceptEdits` est refusé si le provider ne le distingue pas).
- Les sous-agents ne sont affichés que pour les providers qui exposent la capacité
  (`fake` l'expose pour les tests ; ACP/Codex restent à câbler selon leurs protocoles).

