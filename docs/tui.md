# TUI Rucher

La TUI (ratatui/crossterm) est un client mince du protocole JSON-RPC v2. Elle est
organisée en modules : `state`, `update`, `render` (sous-modules `panels`, `overlays`),
`effects` (sous-modules `overlays`, `panels`, `composer`), `keymap`, `theme`,
`commands`, `markdown`, `transcript`.

## Projet courant

La TUI n'affiche que les threads du **projet courant** : liste des threads, palette
`Ctrl+K` et recherche `Ctrl+F`. Au lancement de `rucher`, le répertoire courant est
enregistré comme projet (idempotent ; racine du dépôt s'il s'agit d'un dépôt Git) et
devient le projet courant. `Ctrl+E` ouvre le sélecteur de projets (également accessible
par la commande palette « Changer de projet courant », les entrées `Projet : …` de la
palette et `/projet`). Changer de projet recharge ses threads et réinitialise l'état du
thread précédent ; créer un thread dans un autre projet bascule automatiquement le projet
courant. Le nom du projet courant est visible dans l'en-tête et la liste des threads.

## Saisie et navigation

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
| `Ctrl+N` | Nouveau thread (projet courant par défaut, provider, modèle, variant, mode ReadOnly/AutoAcceptEdits/Auto/FullAccess selon le provider, worktree si dépôt Git) |
| `Ctrl+P` | Ajouter un projet (chemin d'un dépôt Git ou d'un répertoire local), depuis la TUI principale ou `Ctrl+N` |
| `Ctrl+E` | Changer de projet courant (sélecteur de projets) |
| `r` | Recharger projets, providers et threads (navigation) |
| `PgUp` / `PgDn` / `Home` / `End` | Défiler le transcript / reprendre le suivi du flux (navigation) |
| `F9` | Afficher / masquer les appels d'outils dans le transcript |
| `F10` | Afficher / masquer la réflexion (thinking) dans le transcript |
| `d` | Panneau diff du worktree |
| `a` | Panneau activité |
| `c` | Committer toutes les modifications (message) |
| `p` / `P` | Push de la branche / création de PR via `gh` |
| `o` / `s` / `r` (modale permission) | Autoriser une fois / toujours pour la session / refuser |
| `?` | Aide |
| `Ctrl+T` | Terminal PTY local (ouvrir / revenir à la TUI) |
| `Ctrl+C` | Quitter |

### Transcript

Le transcript affiche les messages dans l'ordre chronologique des runs : un message
envoyé (même mis en file pendant un run en cours) apparaît immédiatement en bas, après
la réponse en streaming du run actif. Les appels d'outils et la réflexion sont **masqués
par défaut** pour garder la conversation lisible ; on peut les afficher à la demande avec
`F9` / `F10`, les commandes de la palette (`Ctrl+K`, `toggle-tools` / `toggle-thinking`),
ou `/tools` / `/thinking` (ou `/réflexion`) dans le composer. Lorsqu'ils sont affichés,
les appels d'outils sont regroupés dans le run auquel ils appartiennent.

## Parité cœur avec T3 Code (browser/desktop)

La TUI couvre le cœur du pilotage d'agents :

- **Palette `Ctrl+K`** (commandes, projets, threads du projet courant) et **recherche
  ciblée `Ctrl+F`** limitée au projet courant (threads, branches, messages via `thread.search`).
- **Panneaux/onglets** (`F2`/`F3`, `F7`) : Diff, Fichiers, Activité, Terminal serveur,
  Sous-agents, Checkpoints, Paramètres.
- **Contrôle du thread** : `Ctrl+M` change provider/modèle/variant/mode à chaud
  (`thread.update`, handoff texte borné si changement de provider) ; `Ctrl+Q` gère la file
  (éditer, supprimer, promouvoir) ; `Ctrl+O` fork/rewind/citation de message ; rollback par
  checkpoint depuis le panneau Checkpoints.
- **Composer** : rappel du prompt (`↑` vide), stash (`Ctrl+S`), slash commands (`/help`,
  `/new`, `/projet`, `/diff`, `/files`, `/activity`, `/terminal`, `/settings`, `/model`, `/mode`,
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
  `~/.config/rucher/theme.toml` (couleurs), rechargement à chaud des deux fichiers (sans
  relancer la TUI), respect de `NO_COLOR`, toasts, confirmations et notifications
  optionnelles (`RUCHER_TUI_BELL=1`).
- **Aide contextuelle** : `?` affiche en tête de l'aide les raccourcis du contexte courant
  (panneau ouvert, liste des threads, transcript, composer), avec les touches effectives
  de `keybindings.toml`, puis la liste complète des actions.

### Keybindings principaux (défauts)

| Touche | Action |
|---|---|
| `Ctrl+K` / `Ctrl+F` | Palette de commandes / recherche du projet courant |
| `Ctrl+N` | Nouveau thread (défauts des Paramètres appliqués) |
| `Ctrl+E` | Changer de projet courant |
| `Ctrl+M` | Modifier provider / modèle / variant / mode du thread |
| `Ctrl+Q` | File de messages (éditer / supprimer / promouvoir) |
| `Ctrl+O` | Actions sur les messages (fork, rewind, citer) |
| `Ctrl+B` / `Ctrl+R` / `Ctrl+G` | Fork / rewind / rollback dernier checkpoint |
| `Ctrl+X` / `Ctrl+Z` | Arrêter le run / annuler la dernière action |
| `F2` / `F3` | Ouvrir-fermer / onglet de panneau suivant |
| `F4`–`F7` | Focus sidebar (threads) / transcript / composer / panneau |
| `F9` / `F10` | Afficher / masquer les appels d'outils / la réflexion |
| `d` / `e` / `a` / `t` / `k` / `s` | Panneaux Diff / Fichiers / Activité / Terminal / Checkpoints / Paramètres |
| `c` / `p` / `P` | Commit / push / PR |
| `?` | Aide (raccourcis effectifs) |
| `Ctrl+C` | Quitter |

## Limites connues

- Les navigateurs intégrés, previews riches (HTML/PDF/images), voice/SnapShots, mobile/relay,
  workflows/schedules, multi-repo, side chats, `/goal`, revue de PR distante et intégrations
  issues restent hors périmètre (voir le plan `rucher-tui-parite-coeur`).
- Les modes de permission sont limités aux modes réellement exposés par le provider
  (`AutoAcceptEdits` est refusé si le provider ne le distingue pas ; pour Antigravity,
  `FullAccess` n'apparaît que si `args` contient `--dangerously-skip-permissions` et `Auto`
  retombe sur `default` averti quand le sandbox OS rend `auto` indisponible).
- Les sous-agents sont câblés pour `fake` (tests), ACP (`subagent_update` et sessions
  enfants OpenCode via `_meta["opencode/child-session"]`) et Codex (`collabAgentToolCall`
  et `subAgentActivity`) ; les sous-agents encore `running` passent en `completed` à la
  fin du tour. Les protocoles qui n'émettent pas d'événement de sous-agent (ex. Vibe)
  n'affichent simplement rien.
- Rendu Markdown du transcript avec coloration syntaxique des blocs de code
  (`pulldown-cmark` + `syntect`), blocs non fermés gérés, cache de rendu par message et
  virtualisation des lignes visibles (`transcript::virtualize` / `window`).
- Streaming throttlé : les deltas `run.delta` sont bufferisés et appliqués au tick TUI
  (120 ms), et le message en cours est mis en cache Markdown par run ; un burst de
  deltas ne déclenche plus un re-parsing complet par delta.
- Rewind : pour les providers sans rewind natif (ACP : OpenCode, Vibe, Antigravity), `rewind`
  tronque les messages côté domaine et invalide la session provider ; le tour suivant reçoit un
  contexte borné des messages restants. Le rollback de checkpoint conversationnel reste
  limité aux providers avec rollback natif (Codex, fake) et la capacité est relue sur le
  provider courant du registre après un changement de provider.
- Panneau Fichiers : `o` ouvre le fichier sélectionné avec l'application système par
  défaut (preview externe images/PDF/HTML), `Entrée` l'affiche dans la TUI, `e` l'édite.
