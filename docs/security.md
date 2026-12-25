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
  si le provider ne l'expose pas dans `capabilities.permission_modes`.
- Recherche et réglages : scopes `read`/`operate` inchangés, aucun secret stocké dans les
  réglages par défaut ; les journaux n'incluent ni jetons ni contenu brut des fichiers.
