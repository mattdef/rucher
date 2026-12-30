# TUI Rucher

La TUI (ratatui/crossterm) est un client mince du protocole JSON-RPC v3. Elle est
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
Pour un thread piloté par un agent spécialisé, l'en-tête affiche aussi l'**agent**,
à droite avant le modèle (voir « Agents spécialisés » dans [docs/config.md](config.md)).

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
| `Ctrl+Y` | Copier tout le contenu du composer dans le presse-papiers |
| `Ctrl+V` (`Alt+V` sous Windows) | Coller : image du presse-papiers jointe au message (si le modèle la prend en charge), sinon texte inséré au curseur (raccourci `pasteImage`, personnalisable dans `keybindings.toml`) |
| `y` (transcript) | Copier la dernière réponse de l'assistant dans le presse-papiers |
| `Échap` | En édition → navigation · En navigation → effacer le statut / fermer overlay |
| `F4` puis `↑` / `↓`, `Entrée` | Choisir un thread dans la liste puis ouvrir le composer (`Ctrl+K` permet aussi de chercher un thread) |
| Souris | Clic sur un thread pour l'ouvrir, clic sur une zone pour lui donner le focus, glisser dans le transcript ou le composer pour sélectionner et copier du texte, molette pour défiler le transcript ou la liste des threads. Panneaux Diff, Fichiers et Activité : clic sur un fichier, le périmètre de diff, une entrée ou un onglet de filtre ; molette pour défiler le diff / le fichier ouvert ou déplacer la sélection |
| `Ctrl+N` | Nouveau thread (projet courant par défaut, agent spécialisé, provider, modèle, variant, mode ReadOnly/AutoAcceptEdits/Auto/FullAccess selon le provider, worktree si dépôt Git) ; l'agent préremplit provider/modèle/variant/mode selon sa configuration |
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
| `Ctrl+C` | Quitter (ou copier la sélection active dans le transcript / composer) |

### Menu des commandes slash

Taper `/` en début de message dans le composer ouvre un menu overlay juste au-dessus
du composer, listant les commandes slash disponibles avec leurs arguments, leur
description et leurs alias. La liste se filtre au fur et à mesure de la saisie
(`/di` ne garde que `/diff` par exemple) ; `↑`/`↓` naviguent dans les suggestions,
`Tab` complète la commande sélectionnée et `Entrée` l'exécute (ou la complète
d'abord si la commande tapée est encore incomplète). Le menu se ferme dès que la
commande est suivie d'un argument (espace) ou avec `Échap`.

Le menu fusionne trois sources (dédoublonnées, priorité built-in > template >
provider) :

- les commandes intégrées (`/help`, `/diff`, `/model`, `/export [md|json]`, …) ;
- les **templates Markdown** de `~/.config/rucher/commands/*.md` (suffixe
  `· template`, voir [docs/config.md](config.md#tui-keybindings-thème-et-templates)) :
  l'argument est substitué dans `$ARGUMENTS` / `$1..$9` puis le prompt est envoyé ;
- les **commandes du provider** annoncées par ACP (`available_commands_update`, suffixe
  `· provider`) : elles sont envoyées telles quelles (`/nom args`) au provider.

### Plan de l'agent

Quand le provider annonce un plan (ACP `plan`, notification `plan.updated`), une
checklist « Plan » s'affiche au-dessus du composer : `[x]` terminé, `[~]` en cours
(en gras), `[ ]` en attente, avec compteur `faits/total` (les plans longs sont
tronqués avec `… +N autre(s)`). Le plan est persisté par thread et rechargé avec lui.

### Recherche globale

La palette (`Ctrl+K`, onglet `Tab` recherche) et `/search <q>` recherchent dans **tous
les projets** (titres, branches, projets et messages via `thread.search` sans
`projectId`). Les résultats affichent le projet ; ouvrir un résultat d'un autre projet
bascule automatiquement le projet courant et sélectionne le thread.

### Transcript

Le transcript affiche les messages dans l'ordre chronologique des runs : un message
envoyé (même mis en file pendant un run en cours) apparaît immédiatement en bas, après
la réponse en streaming du run actif. Les appels d'outils et la réflexion sont **masqués
par défaut** pour garder la conversation lisible ; on peut les afficher à la demande avec
`F9` / `F10`, les commandes de la palette (`Ctrl+K`, `toggle-tools` / `toggle-thinking`),
ou `/tools` / `/thinking` (ou `/réflexion`) dans le composer. Lorsqu'ils sont affichés,
les appels d'outils sont regroupés dans le run auquel ils appartiennent.

### Copie de texte

Le texte du transcript et du composer peut être copié de plusieurs façons :

- **Souris** : glisser sur le transcript ou le composer sélectionne le texte (surbrillance)
  et le copie dans le presse-papiers au relâchement ; `Ctrl+C` copie aussi une sélection
  active au lieu de quitter. Les retours à la ligne souples sont recollés sans casser les
  mots et les décorations de continuation (`│`, indentation) ne sont pas copiées.
- **Clavier** : `Ctrl+Y` copie tout le composer ; dans le transcript, `y` copie la dernière
  réponse de l'assistant ; `Ctrl+O` puis `y` copie le message sélectionné (contenu brut).
- La copie passe par le presse-papiers natif (`arboard`) et bascule sur OSC 52 si la session
  n'y a pas accès (SSH/tmux/terminal distant).

### Collage d'images et glisser-déposer

- **Collage (`Ctrl+V`, `Alt+V` sous Windows)** : si le presse-papiers contient une
  image, elle est jointe au prochain message (les images trop grandes sont
  redimensionnées/ré-encodées) ; s'il contient du texte, il est inséré au curseur.
  Sous Windows, Windows Terminal intercepte `Ctrl+V` (action `PasteFromClipboard`)
  qui n'atteint jamais la TUI : le raccourci par défaut y est donc `Alt+V`. L'action
  `pasteImage` reste personnalisable dans `~/.config/rucher/keybindings.toml`
  (par ex. `ctrl+v` si le terminal le laisse passer). Le *bracketed paste* (collage
  groupé des chemins glissés-déposés) n'est actif que hors Windows ; sous Windows,
  le collage de texte passe par les événements clavier du terminal.
- **Glisser-déposer** : glisser un ou plusieurs fichiers image sur le terminal colle
  leurs chemins ; s'il s'agit uniquement de fichiers images existants (PNG, JPEG, GIF,
  WebP, BMP), ils sont joints comme pièces jointes plutôt que d'insérer le chemin en
  texte. Un message peut ne contenir qu'une image (texte vide accepté dans ce cas).
  Quand le terminal insère le chemin comme du texte (notamment sous Windows, sans
  bracketed paste), un message dont le texte n'est composé que d'un ou plusieurs
  chemins d'images existants est converti en pièces jointes à l'envoi, si le modèle
  prend en charge les images ; sinon le chemin part en texte.
- Si le modèle sélectionné n'annonce pas le support des images (`supports_images`),
  le chemin glissé-déposé est joint comme fichier classique et le chemin est transmis
  à l'agent. Une image collée depuis le presse-papiers est en revanche refusée avec
  un message (« Le modèle sélectionné ne prend pas en charge les images »), sans
  upload : choisissez alors un modèle compatible.
- Limite : **8 Mio** par image après préparation (les grosses images sont
  redimensionnées, côté maximal 1568 px, et ré-encodées PNG/JPEG si nécessaire).
  Formats acceptés : PNG, JPEG, GIF, WebP et BMP (le BMP est ré-encodé en PNG/JPEG
  côté TUI ; le serveur n'accepte que PNG, JPEG, GIF et WebP).

### Panneaux à la souris

- **Diff** : clic sur un fichier pour afficher son patch, clic sur le périmètre en tête pour
  passer au suivant, molette pour défiler.
- **Fichiers** : clic sur une entrée pour ouvrir un fichier ou entrer dans un dossier ;
  molette pour déplacer la sélection dans la liste ou défiler le fichier ouvert. Touche
  `/` : recherche de code récursive dans le workspace (type ripgrep : regex par défaut,
  smart-case, dossiers `.git`/`node_modules`/`target` et binaires ignorés) ; `↑`/`↓`
  sélectionnent un résultat, `Entrée` ouvre le fichier à la ligne, `Échap` revient à la
  liste. Opérations fichiers : `n` nouveau dossier, `R` renommer, `m` déplacer, `d` /
  `Suppr` supprimer (confirmation ; dossier = récursif). Toutes passent par `fs.*`
  (chemins validés dans le workspace).
- **Activité** : clic sur les onglets `Tout` / `Outils` / `Erreurs` pour filtrer, clic sur
  une entrée outil pour ouvrir son diff, molette pour déplacer la sélection.

## Parité cœur avec T3 Code (browser/desktop)

La TUI couvre le cœur du pilotage d'agents :

- **Palette `Ctrl+K`** (commandes, projets, threads du projet courant) et **recherche
  globale `Ctrl+F`** dans tous les projets (threads, branches, projets, messages via
  `thread.search` sans `projectId`, bascule de projet à l'ouverture d'un résultat).
- **Panneaux/onglets** (`F2`/`F3`, `F7`) : Diff, Fichiers, Activité, Terminal serveur,
  Sous-agents, Checkpoints, Paramètres.
- **Contrôle du thread** : `Ctrl+M` change agent/provider/modèle/variant/mode à chaud
  (`thread.update`, handoff texte borné si changement de provider) ; `Ctrl+Q` gère la file
  (éditer, supprimer, promouvoir) ; `Ctrl+O` fork/rewind/citation de message ; rollback par
  checkpoint depuis le panneau Checkpoints.
- **Composer** : rappel du prompt (`↑` vide), stash (`Ctrl+S`), slash commands avec menu
  overlay filtrant en direct au-dessus du composer (`/help`, `/new`, `/projet`, `/diff`,
  `/files`, `/activity`, `/terminal`, `/settings`, `/model`, `/mode`, `/stop`, `/queue`,
  `/fork`, `/rewind`, `/rollback`, `/search <q>`, `/export [md|json]`, etc.), templates
  Markdown personnalisés (`~/.config/rucher/commands/`) et commandes du provider ACP,
  mentions `@fichier`, pièces jointes et citations avec commentaire de revue.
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
  relancer la TUI), `~/.config/rucher/commands/*.md` (templates), respect de `NO_COLOR`,
  toasts, confirmations et notifications : bureau natives pour les runs longs et
  permissions (`[notifications]` dans `config.toml`, `RUCHER_TUI_DESKTOP=0` pour
  désactiver), bip terminal optionnel (`RUCHER_TUI_BELL=1`) et webhooks serveur
  (Slack/Discord/Telegram/ntfy).
- **Aide contextuelle** : `?` affiche en tête de l'aide les raccourcis du contexte courant
  (panneau ouvert, liste des threads, transcript, composer), avec les touches effectives
  de `keybindings.toml`, puis la liste complète des actions.

### Keybindings principaux (défauts)

| Touche | Action |
|---|---|
| `Ctrl+K` / `Ctrl+F` | Palette de commandes / recherche globale (tous projets) |
| `Ctrl+N` | Nouveau thread (défauts des Paramètres appliqués, agent spécialisé sélectionnable) |
| `Ctrl+E` | Changer de projet courant |
| `Ctrl+M` | Modifier agent / provider / modèle / variant / mode du thread |
| `Ctrl+Q` | File de messages (éditer / supprimer / promouvoir) |
| `Ctrl+O` | Actions sur les messages (fork, rewind, citer, copier) |
| `Ctrl+Y` | Copier le texte du composer |
| `Ctrl+B` / `Ctrl+R` / `Ctrl+G` | Fork / rewind / rollback dernier checkpoint |
| `Ctrl+X` / `Ctrl+Z` | Arrêter le run / annuler la dernière action |
| `y` | Copier la dernière réponse (focus transcript) |
| `F2` / `F3` | Ouvrir-fermer / onglet de panneau suivant |
| `F4`–`F7` | Focus sidebar (threads) / transcript / composer / panneau |
| `F9` / `F10` | Afficher / masquer les appels d'outils / la réflexion |
| `d` / `e` / `a` / `t` / `k` / `s` | Panneaux Diff / Fichiers / Activité / Terminal / Checkpoints / Paramètres |
| `c` / `p` / `P` | Commit / push / PR |
| `?` | Aide (raccourcis effectifs) |
| `Ctrl+C` | Quitter (ou copier la sélection active) |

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
