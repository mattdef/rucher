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
| Souris | Clic sur un thread pour l'ouvrir, clic sur une zone pour lui donner le focus, glisser dans le transcript ou le composer pour sélectionner et copier du texte, molette pour défiler le transcript ou la liste des threads. Panneaux Diff, Fichiers et Activité : clic sur un fichier, le périmètre de diff, une entrée ou un onglet de filtre ; molette pour défiler le diff / le fichier ouvert ou déplacer la sélection ; `Ctrl+clic gauche` sur une référence de fichier du transcript (lien Markdown, code inline ou chemin nu) ouvre ce fichier dans le panneau Fichiers |
| `Ctrl+N` | Nouveau thread créé immédiatement (sans formulaire) dans le projet courant, avec l'agent `orchestrator` et les défauts des Paramètres (provider, modèle, variant, mode ReadOnly/AutoAcceptEdits/Auto/FullAccess selon le provider, worktree si dépôt Git), surchargés par la configuration de l'agent ; pour choisir agent/modèle/worktree, utilisez `/new --choisir` ou la commande palette « Nouveau thread (choisir agent / modèle / worktree) », puis modifiez ensuite avec `/model` (`Ctrl+M`) |
| `Maj+Tab` | Passer le thread courant à l'agent suivant (cyclique), en appliquant le provider/modèle/variant/mode configurés pour cet agent (redéfinissable via `nextAgent` dans `keybindings.toml`) |
| `Ctrl+P` | Ajouter un projet (chemin d'un dépôt Git ou d'un répertoire local), depuis la TUI principale ; si aucun projet n'existe encore après un `Ctrl+N` ou un `/new`, la création demandée (directe ou formulaire) reprend après l'ajout |
| `Ctrl+E` | Changer de projet courant (sélecteur de projets) |
| `r` | Recharger projets, providers et threads (navigation) |
| `PgUp` / `PgDn` / `Home` / `End` | Défiler le transcript / reprendre le suivi du flux (navigation) |
| `F9` | Afficher / masquer les appels d'outils dans le transcript |
| `F10` | Afficher / masquer la réflexion (thinking) dans le transcript |
| `d` | Panneau Diff (charge le diff non commité) |
| `a` | Panneau activité |
| `c` | Committer toutes les modifications (message) |
| `p` / `P` | Push de la branche / création de PR via `gh` |
| `o` / `s` / `r` (modale permission) | Autoriser une fois / toujours pour la session / refuser |
| `?` | Aide |
| `Ctrl+T` | Terminal PTY local (ouvrir / revenir à la TUI) |
| `Ctrl+C` | Copier la sélection active (ou le contenu du composer au focus composer) — ne quitte jamais l'application |
| `/exit` (alias `/quit`) | Quitter l'application (commande slash du composer) |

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

- les commandes intégrées (`/help`, `/new [agent] | --choisir`, `/diff`, `/model`,
  `/setup` (alias `/config`), `/export [md|json]`, `/exit`, …) : `/new` crée
  immédiatement un thread avec l'agent `orchestrator` (ou l'agent nommé, id exact,
  avec ses surcharges provider/modèle/variant/mode résolues via le catalogue du
  provider), tandis que `/new --choisir` (éventuellement précédé d'un agent
  présélectionné) ouvre le formulaire de choix agent/modèle/worktree ;
- les **templates Markdown** de `~/.config/rucher/commands/*.md` (suffixe
  `· template`, voir [docs/config.md](config.md#tui-keybindings-thème-et-templates)) :
  l'argument est substitué dans `$ARGUMENTS` / `$1..$9` puis le prompt est envoyé ;
- les **commandes du provider** annoncées par ACP (`available_commands_update`, suffixe
  `· provider`) : elles sont envoyées telles quelles (`/nom args`) au provider.

### Mentions `@fichier`

Taper `@` au début d'un mot dans le composer (début de texte ou juste après un
blanc — `foo@bar` ne déclenche rien) ouvre un menu overlay juste au-dessus du
composer, comme le menu slash, avec les fichiers du workspace du thread courant
(chargés via `fs.list`, jusqu'à 5000 entrées ; seuls les fichiers sans blanc
dans le chemin sont proposés). La liste se filtre au fil de la saisie,
insensible à la casse, sur le nom et le chemin (exact > préfixe du nom >
préfixe du chemin > contient > fuzzy). `↑`/`↓` naviguent, `Tab` et `Entrée`
insèrent la sélection : le token `@…` en cours est remplacé par `@chemin/relatif`
(suivi d'un espace si nécessaire, curseur après le chemin inséré). `Entrée` sur
un chemin déjà tapé exactement envoie le message au lieu d'insérer. `Échap`
ferme le menu sans quitter le composer (un second `Échap` repasse en
navigation). Les fichiers sont rechargés à chaque nouveau token `@` et mis en
cache par thread ; un échec de chargement affiche un toast, sans retry avant le
prochain token. À l'envoi, la mention `@chemin/relatif` est résolue comme
avant par `resolve_file_mentions` et jointe en pièce jointe `File`.

### Configuration (`/setup`)

`/setup` (alias `/config`, ou l'entrée de palette « Configurer providers, CLI et
agents ») ouvre l'overlay de configuration de `config.toml`, lu et écrit via le
serveur. Au tout premier démarrage de la TUI, si `config.toml` n'existe pas encore,
l'overlay s'ouvre automatiquement avec les providers détectés pré-activés dans le
brouillon (rien n'est écrit avant enregistrement ; `Échap` les ignore). Les
modifications sont d'abord un brouillon en mémoire : `s` enregistre via
`config.update` (le serveur réécrit le fichier et recharge à chaud providers et
agents, la TUI recharge son état et affiche une confirmation inline), `r` recharge
le snapshot depuis le serveur en abandonnant le brouillon, et `Échap` ferme
l'overlay en abandonnant les modifications non enregistrées.

- **Onglet Providers** (`Tab` bascule) : `↑`/`↓` choisissent un provider,
  `Espace`/`←`/`→` activent/désactivent, `Entrée` ouvre le sous-éditeur CLI
  (`Command`, `Args` ; `↑`/`↓`/`Tab` changent de champ, `Entrée` édite puis valide
  la saisie — les `args` sont découpés aux blancs avec guillemets doubles supportés,
  `d` remet le champ à sa valeur par défaut (`auto` / aucun argument)).
- **Onglet Agents** : `Entrée` ouvre le sous-éditeur d'un agent (`Provider`,
  `Modèle`, `Variant`, `Valider`) ; `←`/`→` y cyclent entre « défaut » et les valeurs
  du catalogue (chargé à la demande via `provider.models`, saisie libre toujours
  possible pour modèle/variant), changer de provider réinitialise modèle et variant.
- `Échap` dans une saisie annule la saisie, dans un sous-éditeur sans saisie revient
  à la liste en conservant les modifications en mémoire, et dans une liste ferme
  l'overlay. Les erreurs et confirmations s'affichent inline dans l'overlay (les
  toasts sont masqués tant qu'un overlay est ouvert). Voir
  [docs/config.md](config.md#menu-de-configuration-dans-la-tui-setup).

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

Les références de fichiers détectées dans les messages (lien Markdown, code inline ou
chemin nu comme `src/app.rs:12`) sont soulignées : `Ctrl+clic gauche` dessus ouvre le
fichier dans le panneau Fichiers. Le chemin est résolu relativement au workspace du
thread (`file://` et chemins absolus sous le workspace acceptés) ; un suffixe `:ligne`
ou `#L12` positionne le défilement à cette ligne. Si le fichier est introuvable ou hors
du workspace, un toast d'erreur s'affiche et le panneau ne bascule pas.

### Copie de texte

Le texte du transcript et du composer peut être copié de plusieurs façons :

- **Souris** : glisser sur le transcript ou le composer sélectionne le texte (surbrillance)
  et le copie dans le presse-papiers au relâchement ; `Ctrl+C` copie aussi une sélection
  active (ou le texte du composer lorsque le focus y est), sans quitter. Les retours à la
  ligne souples sont recollés sans casser les mots et les décorations de continuation
  (`│`, indentation) ne sont pas copiées. Quitter l'application se fait via la commande
  slash `/exit` (alias `/quit`) dans le composer.
- **Clavier** : `Ctrl+C` copie la sélection active (ou le texte du composer au focus) ;
  `Ctrl+Y` copie tout le composer ; dans le transcript, `y` copie la dernière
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

- **Diff** : clic sur un fichier pour afficher son patch (la liste fenêtrée suit la
  sélection), clic sur le périmètre en tête pour passer au suivant, molette pour
  défiler le patch du fichier sélectionné.
- **Fichiers** : clic sur une entrée pour ouvrir un fichier ou entrer dans un dossier ;
  en tête de liste, les entrées de navigation `Répertoire racine` /
  `Répertoire précédent` (cette dernière uniquement hors racine) permettent de
  revenir à la racine ou au dossier parent (`Entrée` ou clic pour y naviguer).
  Molette pour déplacer la sélection dans la liste ou défiler le fichier ouvert. Touche
  `/` : recherche de code récursive dans le workspace (type ripgrep : regex par défaut,
  smart-case, dossiers `.git`/`node_modules`/`target` et binaires ignorés) ; `↑`/`↓`
  sélectionnent un résultat, `Entrée` ouvre le fichier à la ligne, `Échap` revient à la
  liste. Opérations fichiers : `n` nouveau dossier, `R` renommer, `m` déplacer, `d` /
  `Suppr` supprimer (confirmation ; dossier = récursif). Toutes passent par `fs.*`
  (chemins validés dans le workspace).
- **Activité** : onglets `Tout` / `Outils` / `Erreurs` avec leur compteur d'entrées
  (`Erreurs` regroupe les erreurs et les sorties d'erreur du provider) ; `f` cycle les
  filtres, `↑` / `↓`, `PgUp` / `PgDn` et la molette déplacent la sélection, `Entrée` ou
  un clic sur une entrée outil ouvre son diff, `r` recharge. La liste est repliée avec
  indentation suspendue (3 lignes maximum par entrée, messages longs tronqués par `…`),
  les onglets restent visibles pendant le défilement et le viewport suit la sélection ;
  au chargement la plus récente entrée visible est sélectionnée, et elle suit les
  nouvelles entrées tant que l'utilisateur n'a pas quitté la fin de liste.

### Panneau Diff

Le panneau Diff (`d`, `F2`, `F3` ou `F7`) affiche le diff du thread courant, pensé
pour rester lisible dans le panneau latéral étroit :

- **Ouverture** : ouvrir le panneau (`F2`, `F3` en arrivant sur Diff, `F7`) charge
  automatiquement le diff **non commité** quand aucun diff n'est encore affiché ;
  `d` et `r` continuent de fonctionner.
- **En-tête** : périmètre courant (cliquable), nombre de fichiers — `x/y fichiers`
  quand un filtre est actif — et lignes ajoutées/supprimées. Les éléments qui ne
  tiennent pas dans la largeur sont omis (le compteur prime sur les statistiques).
- **Liste des fichiers** : fenêtrée (8 lignes au maximum, moins sur un panneau peu
  haut) pour que la sélection reste toujours visible ; des indicateurs discrets
  `↑ n au-dessus` / `↓ n en dessous` signalent le débordement. Le chemin est
  raccourci (`…/nom.rs`) quand la largeur manque.
- **Patch** : le patch du fichier sélectionné s'affiche juste sous la liste, avec
  son propre défilement (`PgUp` / `PgDn`, molette) ; changer de fichier ramène le
  défilement en haut du patch.
- **Filtre** (`f`) : filtre les fichiers par chemin ou contenu de patch. `↑` / `↓`
  et le clic ne portent que sur les fichiers visibles, la sélection est recalée
  quand le filtre change, et « Aucun fichier ne correspond au filtre » s'affiche
  si rien ne correspond. `Ctrl+U` vide le filtre dans la modale.
- **Périmètres** (`s` ou clic sur l'en-tête) : `non commité → dernier tour →
  branche vs base → commit`. Sans checkpoint, `dernier tour` est sauté avec une
  simple information ; sans commit local, le périmètre courant est conservé.
- **Rechargement** (`r`) : recharge ce qui est affiché — le périmètre courant, le
  commit mémorisé (hash conservé) pour `commit`, ou le checkpoint affiché pour un
  diff de checkpoint (`d` depuis le panneau Checkpoints).
- **Commentaire** (`c`) : prépare une citation du fichier sélectionné dans le composer.
- **Projet local non Git** : le panneau l'indique, et commit / push / PR sont
  refusés immédiatement côté TUI avec un message clair, sans appel RPC.

## Parité cœur avec T3 Code (browser/desktop)

La TUI couvre le cœur du pilotage d'agents :

- **Palette `Ctrl+K`** (commandes, projets, threads du projet courant) et **recherche
  globale `Ctrl+F`** dans tous les projets (threads, branches, projets, messages via
  `thread.search` sans `projectId`, bascule de projet à l'ouverture d'un résultat).
  Pour les nouveaux threads, la palette propose « Nouveau thread » (création directe
  avec l'agent par défaut, comme `Ctrl+N`) et « Nouveau thread (choisir agent /
  modèle / worktree) » (formulaire) ; changez ensuite le modèle avec `/model` ou
  `Ctrl+M`.
- **Panneaux/onglets** (`F2`/`F3`, `F7`) : Diff, Fichiers, Activité, Terminal serveur,
  Sous-agents, Checkpoints, Paramètres.
- **Contrôle du thread** : `Ctrl+M` change agent/provider/modèle/variant/mode à chaud
  (`thread.update`, handoff texte borné si changement de provider) ; `Maj+Tab` passe à
  l'agent suivant en appliquant ses défauts configurés ; `Ctrl+Q` gère la file
  (éditer, supprimer, promouvoir) ; `Ctrl+O` fork/rewind/citation de message ; rollback par
  checkpoint depuis le panneau Checkpoints.
- **Composer** : rappel du prompt (`↑` vide), stash (`Ctrl+S`), slash commands avec menu
  overlay filtrant en direct au-dessus du composer (`/help`, `/new [agent]` (création
  directe) ou `/new --choisir` (formulaire), `/projet`, `/diff`,
  `/files`, `/activity`, `/terminal`, `/settings`, `/setup` (alias `/config`), `/model`, `/mode`, `/stop`, `/queue`,
  `/fork`, `/rewind`, `/rollback`, `/search <q>`, `/export [md|json]`, `/exit` (alias
  `/quit`), etc.), templates
  Markdown personnalisés (`~/.config/rucher/commands/`) et commandes du provider ACP,
  mentions `@fichier`, pièces jointes et citations avec commentaire de revue.
- **Revue** : diff par périmètre (`non commité`, `dernier tour`, `branche vs base`, `commit`)
  chargé à l'ouverture du panneau, liste de fichiers fenêtrée avec patch toujours visible,
  filtre de diff, commentaires inline, rechargement fidèle au commit/checkpoint affiché,
  visualiseur/éditeur de fichiers (`fs.*`, conflit par hash, chemins validés) et
  checkpoints/rollback.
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
| `Ctrl+N` | Nouveau thread créé directement (défauts des Paramètres + surcharges de l'agent `orchestrator`) ; `/new --choisir` ou la palette dédiée ouvrent le formulaire, `/model` (`Ctrl+M`) modifie ensuite |
| `/new [agent]` | Créer un thread directement, avec l'agent nommé (id exact) ou `orchestrator` par défaut |
| `/new --choisir` | Ouvrir le formulaire de nouveau thread (agent éventuel présélectionné) |
| `Ctrl+E` | Changer de projet courant |
| `Ctrl+M` | Modifier agent / provider / modèle / variant / mode du thread |
| `Maj+Tab` | Passer à l'agent suivant (applique son provider/modèle/variant/mode configurés) |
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
| `↑` `↓` / `s` / `f` / `r` / `c` (panneau Diff) | Fichier précédent/suivant · périmètre suivant · filtre · recharger · commenter |
| `PgUp` / `PgDn` / molette (panneau Diff) | Défiler le patch du fichier sélectionné |
| `c` / `p` / `P` | Commit / push / PR (refusés immédiatement sur un projet local non Git) |
| `?` | Aide (raccourcis effectifs) |
| `Ctrl+C` | Copier la sélection active (ou le texte du composer au focus) — ne quitte pas |
| `/exit` (alias `/quit`) | Quitter l'application (commande slash) |

## Limites connues

- Les navigateurs intégrés, previews riches (HTML/PDF/images), voice/SnapShots, mobile/relay,
  workflows/schedules, multi-repo, side chats, `/goal`, revue de PR distante et intégrations
  issues restent hors périmètre (voir le plan `rucher-tui-parite-coeur`).
- Les modes de permission sont limités aux modes réellement exposés par le provider
  (`AutoAcceptEdits` est refusé si le provider ne le distingue pas ; pour Antigravity,
  `FullAccess` n'apparaît que si `args` contient `--dangerously-skip-permissions` et `Auto`
  retombe sur `default` averti quand le sandbox OS rend `auto` indisponible ;
  pour Claude CLI, `FullAccess` n'apparaît que si `args` contient
  `--dangerously-skip-permissions`, `AutoAcceptEdits` → `acceptEdits` et
  `ReadOnly` exige le mode `plan` de l'adaptateur ; pour Grok Build,
  `FullAccess` n'apparaît que si les args contiennent `--always-approve`,
  `--yolo` ou `--permission-mode=bypassPermissions`, `AutoAcceptEdits` →
  `acceptEdits` et `ReadOnly` exige le mode `plan` ; pour Kimi Code, les
  quatre modes sont exposés (`ReadOnly` → `plan` exigé, `AutoAcceptEdits` →
  `yolo`, `Auto` → `default`, `FullAccess` → `auto`) ; pour Muse Code
  (Meta), seuls `Auto` (`onRequest`, défaut Muse) et `FullAccess`
  (`allowAll`, exigé) existent — ni lecture seule ni édition spécifique ;
  pour GitHub Copilot, `ReadOnly` → mode `#plan` exigé + `allow_all = off`,
  `Auto` → `#agent` + `allow_all = off`, `FullAccess` → `#agent` +
  `allow_all = on` (requis), pas d'`AutoAcceptEdits` ; pour Z.ai ZCode (via
  le pont `zcode-acp-server`), les quatre modes existent (`ReadOnly` →
  `plan` exigé, `AutoAcceptEdits` → `edit`, `Auto` → `build`, `FullAccess`
  → `yolo` exigé) ; pour DeepSeek Harness,
  aucun mode ACP n'existe : seul `Auto` est exposé et les approbations sont
  demandées par outil).
- Les sous-agents sont câblés pour `fake` (tests), ACP (`subagent_update` et sessions
  enfants OpenCode via `_meta["opencode/child-session"]`) et Codex (`collabAgentToolCall`
  et `subAgentActivity`) ; les sous-agents encore `running` passent en `completed` à la
  fin du tour. Les protocoles qui n'émettent pas d'événement de sous-agent (ex. Vibe)
  n'affichent simplement rien.
- Rendu Markdown du transcript avec coloration syntaxique des blocs de code
  (`pulldown-cmark` + `syntect`), blocs non fermés gérés. Le rendu est fenêtré par
  blocs avec hauteurs visuelles mises en cache (`transcript::virtualize_rows_window`) :
  seule la fenêtre visible est matérialisée à chaque frame. Les caches Markdown sont
  des LRU bornés clé par empreinte du contenu et du thème (invalidés au rechargement
  à chaud du thème), le Markdown en streaming est incrémental et les blocs sans
  langage n'empruntent pas syntect ; le parser vt100 d'un terminal est libéré à sa
  fermeture (`TerminalExited`).
- Streaming throttlé : les deltas `run.delta` sont bufferisés et appliqués au tick TUI
  (120 ms, intervalle fixe ; un `RunDelta` seul ne déclenche pas de redraw avant le
  tick), et le message en cours est mis en cache Markdown par run ; un burst de
  deltas ne déclenche plus un re-parsing complet par delta.
- Rewind / rollback (time travel unifié) : `rewind` et `rollback` passent par la même
  restauration côté serveur et la TUI n'affiche le succès qu'après la réponse RPC (qui
  rapporte le détail déjà restauré) ; en cas d'échec, l'erreur du serveur est affichée et
  rien n'est tronqué. Pour les providers sans rollback natif (ACP : OpenCode, Vibe,
  Antigravity, Claude CLI, DeepSeek Harness, Grok Build, Kimi Code, Muse Code, GitHub Copilot, Z.ai ZCode) et les agents délégants, la restauration invalide la session provider
  (handoff) ; le tour suivant reçoit un contexte borné des messages restants. La capacité
  est relue sur le provider courant du registre après un changement de provider.
- Panneau Fichiers : `o` ouvre le fichier sélectionné avec l'application système par
  défaut (preview externe images/PDF/HTML), `Entrée` l'affiche dans la TUI, `e` l'édite.
