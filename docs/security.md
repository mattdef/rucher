# Sécurité de Rucher

## Modèle de menaces (assumé)

- **Une session `operate` ou `admin` équivaut à un shell avec les droits de l'utilisateur OS.** Rucher n'implémente pas de sandbox : les agents (ACP, Codex, `fake`) et le terminal PTY s'exécutent avec les permissions de l'utilisateur qui lance `rucher`.
- **Bind loopback par défaut** : `rucher serve` écoute sur `127.0.0.1:7878` (port éphémère si occupé). Pour un accès distant, utiliser un tunnel SSH, Tailscale ou un reverse proxy TLS local ; TLS n'est pas intégré. Voir [ops.md](ops.md#accès-distant) (exemples SSH/Caddy/nginx, blocage de `/admin/*` côté proxy).
- **Jetons** : 256 bits aléatoires (`getrandom`), jamais stockés en clair côté serveur (SHA-256 avec secret serveur), comparés en temps constant, transmis uniquement dans l'en-tête `Authorization: Bearer`. Préférer `rucher attach --pair <code>` (ou le jeton mémorisé) à `--token` en ligne de commande, visible dans la liste des process.
- **Pairing** : code 8 caractères Crockford base32, TTL 5 minutes, usage unique, haché avec le secret serveur, rate-limit des tentatives de redemption (10/minute, vérifié en HTTP : 401 puis 429, y compris pour un code valide pendant la fenêtre). Le jeton obtenu porte les scopes `read` + `operate`.
- **Scopes** : `read` (lecture), `operate` (écritures/actions), `admin` (émission de codes de pairing). `POST /admin/pairing-codes` est refusé hors loopback et exige le scope `admin`. Un test table-driven classe et vérifie chaque méthode RPC connue (`read` vs `operate`) ainsi que le refus du scope `admin` sur HTTP pour les jetons `read`/`operate`.
- **`server.json` et `tokens.json`** contiennent des jetons en clair : permissions restreintes au propriétaire courant via `write_private_file` — mode `0600` sur Unix, DACL Windows protégée `D:P(A;;FA;;;OW)(A;;FA;;;SY)` (propriétaire + SYSTEM uniquement, héritage du répertoire parent coupé). Le contenu n'est écrit qu'après application des permissions. Ne jamais les committer ni les partager ; `.gitignore` et le répertoire `~/.rucher` sont hors dépôt.
- **Journalisation** : aucun jeton ni code de pairing n'est journalisé ; les erreurs tronquent les sorties stderr provider dans un anneau borné. Le filtre `tracing` plafonne toujours `tungstenite` et `tokio_tungstenite` à `warn` (leurs traces de handshake peuvent inclure l'en-tête `Authorization: Bearer`) même avec `RUCHER_LOG=trace`. Un test d'intégration capture les traces d'un flux complet (admin, pairing, RPC, stderr provider avec clé factice) et vérifie qu'aucun jeton, code ou clé n'y apparaît.
- **Arrêt** : `Ctrl+C` (et SIGTERM sous Unix) émet `server.stopping`, annule les workers et arrête l'orchestrateur ; les process enfants sont tués avec leur arbre (Job Objects Windows / groupes de process Unix).

### Audit `unsafe`

Les trois seuls fichiers qui utilisaient `#![allow(unsafe_code)]` en tête ont
été relus bloc par bloc ; l'autorisation globale est retirée et remplacée par
`#[allow(unsafe_code)]` au niveau de chaque fonction/bloc concerné, le lint
workspace `unsafe_code = "deny"` protégeant tout le reste. Conclusion par
mécanisme, invariants vérifiés et commentaires `SAFETY` distincts par appel :

- **`providers/src/win_job.rs` (Job Objects Windows)** : `JobObject` est
  l'unique propriétaire du handle créé par `CreateJobObjectW(null, null)`
  (anonyme, sûr) puis limité à `KILL_ON_JOB_CLOSE` via un tampon
  initialisé vivant pendant l'appel. `assign` n'accepte qu'un handle de
  processus vivant non nul emprunté par l'appelant (propriété conservée par
  le `Child`). `terminate`/`Drop` n'opèrent que sur le handle valide détenu
  jusqu'à la fermeture unique au `Drop`. L'implémentation `unsafe Send` est
  justifiée : handle noyau unique, opérations thread-safe, aucun état Rust
  partagé.
- **`providers/src/supervise.rs` (groupes de process Unix)** : seul appel
  `libc::kill(-pgid, SIGKILL)` dans `ProcessTree::terminate`. `pgid` est
  désormais exigé strictement positif (jamais `kill(0)`) ; c'est le pid du
  chef du groupe dédié créé par `process_group(0)` au spawn ou le shell PTY
  issu de `setsid` — jamais le groupe de l'appelant ; `-pgid` ne déborde pas.
  Un groupe déjà disparu rend `ESRCH`, ignoré ; le `ProcessTree` est conservé
  tant que l'enfant l'est, ce qui borne le risque de réutilisation de pid.
- **`server/src/private_fs.rs` (DACL Windows des fichiers de jetons)** :
  descripteur construit depuis une SDDL constante (`D:P(A;;FA;;;OW)(A;;FA;;;SY)`)
  allouée par l'OS, libérée exactement une fois par `LocalFree` sur chaque
  chemin de sortie. La DACL extraite pointe *dans* le descripteur : elle
  n'est jamais libérée seule et le descripteur reste vivant pendant
  `SetNamedSecurityInfoW` (l'OS copie la DACL sur le fichier). Le contenu
  secret n'est écrit qu'après application de la DACL protégée. Le test ACL
  Windows suit les mêmes invariants (chaîne allouée par l'OS référencée
  tant qu'elle vit, copie immédiate, libérations uniques).

Aucun autre code `unsafe` n'a été introduit ; `cargo check` sur Windows et
Unix reste vert avec `unsafe_code = "deny"` au niveau workspace.

## Hors périmètre

TLS intégré, OAuth/MCP, multi-utilisateur, isolation sandbox des agents, chiffrement de la base SQLite locale.

## Surface TUI v2 (fichiers, terminaux, recherche)

- `fs.*` : chemins résolus sous le workspace du thread (worktree ou racine du projet), refus des
  chemins absolus, préfixes de lecteur (`C:...`), `..`, octets NUL, noms de périphériques réservés
  Windows (`CON`, `NUL`, `COM1`, `LPT9`, …) et flux alternatifs (`fichier:flux`), sorties par
  lien symbolique ou jonction/point de réparation Windows ; `fs.list` ignore les liens et
  jonctions (pas de traversée hors workspace) et compare `.git`/`node_modules`/`target` sans tenir
  compte de la casse ; chemins insensibles à la casse Windows couverts par test ; lecture/écriture
  bornées (256 Kio / 1 Mio) ; écriture avec contrôle de hash pour détecter les modifications
  concurrentes de l'agent.
- `terminal.*` : PTY possédés par le serveur ; entrée/sortie limitées aux sessions du thread
  demandé ; processus tués à la fermeture/archivage ; aucune séquence n'est exécutée par le
  serveur (le rendu VT est côté client) ; réponse automatique DSR ConPTY uniquement.
- `thread.update` : changement de provider validé contre le registre ; mode de permission refusé
  si le provider ne le déclare pas dans `capabilities.permission_modes`.
- Recherche et réglages : scopes `read`/`operate` inchangés, aucun secret stocké dans les
  réglages par défaut ; les journaux n'incluent ni jetons ni contenu brut des fichiers.

## Google Antigravity (`agy acp`)

- Le provider `antigravity` lance le binaire officiel **Antigravity CLI** (`agy acp`) en ACP v1
  sur stdio, avec les droits de l'utilisateur OS comme les autres agents (Rucher n'ajoute pas de
  sandbox ; le sandbox terminal d'Antigravity est optionnel et dépend de l'OS/du compte).
- **Pas de secret dans Rucher** : `agy` gère seul son authentification (keyring OS) ; Rucher ne
  lit ni ne copie les jetons. `GEMINI_API_KEY` n'est utilisée que si elle est déjà présente dans
  l'environnement du serveur (héritée par le processus enfant, jamais écrite dans les requêtes
  JSON-RPC ni journalisée). `RUCHER_ANTIGRAVITY_AUTH_METHOD` ne contient qu'un identifiant de
  méthode (`oauth-personal`, `gemini-api-key`…), jamais de secret.
- **`--dangerously-skip-permissions`** (opt-in explicite dans `[providers.antigravity] args`)
  désactive les demandes d'approbation d'Antigravity et expose `FullAccess` : à réserver à un
  environnement jetable. Par défaut, `FullAccess` n'est pas proposé et `Auto` retombe sur
  `default` (approbations demandées) si le sandbox OS n'est pas disponible.
- Le processus enfant reçoit `AGY_CLI_DISABLE_AUTO_UPDATE=true` (surchargeable) pour éviter les
  conflits de verrou de l'auto-updater ; les erreurs stderr restent bornées par l'anneau commun
  (200 lignes, 512 caractères).
- Une méthode d'authentification `type: "terminal"` n'est jamais passée à `authenticate` ;
  Rucher n'annonce pas `clientCapabilities.auth.terminal`.

## Claude CLI (`claude-agent-acp`)

- Le provider `claude` lance l'adaptateur officiel **`claude-agent-acp`**
  (`@agentclientprotocol/claude-agent-acp`) en processus enfant ACP v1 sur stdio
  (Claude Code CLI n'a pas de mode ACP natif ; l'ancien nom `claude-code-acp` est
  toléré en fallback de résolution), avec les droits de l'utilisateur OS comme les
  autres agents — Rucher n'ajoute pas de sandbox.
- **Auth gérée par Claude CLI** : Rucher ne copie ni ne stocke les jetons Claude.
  Les variables d'environnement de l'utilisateur (`ANTHROPIC_API_KEY`,
  `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`, `CLAUDE_CONFIG_DIR`,
  `CLAUDE_CODE_EXECUTABLE`) sont héritées par le processus enfant et ne sont
  **jamais journalisées** ; la sonde `rucher doctor`/`rucher setup` teste seulement
  leur présence (non vide) puis exécute `claude auth status` borné à 5 s, sans
  jamais lire ni logger de secret.
- **`--dangerously-skip-permissions`** (opt-in explicite dans
  `[providers.claude] args`) contourne les demandes d'approbation de Claude et
  expose `FullAccess` (`bypassPermissions`) : à réserver à un environnement
  jetable. Par défaut, `FullAccess` n'est pas proposé et `ReadOnly` exige le mode
  `plan` (échec explicite sinon, jamais un repli permissif silencieux).
- Les erreurs stderr du processus enfant restent bornées par l'anneau commun
  (200 lignes, 512 caractères).

## DeepSeek Harness (`dsh --profile acp`)

- Le provider `deepseek` lance le harnais CLI officiel **DeepSeek Harness**
  (`dsh --profile acp`, package `@deepseek-ai/dsh`) en processus enfant ACP v1
  sur stdio, avec les droits de l'utilisateur OS comme les autres agents —
  Rucher n'ajoute pas de sandbox. `stdout` est réservé au protocole ACP ;
  `stderr` reste borné par l'anneau commun (200 lignes, 512 caractères).
- **Aucun credential copié ni stocké par Rucher** : l'authentification est
  gérée par le harnais (`authMethods: []`, aucun `authenticate` émis par
  Rucher). `DEEPSEEK_API_KEY` et `DSH_HOME` sont héritées de l'environnement
  du serveur si elles y sont définies et ne sont **jamais journalisées**.
- La sonde `rucher doctor`/`rucher setup` ne teste que la présence : variable
  `DEEPSEEK_API_KEY` non vide, clé non vide dans `$DSH_HOME/.env`
  (`~/.dsh/.env` par défaut — seule la clé booléenne est examinée), ou
  `$DSH_HOME/.credentials.yaml` non vide (`metadata.len() > 0` uniquement,
  contenu jamais lu ni journalisé).
- **Auto-patch compte Desktop** : au démarrage du registre (mode auto
  uniquement), Rucher lit `.credentials.yaml` **structurellement**
  (ligne à ligne, par indentation) pour détecter la présence d'un token
  sous `deepseek-account-platform/default` — la valeur du token n'est
  examinée que pour son caractère non vide, jamais copiée ni journalisée.
  Si le login compte Desktop est présent, il écrit l'overlay **sans
  secret** `$DSH_HOME/rucher-acp-account.patch.yml` (`provider:
  deepseek-account` + modèle du profil desktop) et lance
  `dsh --profile acp --patch <overlay>` ; les profils/config DSH existants
  ne sont jamais modifiés. Des `args` explicites désactivent cet auto-patch.
- **Modes** : DSH n'expose aucun mode ACP ; seul `Auto` est annoncé et les
  approbations passent par `session/request_permission`. La variable
  `DSH_PERMISSION_MODE` du harnais (défaut `workspace-write`) reste hors de
  l'interface Rucher : `DSH_PERMISSION_MODE=danger-full-access` désactive
  les approbations côté DSH — à réserver à un environnement contrôlé,
  jamais posé par Rucher lui-même.

## Grok Build (`grok agent stdio`)

- Le provider `grok` lance le CLI officiel **Grok Build** (`grok agent stdio`,
  xAI) en processus enfant ACP v1 sur stdio, avec les droits de
  l'utilisateur OS comme les autres agents — Rucher n'ajoute pas de sandbox.
- **Auth sans lecture de secret côté Rucher** : `XAI_API_KEY` n'est utilisée
  que si elle est déjà présente dans l'environnement du serveur (héritée par
  le processus enfant, jamais écrite dans les requêtes JSON-RPC ni
  journalisée ; le seul signal transmis est le choix de la méthode
  `authenticate`, toujours avec `_meta: { "headless": true }`).
  `RUCHER_GROK_AUTH_METHOD` ne contient qu'un identifiant de méthode
  (`xai.api_key`, `cached_token`…), jamais de secret. La sonde
  `rucher doctor`/`setup` teste seulement la présence : `XAI_API_KEY` non
  vide, ou `$GROK_HOME/auth.json` non vide (`metadata.len() > 0` uniquement,
  contenu jamais lu ni journalisé).
- **`--always-approve` / `--yolo` / `--permission-mode=bypassPermissions`**
  (opt-in explicite dans `[providers.grok] args`) contourne les demandes
  d'approbation de Grok et expose `FullAccess` (`bypassPermissions`) : à
  réserver à un environnement jetable. Par défaut, `FullAccess` n'est pas
  proposé et `ReadOnly` exige le mode `plan` (échec explicite sinon, jamais
  un repli permissif silencieux).
- Les erreurs stderr du processus enfant restent bornées par l'anneau commun
  (200 lignes, 512 caractères).

## Kimi Code (`kimi acp`)

- Le provider `kimi` lance le CLI officiel **Kimi Code** (`kimi acp`,
  Moonshot) en processus enfant ACP v1 sur stdio, avec les droits de
  l'utilisateur OS comme les autres agents — Rucher n'ajoute pas de sandbox.
- **Aucun credential copié ni stocké par Rucher** : la méthode d'auth
  annoncée est de type `terminal` (`kimi login` au terminal, OAuth device
  flow) et n'est jamais passée à `authenticate`. Les variables
  d'environnement `KIMI_MODEL_NAME` / `KIMI_MODEL_API_KEY` et
  `KIMI_CODE_HOME` sont héritées de l'environnement du serveur si elles y
  sont définies et ne sont **jamais journalisées** ; `KIMI_API_KEY` seul
  (ignoré par la CLI actuelle) n'est jamais présenté comme suffisant.
- La sonde `rucher doctor`/`setup` ne teste que la présence : paire
  `KIMI_MODEL_NAME` + `KIMI_MODEL_API_KEY` non vides, au moins un `.json`
  non vide dans `$KIMI_CODE_HOME/credentials/` (taille uniquement, contenu
  jamais lu ni journalisé), ou au moins un `[providers.*]` avec
  `api_key`/`api_key_env` non vide dans `$KIMI_CODE_HOME/config.toml`
  (parsé en TOML, valeurs jamais journalisées ni affichées).
- **Modes** : les quatre modes Rucher sont exposés (`ReadOnly → plan`
  exigé, `AutoAcceptEdits → yolo`, `Auto → default`, `FullAccess → auto`) —
  `auto` approuve automatiquement les opérations sensibles côté Kimi : à
  réserver aux environnements où ce niveau d'autonomie est voulu.
- Les erreurs stderr du processus enfant restent bornées par l'anneau commun
  (200 lignes, 512 caractères).

## Muse Code (`muse acp`, Meta)

- Le provider `muse` lance le CLI officiel **Muse Code** (Meta Platforms —
  produit Meta, pas Amazon) `muse acp` en processus enfant ACP v1 sur
  stdio, avec les droits de l'utilisateur OS comme les autres agents —
  Rucher n'ajoute pas de sandbox.
- **Aucun credential copié ni stocké par Rucher** : l'authentification est
  gérée par le CLI (`muse login` au terminal, méthode ACP à elicitation URL
  non supportée par Rucher — aucun `authenticate` automatique émis).
  `META_API_KEY`, `MUSE_AUTH_PATH`, `MUSE_INSTALL_DIR` et `XDG_CONFIG_HOME`
  sont héritées de l'environnement du serveur si elles y sont définies et ne
  sont **jamais journalisées**.
- La sonde `rucher doctor`/`setup` ne teste que la présence :
  `META_API_KEY` non vide, ou `~/.config/muse/auth.json` (ordre :
  `MUSE_AUTH_PATH`, `XDG_CONFIG_HOME/muse/auth.json`, `HOME/.config/muse/auth.json`)
  dont l'objet `providers` est non vide (JSON parsé en booléen — après
  `muse logout` le fichier subsiste mais `providers` est vidé — valeurs
  jamais journalisées).
- **Modes** : seuls `Auto` (`onRequest`) et `FullAccess` (`allowAll`) sont
  exposés ; `allowAll` désactive les demandes d'approbation côté Muse : à
  réserver à un environnement jetable. Aucun mode lecture seule n'existe —
  ne pas confondre un thread `Auto` avec une garantie read-only.
- Les erreurs stderr du processus enfant restent bornées par l'anneau commun
  (200 lignes, 512 caractères).

## GitHub Copilot (`copilot --acp --stdio`)

- Le provider `copilot` lance le CLI officiel **GitHub Copilot**
  (`copilot --acp --stdio`) en processus enfant ACP v1 sur stdio, avec les
  droits de l'utilisateur OS comme les autres agents — Rucher n'ajoute pas
  de sandbox.
- **Aucun credential copié ni stocké par Rucher** : l'authentification est
  gérée par le CLI (`copilot login`, keychain OS ou `~/.copilot/config.json` ;
  aucun `authenticate` automatique émis). `COPILOT_GITHUB_TOKEN`, `GH_TOKEN`,
  `GITHUB_TOKEN` et `COPILOT_HOME` sont héritées de l'environnement du
  serveur si elles y sont définies et ne sont **jamais journalisées** — la
  sonde ne rapporte que le nom de la variable présente, jamais sa valeur.
  Seuls les PAT fine-grained (`github_pat_`) et jetons `gho_`/`ghu_` sont
  supportés par GitHub : les PAT classiques `ghp_` sont refusés et ne
  doivent pas être présentés comme une voie d'auth valide.
- La sonde `rucher doctor`/`setup` ne teste que la présence : variable de
  jeton non vide, ou login attesté dans `$COPILOT_HOME/config.json` /
  `~/.copilot/config.json` (`loggedInUsers` non vide ou `copilot_tokens`
  non vide, JSON parsé en booléen, valeurs jamais journalisées).
- **Modes** : `FullAccess` = mode `#agent` + `allow_all = on` désactive les
  demandes d'approbation côté Copilot : à réserver à un environnement
  jetable. `ReadOnly` exige le mode `#plan` (+ `allow_all = off`, éteint en
  premier) : erreur explicite sinon, jamais un repli permissif silencieux.
- Les erreurs stderr du processus enfant restent bornées par l'anneau commun
  (200 lignes, 512 caractères).

## Z.ai ZCode (`zcode-acp-server`)

- Le provider `zcode` lance le pont ACP **communautaire** `zcode-acp-server`
  (processus enfant Node.js, non affilié à Z.ai), qui lance lui-même le CLI
  ZCode (`zcode app-server --stdio`) : comme les autres agents, l'ensemble
  tourne avec les droits de l'utilisateur OS — Rucher n'ajoute pas de
  sandbox.
- **Aucun credential copié ni stocké par Rucher** : les credentials sont
  gérés par ZCode/pont dans `$ZCODE_HOME` (`~/.zcode` par défaut :
  `v2/config.json`, `provider_config.json`, `credentials.json`, et compte
  pont `v2/acp-accounts.json` owner-only créé par `zcode-acp setup`).
  Rucher n'envoie que l'identifiant de méthode `zcode-credentials` à
  `authenticate` (vérification de disponibilité par le pont, aucun secret en
  JSON) ; `RUCHER_ZCODE_AUTH_METHOD` ne contient qu'un identifiant de
  méthode. La sonde `rucher doctor`/`setup` vérifie seulement qu'au moins
  un de ces fichiers est non vide (`metadata.len() > 0`, contenu jamais lu
  ni journalisé).
- **Modes** : `FullAccess` = mode `yolo` désactive les prompts de permission
  ordinaires côté ZCode (deny/hooks peuvent rester) : à réserver à un
  environnement jetable. `ReadOnly` exige `plan` — qui restreint
  écritures/commandes sans être un sandbox OS strict : erreur explicite
  sinon. Le mode `auto` interne de ZCode n'est jamais sélectionné par
  Rucher.
- Les erreurs stderr des processus enfants restent bornées par l'anneau
  commun (200 lignes, 512 caractères).
