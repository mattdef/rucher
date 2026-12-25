# Exploitation, service et distribution

Ce document couvre le mode headless (`rucher serve`), les logs, l'accès distant, les
diagnostics et la distribution (archives, checksums, paquets).

## Serveur headless (`rucher serve`)

```sh
rucher serve [--host 127.0.0.1] [--port 7878] [--data-dir ~/.rucher] \
             [--log-file ~/.rucher/logs/rucher.log] [--log-level info]
```

- Écoute par défaut sur `127.0.0.1:7878` (loopback uniquement ; port éphémère si occupé).
- `--log-file` écrit dans un fichier à rotation quotidienne UTC (préfixe fourni, ex.
  `rucher.log.2026-12-25`), 14 fichiers conservés ; sans option, les logs vont sur stderr.
- `--log-level` accepte un filtre `tracing` (`info`, `debug`, `rucher_server=debug`, …) ;
  défaut `info` pour `serve`. Variables d'environnement équivalentes : `RUCHER_LOG`
  (prioritaire sur `RUST_LOG`) et `RUCHER_LOG_FILE`. Les autres commandes ne journalisent
  que si `RUCHER_LOG`/`RUST_LOG` ou `RUCHER_LOG_FILE` est défini.
- Arrêt gracieux sur `Ctrl+C` (SIGINT) et, sous Unix, SIGTERM : `server.stopping` est
  publié, les workers et l'orchestrateur s'arrêtent, `server.json` est supprimé.
- Santé : `curl http://127.0.0.1:7878/health` (réponse JSON `{"status":"ok","name":"rucher","version":...}`).
- État local : `~/.rucher/server.json` contient le port, le PID et le jeton admin
  (permissions propriétaire ; ne jamais le partager).

### Service systemd (Linux, utilisateur)

Un modèle est fourni dans `packaging/systemd/rucher.service` :

```sh
mkdir -p ~/.config/systemd/user ~/.rucher/logs
cp packaging/systemd/rucher.service ~/.config/systemd/user/
# adapter ExecStart (chemin du binaire) si nécessaire
systemctl --user daemon-reload
systemctl --user enable --now rucher.service
systemctl --user status rucher.service
journalctl --user -u rucher.service -f
```

Pour un service système, adapter `User=`/`Group=` et les chemins absolus dans
`ExecStart`, puis installer dans `/etc/systemd/system/rucher.service`.

### Tâche planifiée Windows

Rucher n'est pas un service Windows natif ; les scripts fournis créent une tâche
planifiée au démarrage de session de l'utilisateur courant :

```powershell
.\packaging\windows\install-rucher-task.ps1 `
  -BinaryPath "$env:USERPROFILE\.cargo\bin\rucher.exe" `
  -LogFile "$env:USERPROFILE\.rucher\logs\rucher.log"
# vérifier
Invoke-RestMethod http://127.0.0.1:7878/health
# supprimer
.\packaging\windows\uninstall-rucher-task.ps1
```

La tâche redémarre automatiquement le serveur en cas d'échec (3 tentatives espacées
d'une minute) et journalise dans le fichier indiqué (rotation quotidienne).

## Accès distant

TLS n'est pas intégré et `POST /admin/pairing-codes` est refusé hors loopback : ne pas
exposer le port en clair sur Internet. Deux options recommandées :

### Tunnel SSH (le plus simple)

```sh
# sur la machine distante : créer un code de pairing (TTL 5 min, usage unique)
rucher pair --data-dir ~/.rucher

# sur la machine locale : tunnel puis attachement via le code
ssh -N -L 7878:127.0.0.1:7878 utilisateur@serveur.example &
rucher attach 127.0.0.1:7878 --pair <CODE>
```

Le jeton obtenu est mémorisé localement (`~/.rucher/tokens.json`, permissions
propriétaire) pour les connexions suivantes.

### Reverse proxy TLS (Caddy, nginx, …)

Faire écouter `rucher serve --host 127.0.0.1 --port 7878` derrière un proxy local qui
termine TLS et relaie WebSocket (`Upgrade`/`Connection`) :

```caddyfile
rucher.example.com {
    reverse_proxy 127.0.0.1:7878
    @admin path /admin/*
    respond @admin 403
}
```

Avec nginx : `proxy_http_version 1.1; proxy_set_header Upgrade $http_upgrade;
proxy_set_header Connection "upgrade";` et un `location /admin/ { deny all; }`.
Créer les codes de pairing localement (SSH) plutôt que via le proxy public, puis
s'attacher avec `rucher attach rucher.example.com --pair <CODE>` si le proxy route
aussi `/pair/redeem` (ou `--token` déjà obtenu). Voir aussi [security.md](security.md).

## Logs et diagnostic

- Logs serveur : `--log-file` / `RUCHER_LOG_FILE` (rotation quotidienne, 14 fichiers) ou
  stderr/journald ; filtre via `--log-level` / `RUCHER_LOG`.
- Export de diagnostic (sans secret : chemins, versions, disponibilité providers,
  présence d'auth, statut sandbox, suggestions) :

  ```sh
  rucher doctor --json > rucher-diag.json
  ```

  Le diagnostic texte reste disponible via `rucher doctor`.
- En cas de souci provider, `rucher doctor` signale les binaires introuvables, l'auth
  manquante et le statut de la sandbox Windows Codex ; `RUCHER_LOG=debug` détaille les
  échanges serveur/provider.

## Distribution

### Archives et checksums

Le workflow `.github/workflows/release.yml` produit, pour chaque tag `v*`, quatre
archives (Linux x64, Windows x64, macOS arm64/x64) contenant le binaire `rucher`, les
complétions shell, README et LICENSE, ainsi que :

- `SHA256SUMS` : empreintes SHA-256 des quatre archives (généré par
  `scripts/render-package-manifests.sh`) ;
- `rucher-<version>-packaging.tar.gz` : manifestes prêts à soumettre pour Homebrew,
  Scoop, winget et AUR.

Vérification après téléchargement :

```sh
sha256sum -c SHA256SUMS        # Linux
shasum -a 256 -c SHA256SUMS    # macOS
```

### Paquets (manifestes générés à chaque release)

Le bundle `packaging` contient :

- `homebrew/rucher.rb` : formula pour un tap Homebrew (`Formula/rucher.rb`) ;
- `scoop/rucher.json` : manifeste Scoop (bucket ou installation directe) ;
- `winget/mattdef.Rucher*.yaml` : manifestes multi-fichiers pour
  `microsoft/winget-pkgs` (`wingetcreate submit` ou PR manuelle) ;
- `aur/PKGBUILD` : paquet binaire `rucher-bin` (renseigner le `Maintainer` avant envoi
  sur AUR).

La publication vers ces index externes (PR winget, dépôt de tap/bucket, AUR) reste une
étape manuelle car elle dépend de comptes et dépôts tiers ; les manifestes générés
contiennent déjà URL, versions et SHA-256 de la release. `cargo binstall` reste
disponible via les métadonnées `[package.metadata.binstall]` de `apps/rucher` et
`cargo install --path apps/rucher`.

### macOS

Les archives macOS (arm64 et x64) sont produites par la release mais restent
**best-effort** : macOS n'est pas couvert par la CI (jobs annulés par l'infrastructure
GitHub, voir [status.md](status.md)), donc non validé automatiquement.
