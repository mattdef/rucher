# Sécurité de Rucher

## Modèle de menaces (assumé)

- **Une session `operate` ou `admin` équivaut à un shell avec les droits de l'utilisateur OS.** Rucher n'implémente pas de sandbox : les agents (ACP, Codex, `fake`) et le terminal PTY s'exécutent avec les permissions de l'utilisateur qui lance `rucher`.
- **Bind loopback par défaut** : `rucher serve` écoute sur `127.0.0.1:7878` (port éphémère si occupé). Pour un accès distant, utiliser un tunnel SSH ou Tailscale ; TLS n'est pas intégré.
- **Jetons** : 256 bits aléatoires (`getrandom`), jamais stockés en clair côté serveur (SHA-256 avec secret serveur), comparés en temps constant, transmis uniquement dans l'en-tête `Authorization: Bearer`.
- **Pairing** : code 8 caractères Crockford base32, TTL 5 minutes, usage unique, haché avec le secret serveur, rate-limit des tentatives de redemption (10/minute). Le jeton obtenu porte les scopes `read` + `operate`.
- **Scopes** : `read` (lecture), `operate` (écritures/actions), `admin` (émission de codes de pairing). `POST /admin/pairing-codes` est refusé hors loopback et exige le scope `admin`.
- **`server.json` et `tokens.json`** contiennent des jetons en clair : permissions restreintes au propriétaire courant via `write_private_file` — mode `0600` sur Unix, DACL Windows protégée `D:P(A;;FA;;;OW)(A;;FA;;;SY)` (propriétaire + SYSTEM uniquement, héritage du répertoire parent coupé). Le contenu n'est écrit qu'après application des permissions. Ne jamais les committer ni les partager ; `.gitignore` et le répertoire `~/.rucher` sont hors dépôt.
- **Journalisation** : aucun jeton ni code de pairing n'est journalisé ; les erreurs tronquent les sorties stderr provider dans un anneau borné.
- **Arrêt** : `Ctrl+C` émet `server.stopping`, annule les workers et arrête l'orchestrateur ; les process enfants sont tués avec leur arbre (Job Objects Windows / groupes de process Unix).

## Hors périmètre

TLS intégré, OAuth/MCP, multi-utilisateur, isolation sandbox des agents, chiffrement de la base SQLite locale.

## Surface TUI v2 (fichiers, terminaux, recherche)

- `fs.*` : chemins résolus sous le workspace du thread (worktree ou racine du projet), refus des
  chemins absolus, de `..` et des sorties par lien symbolique ; lecture/écriture bornées
  (256 Kio / 1 Mio) ; écriture avec contrôle de hash pour détecter les modifications concurrentes
  de l'agent.
- `terminal.*` : PTY possédés par le serveur ; entrée/sortie limitées aux sessions du thread
  demandé ; processus tués à la fermeture/archivage ; aucune séquence n'est exécutée par le
  serveur (le rendu VT est côté client) ; réponse automatique DSR ConPTY uniquement.
- `thread.update` : changement de provider validé contre le registre ; mode de permission refusé
  si le provider ne l'expose pas dans `capabilities.permission_modes`.
- Recherche et réglages : scopes `read`/`operate` inchangés, aucun secret stocké dans les
  réglages par défaut ; les journaux n'incluent ni jetons ni contenu brut des fichiers.
