# Sécurité de Rucher

## Modèle de menaces (assumé)

- **Une session `operate` ou `admin` équivaut à un shell avec les droits de l'utilisateur OS.** Rucher n'implémente pas de sandbox : les agents (ACP, Codex, `fake`) et le terminal PTY s'exécutent avec les permissions de l'utilisateur qui lance `rucher`.
- **Bind loopback par défaut** : `rucher serve` écoute sur `127.0.0.1:7878` (port éphémère si occupé). Pour un accès distant, utiliser un tunnel SSH ou Tailscale ; TLS n'est pas intégré.
- **Jetons** : 256 bits aléatoires (`getrandom`), jamais stockés en clair côté serveur (SHA-256 avec secret serveur), comparés en temps constant, transmis uniquement dans l'en-tête `Authorization: Bearer`.
- **Pairing** : code 8 caractères Crockford base32, TTL 5 minutes, usage unique, haché avec le secret serveur, rate-limit des tentatives de redemption (10/minute). Le jeton obtenu porte les scopes `read` + `operate`.
- **Scopes** : `read` (lecture), `operate` (écritures/actions), `admin` (émission de codes de pairing). `POST /admin/pairing-codes` est refusé hors loopback et exige le scope `admin`.
- **`server.json`** contient le jeton admin local en clair (fichier `0600` sur Unix) : ne jamais le committer ni le partager. `.gitignore` et le répertoire `~/.rucher` sont hors dépôt.
- **Journalisation** : aucun jeton ni code de pairing n'est journalisé ; les erreurs tronquent les sorties stderr provider dans un anneau borné.
- **Arrêt** : `Ctrl+C` émet `server.stopping`, annule les workers et arrête l'orchestrateur ; les process enfants sont tués avec leur arbre (Job Objects Windows / groupes de process Unix).

## Hors périmètre

TLS intégré, OAuth/MCP, multi-utilisateur, isolation sandbox des agents, chiffrement de la base SQLite locale.
