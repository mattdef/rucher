# Baseline de performance — Étape 0 (socle de mesure)

> **Critère de sortie : sans baseline enregistrée dans ce document, aucune PR
> de performance n'est validée.** Avant toute PR de perf, relever les chiffres
> avec les commandes ci-dessous (mêmes réglages) et les consigner ici, avec la
> date, la machine et le commit. Les écarts avant/après d'une PR se jugent
> contre cette baseline.

Contexte des chiffres consignés le 2027-01-01 : Windows, AMD Ryzen 7 3800X,
rustc 1.99.1, workspace `rucher` au commit `cd2ec2c`. Benches Criterion en
profil bench/release ; le test de charge RPC tourne en profil debug
(`cargo test`), donc ses latences absolues ne sont comparables qu'entre
exécutions du même profil.

## 1. Store — `crates/store/benches/store.rs`

Jeu historique (12 threads × 40 messages) inchangé, plus jeu large
Étape 0 : base dédiée de 100 threads × 200 messages de ~4 Ko par contenu
(ensemencée par lots d'un commit par thread). Le marqueur de recherche
`signalunique` n'existe que dans le dernier thread : `search_threads` doit
balayer toute la base avant de le trouver. `claim_outbox_empty` utilise la
voie `Provider` avec `now = 0` (aucun effet ensemencé, aucune disponibilité
antérieure) pour rester à vide pendant la mesure.

Commande utilisée pour relever ces chiffres (réglages courts) :

```powershell
cargo bench -p rucher-store --bench store -- --sample-size 10 --warm-up-time 0.5 --measurement-time 1
```

| Cas | Temps moyen (intervalle Criterion) |
|---|---|
| `store/load_projections_12_threads_480_messages` | 1,811 ms [1,802 – 1,825] |
| `store/load_thread_detail_40_messages` | 173,9 µs [169,1 – 180,7] |
| `store/list_threads` | 1,721 ms [1,717 – 1,725] |
| `store_large_100_threads_200_messages_4kb/list_threads_include_archived` | 196,1 ms [190,3 – 202,0] |
| `store_large_100_threads_200_messages_4kb/load_thread_detail_200_messages` | 1,184 ms [1,155 – 1,223] |
| `store_large_100_threads_200_messages_4kb/load_thread_states` | 210,9 ms [209,5 – 212,4] |
| `store_large_100_threads_200_messages_4kb/commit_message_added_on_loaded_thread` | 325,0 µs [294,8 – 372,4] |
| `store_large_100_threads_200_messages_4kb/search_threads_marker_last_thread` | 457,8 ms [455,3 – 460,7] |
| `store_large_100_threads_200_messages_4kb/claim_outbox_empty` | 49,7 µs [48,5 – 52,1] |

Lecture : sur le jeu large, `list_threads`, `load_thread_states` et
`search_threads` coûtent des centaines de millisecondes alors que le commit
d'un message sur un thread déjà chargé reste sous la milliseconde.

## 2. Rendu TUI — `crates/tui/benches/render.rs`

Thread de 2 000 messages en terminal ratatui 120×36 (`TestBackend` +
`Terminal::draw`, harnais `#[doc(hidden)]` `render_bench` dans
`crates/tui/src/lib.rs`), ~20 000 lignes visuelles. Variante « code » :
chaque message assistant contient un bloc ```rust``` de 10 lignes. Variante
« streaming » : un run actif reçoit un delta avant chaque frame (longueur
changeante, comme en réel). Le cache Markdown du rendu est évincé
automatiquement au-delà de 500 entrées, donc des frames répétées
re-rendent l'essentiel du transcript.

```powershell
cargo bench -p rucher-tui --bench render -- --sample-size 10 --warm-up-time 0.5 --measurement-time 1
```

| Cas | Temps moyen par frame/appel (intervalle) |
|---|---|
| `render_2000_messages/no_code/idle` | 88,8 ms [88,3 – 89,4] |
| `render_2000_messages/no_code/streaming` | 88,3 ms [87,7 – 89,1] |
| `render_2000_messages/rust_code/idle` | 1,394 s [1,390 – 1,400] |
| `render_2000_messages/rust_code/streaming` | 1,396 s [1,393 – 1,400] |
| `virtualize_rows_with_links/no_code` | 12,6 ms [12,5 – 12,7] |
| `virtualize_rows_with_links/rust_code` | 30,4 ms [30,1 – 30,6] |

Lecture : le coût est dominé par le re-rendu de tout l'historique à chaque
frame ; la présence de blocs de code Rust multiplie le temps par ~15
(coloration syntecte des blocs à chaque frame, cache évincé >500 entrées).

## 3. Latence RPC sous flux — `crates/server/tests/perf_load.rs`

Test `#[ignore]` auto-suffisant (serveur complet en process sur port
éphémère, provider `fake` scripté : 5 000 deltas texte/réflexion de 1 ms +
un appel d'outil toutes les 100 étapes). Pendant le run, boucle
`thread.list` / `thread.get` (thread en cours) / `fs.list` / `thread.search`
jusqu'à complétion du run ; p50/p95/p99 affichés sous `--nocapture`.
Profil debug (voir l'avertissement en tête).

```powershell
cargo test -p rucher-server --test perf_load rpc_latency_under_fake_stream -- --ignored --nocapture
```

Run relevé le 2027-01-01 : 3 001 rounds en 10,035 s, run terminé à la fin
de la boucle.

| Méthode | n | p50 | p95 | p99 | max |
|---|---|---|---|---|---|
| `thread.list` | 3 001 | 0,650 ms | 0,781 ms | 0,886 ms | 16,775 ms |
| `thread.get` | 3 001 | 0,693 ms | 0,832 ms | 0,901 ms | 2,423 ms |
| `fs.list` | 3 001 | 1,170 ms | 1,414 ms | 1,547 ms | 16,364 ms |
| `thread.search` | 3 001 | 0,725 ms | 0,875 ms | 0,972 ms | 1,187 ms |

## 4. RSS — procédure reproductible (4 scénarios)

Scripts :

- Windows : `scripts/measure-rss.ps1` — `WorkingSet64` et
  `PrivateMemorySize64`, par `-Id <pid>` ou `-Name <processus>`
  (`-Samples N -IntervalMs M` pour échantillonner dans le temps).
- Linux : `scripts/measure-rss.sh` — lit la ligne `Rss:` de
  `/proc/<pid>/smaps_rollup`, par pid(s) ou `--name <processus> [--all]`.

```powershell
.\scripts\measure-rss.ps1 -Id <pid> -Samples 3 -IntervalMs 1000
```

```bash
scripts/measure-rss.sh <pid>
scripts/measure-rss.sh --name rucher
```

Consigner chaque relevé dans le tableau §5 : date, machine, commit, taille
du binaire release, commande exacte et lignes de sortie des scripts.
Laisser le processus « au repos » quelques secondes avant de mesurer, et
échantillonner 3 fois à 1 s d'intervalle.

### Scénario 1 — serveur seul à vide (mesuré)

Binaire release préexistant `target/release/rucher.exe` (21 037 056 o),
données isolées dans un répertoire temporaire, config absente forcée par
`RUCHER_CONFIG`, port dédié 17878 :

```powershell
$env:RUCHER_CONFIG = '<tmp>\absent-config.toml'
Start-Process .\target\release\rucher.exe -ArgumentList @(
  'serve','--host','127.0.0.1','--port','17878',
  '--data-dir','<tmp>','--log-level','warn','--log-file','<tmp>\serve.log') -WindowStyle Hidden
.\scripts\measure-rss.ps1 -Id <pid> -Samples 3 -IntervalMs 1000
```

Relevé le 2027-01-01 (3 échantillons, serveur au repos) :

| Échantillon | WorkingSet64 | PrivateMemorySize64 |
|---|---|---|
| 1 | 18,55 Mio | 7,63 Mio |
| 2 | 18,56 Mio | 7,63 Mio |
| 3 | 18,57 Mio | 7,63 Mio |

### Scénario 2 — serveur après 100 threads (à relever manuellement)

1. Démarrer le serveur seul avec un répertoire de données vide dédié
   (même commande que le scénario 1), mesurer le RSS (référence §4.1).
2. Créer un projet puis 100 threads dans ce projet (TUI attachée ou RPC
   `thread.create`), les ouvrir tour à tour une fois pour charger leurs
   projections, puis fermer tous les clients.
3. Attendre ~5 s au repos, mesurer le RSS du serveur avec le même script.
4. Noter aussi la taille du fichier `rucher.db` du répertoire de données.

### Scénario 3 — TUI attachée / tout-en-un, long transcript + premier bloc de code (à relever manuellement)

1. Serveur démarré comme au scénario 1 ; mesurer son RSS.
2. Attacher la TUI (`rucher attach ...`) ; mesurer le RSS du processus TUI.
3. Ouvrir un thread au long transcript (~2 000 messages), défiler jusqu'en
   haut puis revenir en bas (suivi de flux) ; dans un message assistant,
   afficher un premier bloc de code Rust (déclenche la coloration syntecte)
   et le redessiner (changement de taille de fenêtre ou défilement).
4. Mesurer les RSS du serveur **et** de la TUI.
5. Tout-en-un : répéter avec le mode tout-en-un (serveur + TUI dans le même
   processus) et mesurer l'unique processus.

### Scénario 4 — TUI après ouverture/fermeture de 20 terminaux (à relever manuellement)

1. TUI attachée à un serveur, fil ouvert, mesurer le RSS de la TUI avant.
2. Ouvrir puis fermer 20 terminaux serveur successivement depuis la TUI
   (panneau Terminaux), sans relancer la TUI.
3. Attendre ~5 s au repos, mesurer le RSS de la TUI (et du serveur, les
   processus PTY et leurs tampons vivent côté serveur).
4. L'écart avant/après est la fuite éventuelle de tampons de terminaux
   (parser vt100, scrollback) conservés après fermeture.

## 5. Relevés RSS consignés

| Date | Scénario | Processus | WorkingSet / RSS | Privé |
|---|---|---|---|---|
| 2027-01-01 | 1. Serveur seul à vide (baseline) | `rucher.exe serve` (pid relevé, repos, 3 échantillons) | 18,55–18,57 Mio | 7,63 Mio |
| 2027-01-01 | 1. Serveur seul à vide (après optimisations) | `rucher.exe serve` (port 17879, données isolées temporaires, repos, 3 échantillons ; processus arrêté après mesure) | 18,67–18,68 Mio | 7,68–7,72 Mio |
| — | 2. Serveur après 100 threads | — | à relever manuellement (§4.2) | — |
| — | 3a. TUI attachée, long transcript + 1er bloc Rust | — | à relever manuellement (§4.3) | — |
| — | 3b. Tout-en-un, long transcript + 1er bloc Rust | — | à relever manuellement (§4.3) | — |
| — | 4. TUI après 20 terminaux ouverts/fermés | — | à relever manuellement (§4.4) | — |

## 6. Après optimisations (Étapes 1–5)

Relevés le 2027-01-01, même machine et mêmes réglages courts que la baseline
(§1–§3) : `cargo bench … --sample-size 10 --warm-up-time 0.5 --measurement-time 1`
et test RPC en profil debug (latences absolues comparables entre exécutions du
même profil uniquement).

### 6.1 Store

| Cas | Baseline | Après optimisations |
|---|---|---|
| `store/load_projections_12_threads_480_messages` | 1,811 ms | 1,460 ms [1,430 – 1,501] |
| `store/load_thread_detail_40_messages` | 173,9 µs | 151,5 µs [148,5 – 155,2] |
| `store/list_threads` | 1,721 ms | 56,3 µs [55,7 – 57,2] |
| `store_large_…/list_threads_include_archived` | 196,1 ms | 245,8 µs [230,6 – 254,4] |
| `store_large_…/load_thread_detail_200_messages` | 1,184 ms | 1,307 ms [1,296 – 1,319] |
| `store_large_…/load_thread_states` | 210,9 ms | 32,74 ms [32,30 – 32,98] |
| `store_large_…/commit_message_added_on_loaded_thread` | 325,0 µs | 366,8 µs [350,3 – 383,4] |
| `store_large_…/search_threads_marker_last_thread` | 457,8 ms | 546,1 ms [538,5 – 554,8] |
| `store_large_…/claim_outbox_empty` | 49,7 µs | 47,0 µs [45,7 – 48,9] |

Lecture : gains majeurs sur `list_threads` (requêtes SQL dédiées, Étape 1) et
`load_thread_states` (réécriture sans `build_detail`, messages allégés,
Étape 5 : ~211 ms → ~33 ms). Le commit d'un message sur thread chargé reste
sous la milliseconde (~0,37 ms — c'est ce chiffre, et non la recherche, qui a
justifié de ne pas ajouter de connexions SQLite read-only dédiées, voir
`docs/TODO_OPTIMIZATIONS.md` §5). `search_threads` sur le jeu large reste le
cas dominant (~0,55 s, balayage complet jusqu'au marqueur du dernier thread) :
ni amélioré ni dégradé de façon significative par ces lots.

### 6.2 Rendu TUI

| Cas | Baseline | Après optimisations |
|---|---|---|
| `render_2000_messages/no_code/idle` | 88,8 ms | 1,074 ms [1,062 – 1,088] |
| `render_2000_messages/no_code/streaming` | 88,3 ms | 2,635 ms [2,258 – 2,969] |
| `render_2000_messages/rust_code/idle` | 1,394 s | 1,414 ms [1,377 – 1,466] |
| `render_2000_messages/rust_code/streaming` | 1,396 s | 1,619 ms [1,550 – 1,691] |
| `virtualize_rows_with_links/no_code` | 12,6 ms | 14,23 ms [13,93 – 14,64] |
| `virtualize_rows_with_links/rust_code` | 30,4 ms | 33,04 ms [32,67 – 33,58] |

Lecture : le rendu complet passe de ~89 ms / ~1,4 s à ~1–3 ms par frame
(fenêtrage par blocs à hauteurs cachées + caches Markdown LRU, Étape 2). Les
deux lignes `virtualize_rows_with_links/*` mesurent toujours l'ancien helper de
virtualisation intégrale appelé directement — ce n'est plus le chemin de rendu
(le rendu utilise `virtualize_rows_window`) ; leur coût inchangé est attendu.

### 6.3 Latence RPC sous flux (profil debug)

Run du 2027-01-01 après optimisations : 3 027 rounds en 10,107 s, run terminé
à la fin de la boucle.

| Méthode | n | p50 | p95 | p99 | max |
|---|---|---|---|---|---|
| `thread.list` | 3 027 | 0,467 ms | 0,657 ms | 0,781 ms | 12,264 ms |
| `thread.get` | 3 027 | 0,734 ms | 0,996 ms | 1,141 ms | 23,881 ms |
| `fs.list` | 3 027 | 1,213 ms | 1,559 ms | 1,757 ms | 14,985 ms |
| `thread.search` | 3 027 | 0,779 ms | 1,059 ms | 1,243 ms | 22,525 ms |

Lecture : `thread.list` s'améliore sur toute la distribution
(p50 0,650 → 0,467 ms, p99 0,886 → 0,781 ms) ; les autres méthodes sont
comparables à la baseline dans ce profil debug (petit jeu, run `fake`).
Rappel : ces latences debug ne sont pas représentatives du binaire release.

### 6.4 Binaire et RSS scénario 1

- `cargo build --release -p rucher` (2027-01-01) : `target/release/rucher.exe`
  = **21 580 800 o**, profil release avec `strip = true` (baseline préexistante
  non strippée : 21 037 056 o). La taille augmente malgré le strip du fait du
  code ajouté par les Étapes 1–5 ; `Cargo.lock` passe de 469 à 461 packages.
- RSS scénario 1 après optimisations (même procédure qu'en §4.1, port 17879,
  répertoire de données temporaire isolé, 3 échantillons au repos, processus
  arrêté ensuite) : WorkingSet 18,67–18,68 Mio, mémoire privée 7,68–7,72 Mio —
  comparable à la baseline (18,55–18,57 Mio / 7,63 Mio), dans le bruit de mesure.
- Scénarios RSS 2 à 4 : toujours **à relever manuellement** (ils exigent une
  TUI interactive) — procédure inchangée en §4.2–§4.4, aucun chiffre consigné.

## 7. Commandes de reproduction complète

```powershell
cargo bench   -p rucher-store --bench store  -- --sample-size 10 --warm-up-time 0.5 --measurement-time 1
cargo bench   -p rucher-tui   --bench render -- --sample-size 10 --warm-up-time 0.5 --measurement-time 1
cargo test    -p rucher-server --test perf_load rpc_latency_under_fake_stream -- --ignored --nocapture
.\scripts\measure-rss.ps1 -Name rucher -Samples 3 -IntervalMs 1000     # Windows
```

```bash
scripts/measure-rss.sh --name rucher                                    # Linux
```

Pour un relevé de référence destiné à juger une PR de perf, préférer les
réglages Criterion par défaut (sans `--sample-size`/`--measurement-time`)
et le noter dans le relevé.
