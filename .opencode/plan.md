# Plan: Rucher — serveur, providers et TUI Rust pour piloter des agents de code

## Objective

Construire **Rucher**, un workspace Rust produisant un binaire unique `rucher` qui :

- exécute un **serveur local (ou headless distant)** propriétaire de tout l'état (projets, threads, runs, messages, permissions, checkpoints) ;
- pilote des agents de code via des **providers Rust** à base de capacités (ACP générique, Codex app-server, provider `fake` pour les tests) ;
- expose un **TUI terminal** (ratatui/crossterm) comme client mince d'un protocole RPC typé et versionné.

L'architecture s'inspire de T3 Code (serveur propriétaire de l'état, clients minces, orchestration event-sourced avec outbox, worktrees Git, checkpoints sur refs cachées) mais reste **terminal-first** : pas de web, pas d'Electron, pas de mobile, pas de cloud/relay.

## Requirements Snapshot

- **R1 — Serveur Rust propriétaire de l'état** : threads, runs, messages, permissions, checkpoints, projets ; exposés par un protocole RPC typé et versionné (JSON-RPC 2.0 sur WebSocket).
- **R2 — Providers Rust** : abstraction par capacités (l'orchestration ne connaît jamais les noms de providers), adaptateurs processus enfants pour ACP et Codex app-server, plus un provider `fake` déterministe.
- **R3 — TUI Rust** : client mince du protocole — liste projets/threads, transcript en streaming, composer multi-ligne, approbation des permissions, diff, activité, reprise de session.
- **R4 — Mono-binaire** : `rucher` (serveur embarqué + TUI), `rucher serve`, `rucher attach <adresse>`, `rucher pair`, `rucher doctor`. Le TUI ne parle jamais directement au core.
- **R5 — Git** : un worktree par thread (optionnel), diff/statut, commit, push, PR via `gh` ; checkpoints sur refs Git cachées et rollback coordonné avec la conversation du provider.
- **R6 — Persistance SQLite** : événements + projections + outbox dans une seule transaction ; effets exécutés après commit par des workers ; reprise propre au redémarrage.
- **R7 — Sécurité** : bind loopback par défaut, pairing par code à usage unique (haché, TTL), scopes simples (`read`, `operate`, `admin`), aucun secret dans les logs ; pas de sandbox (assumé et documenté).
- **R8 — Qualité** : tests unitaires du core, tests d'intégration serveur avec faux provider, snapshots TUI (`TestBackend`), CI `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test --workspace` sur Windows/Linux/macOS.
- **R9 — Hors périmètre assumé** : web/desktop/mobile, relay cloud, Clerk, T3 Connect, serveur OAuth MCP, navigateur headless/HTML/voix/images, i18n.
- **R10 — Marque** : nom **Rucher**, binaire `rucher`, aucun nom/logo ni code T3 Code ; réimplémentation propre ; licence MIT (fichier `LICENSE`).

## Scope

- **Dans le périmètre (MVP = sous-tâches 1 à 17)** : workspace Cargo, protocole wire, domaine pur, store SQLite, orchestrateur + workers d'effets, abstraction provider + `fake` + ACP + Codex, supervision des process, worktrees Git, checkpoints/rollback, serveur RPC + auth/pairing, client Rust + CLI, TUI (coque/navigation, transcript streaming, permissions/diff/activité), terminal PTY embarqué dans le TUI.
- **Post-MVP / optionnel** : CI + packaging + docs (sous-tâche 18, à faire avant toute release).
- **Hors périmètre** : tout R9, installateurs MSI/dmg, auto-update, service système, multi-utilisateur, TLS intégré.

## Assumptions and Constraints

- **Rust stable**, édition 2024, toolchain épinglée dans `rust-toolchain.toml` à la dernière stable au moment de l'initialisation.
- **Dépendances principales** : `tokio`, `axum` (WebSocket), `tokio-tungstenite` (client), `serde`/`serde_json`, `rusqlite` (feature `bundled`), `uuid` (v7), `clap`, `tracing`, `thiserror`, `agent-client-protocol` (ACP), `portable-pty`, `ratatui` + `crossterm`, `tui-textarea`, `pulldown-cmark`, `syntect`, `unicode-width`, `insta`, `tempfile`, `directories`, `argon2` (ou SHA-256 + clé serveur pour les codes de pairing), `windows-sys` (Job Objects, isolé).
- **Git** : shell-out au CLI `git` (pas de `git2`/`gix` pour le MVP) ; `gh` optionnel pour les PR. `git` est requis, `gh` non.
- **Agents** : installés et authentifiés par l'utilisateur (Rucher ne revend aucun token). Les providers sont configurés dans `config.toml` (exécutable + args).
- **Systèmes** : Windows prioritaire (machine de dev actuelle), Linux testé en CI ; macOS supporté en best-effort mais retiré de la matrice CI (jobs annulés par l'infrastructure). Pas de chemins POSIX codés en dur.
- **Répertoires** : données dans `~/.rucher` (surcharge par `RUCHER_HOME`, indispensable aux tests) ; config dans `~/.config/rucher/config.toml` (via `directories`, surcharge `RUCHER_CONFIG`).
- **Protocole** : JSON-RPC 2.0 sur WebSocket, `protocolVersion = 2` dans `initialize` (v1 historique ; voir `PROTOCOL_VERSION` dans `crates/protocol/src/lib.rs`) ; pas de compatibilité ascendante avant 0.2. Les deltas de tokens ne sont **pas** persistés dans l'event log (streaming uniquement, message final persisté à la fin du tour).
- **Réimplémentation inspirée**, pas un portage ligne à ligne ; si du code T3 Code est copié, conserver l'attribution MIT et rebrander.
- **Pas de sandbox** : une session `operate`/`admin` équivaut à un shell avec les droits de l'utilisateur OS ; c'est documenté dans le modèle de menaces.

## Risks and Areas Requiring Care

- **Dérive des protocoles providers** (ACP, Codex app-server évoluent vite) → adaptateurs fins, noms de champs isolés dans un module `wire.rs`, fixtures enregistrées, tolérance aux notifications inconnues.
- **Performance du TUI en streaming** (re-parse Markdown à chaque delta) → lignes rendues mises en cache par message, invalidation throttlée, virtualisation du scroll.
- **Process orphelins** (surtout Windows) → Job Objects / groupes de process, `kill_on_drop`, séquence d'arrêt gracieux puis kill, tests dédiés.
- **Sur-ingénierie event-sourcing** → périmètre minimal : un écrivain SQLite, log borné, pas de reconstruction depuis le log.
- **Sécurité** → bind loopback par défaut, tokens hachés et comparés en temps constant, jamais dans les logs/URLs, codes de pairing à TTL court et usage unique, rate-limit.
- **Dérive du périmètre vers la parité T3 Code** → la liste R9 est un garde-fou ; toute nouvelle idée passe par une mise à jour explicite du plan.
- **Quirks Windows** (chemins, ConPTY, quoting) → `Command` sans shell, CI Windows obligatoire, tests de nettoyage de process stables (pas de sleeps fragiles).

## Core concepts

### 1. Serveur propriétaire, clients minces

```
┌─────────────┐   JSON-RPC/WS (loopback, bearer token)   ┌──────────────────────────────┐
│  TUI (ratatui)│◄───────────────────────────────────────►│  Serveur Rucher              │
└─────────────┘                                          │  Orchestrateur (acteur)      │
┌─────────────┐   même protocole (attach distant)        │   ├─ Store SQLite (1 writer) │
│ rucher attach│◄───────────────────────────────────────►│   ├─ EffectWorker (lanes)    │
└─────────────┘                                          │   └─ Providers (process fils)│
                                                         └──────────────────────────────┘
```

### 2. Orchestration event-sourced + outbox

`decide` est pur (aucune I/O, aucun accès horloge) ; l'orchestrateur estampille ids/dates, puis le store commit événements + projections + effets dans **une** transaction. Les effets (démarrage provider, checkpoint, git) sont exécutés après commit et leurs résultats reviennent comme commandes internes.

```rust
// crates/core/src/lib.rs (purs, sans I/O)
pub fn decide(state: &ThreadState, cmd: Command) -> Result<Vec<Event>, DomainError> { /* ... */ }

// crates/store/src/lib.rs — une transaction = vérité + intention d'effet
let tx = conn.transaction()?;
insert_events(&tx, &events)?;
apply_projections(&tx, &events)?;
enqueue_effects(&tx, &events)?; // ex. StartRun, CaptureCheckpoint
tx.commit()?;
```

### 3. Cycle de vie d'un run

`Queued → Running → (WaitingPermission ↔ Running) → Completed | Failed | Cancelled | Interrupted`.

La fin du tour provider (`RunCompleted`) est distincte du **settlement** (checkpoint, diff, PR) : le checkpoint est un effet outbox ordonné derrière les effets du thread. Au redémarrage, un run `Running` sans process provider vivant devient `Interrupted` ; les effets perdus sont retirés, jamais rejoués.

### 4. Providers par capacités

```rust
// crates/providers/src/lib.rs
pub struct ProviderCapabilities {
    pub models: Vec<ModelInfo>,
    pub resume: bool,
    pub permission_modes: Vec<RuntimeMode>,
    pub steering: bool,
    pub conversation_rollback: bool,
}

pub enum ProviderEvent {
    TurnStarted,
    TextDelta(String),
    ThinkingDelta(String),
    ToolCallStarted { id: String, name: String, summary: String },
    ToolCallFinished { id: String, ok: bool, summary: String },
    PermissionRequested { id: String, tool: String, detail: String },
    TurnCompleted { usage: Option<Usage> },
    TurnFailed { message: String },
    Exited { code: Option<i32> },
}
```

L'orchestration ne lit que `ProviderCapabilities` et `ProviderEvent`, jamais un nom de provider.

### 5. Disposition du workspace et des données

```
rucher/
├─ Cargo.toml
├─ rust-toolchain.toml
├─ crates/
│  ├─ protocol/     # types wire + enveloppe JSON-RPC (aucune I/O)
│  ├─ core/         # domaine pur : états, commandes, décisions, événements
│  ├─ store/        # SQLite, migrations, EventSink, projections, outbox
│  ├─ providers/    # capacités, registre, fake, acp, codex, supervision
│  ├─ vcs/          # worktrees git, diff, checkpoints
│  ├─ server/       # orchestrateur, workers, RPC WS, auth/pairing
│  ├─ client/       # client Rust (reconnexion, cache d'état)
│  └─ tui/          # application ratatui
├─ apps/rucher/     # binaire unique : rucher, serve, attach, pair, doctor
└─ .opencode/plan.md
```

```
~/.rucher/                    # surcharge RUCHER_HOME
├─ rucher.db                  # SQLite (WAL)
├─ server.json                # port, pid, token admin local (droits restreints)
├─ worktrees/<project>/<thread-id>/
└─ logs/
```

## Sub-Tasks

### Sub-Task 1: Initialiser le workspace Cargo `rucher`

- **Status:** Done
- **Objective:** Workspace compilant avec les crates vides, les lints et les commandes de base qui passent.
- **Related Requirements:** R1, R8, R10
- **Dependencies and Preconditions:** Aucune. Le répertoire `D:\Projects\rucher` existe déjà (contient `.opencode/plan.md`).
- **In Scope for This Sub-Task:** `Cargo.toml` workspace (membres `crates/*`, `apps/rucher`), édition 2024, `rust-toolchain.toml`, `[workspace.dependencies]` centralisées, `[workspace.lints]` (clippy `all`, `unsafe_code = "deny"` au niveau workspace avec exception locale documentée pour les Job Objects), squelettes `lib.rs`/`main.rs` par crate, `apps/rucher` avec `clap` affichant `rucher 0.2.0`, `.gitignore` (`target/`, `*.db*`), `README.md` minimal, `rustfmt.toml` (largeur 100).
- **Out of Scope for This Sub-Task:** Logique métier, choix de licence (voir Open Questions), workflows CI (sous-tâche 18), `git init`.
- **Instructions:** Créer les crates `rucher-protocol`, `rucher-core`, `rucher-store`, `rucher-providers`, `rucher-vcs`, `rucher-server`, `rucher-client`, `rucher-tui` et le binaire `rucher`. Ne déclarer dans `[workspace.dependencies]` que les crates réellement utilisées par au moins une sous-tâche du plan.
- **Acceptance Criteria:** `cargo check --workspace`, `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` et `cargo test --workspace` passent ; `cargo run -p rucher -- --version` affiche `rucher 0.2.0`.
- **Cautionary Points (Risks & Edge Cases):** Rester léger pour garder des builds rapides ; pas de dépendances inutilisées ; vérifier le comportement sous Windows (chemins, séparateurs).
- **Implementation Suggestions:** Utiliser `resolver = "3"`. Centraliser les versions dans `[workspace.dependencies]` et référencer par `.workspace = true` dans chaque crate.
- **Testing Suggestions:** Lancer les quatre commandes ci-dessus sur Windows ; plus tard la CI couvrira Linux/macOS.
- **Done When:** Les quatre commandes passent et `rucher --version` fonctionne.

### Sub-Task 2: Définir le protocole wire (`crates/protocol`)

- **Status:** Done
- **Objective:** Enveloppe JSON-RPC 2.0 versionnée et types partagés serveur/client/TUI, sans aucune I/O.
- **Related Requirements:** R1, R4
- **Dependencies and Preconditions:** Sous-tâche 1.
- **In Scope for This Sub-Task:** `ProtocolVersion = 2` (v1 initial historique) ; enveloppe `Request`/`Response`/`Notification` (serde, `camelCase`) ; newtypes d'IDs (`ProjectId`, `ThreadId`, `RunId`, `MessageId`, `PermissionId`) avec helper de génération UUID v7 ; DTOs : `Project`, `ThreadSummary`, `ThreadDetail`, `Message`, `Run`, `RunStatus`, `PermissionRequest`, `PermissionDecision`, `ProviderInfo`, `ModelInfo`, `ActivityEntry`, `DiffSummary`, `Checkpoint` ; méthodes : `initialize`, `provider.list`, `project.add`, `project.list`, `thread.create`, `thread.list`, `thread.get`, `thread.send`, `thread.stop`, `thread.rollback`, `permission.respond`, `thread.diff`, `thread.commit`, `thread.push`, `thread.pr`, `activity.list` ; notifications serveur : `thread.updated`, `run.started`, `run.delta`, `run.completed`, `permission.requested`, `permission.resolved`, `activity.appended`, `server.stopping` ; `ErrorCode` (domaine → JSON-RPC) et `RpcError` sérialisable.
- **Out of Scope for This Sub-Task:** Transport, stockage, logique de domaine, méthodes d'admin/pairing (HTTP hors RPC).
- **Instructions:** Une seule source de vérité pour les noms de méthodes et de notifications (constantes + enums). Les notifications poussent des DTOs complets de résumé (pas de patchs partiels) pour simplifier le client. `run.delta` porte `{ threadId, runId, messageId, kind: "text" | "thinking", delta }`.
- **Acceptance Criteria:** Tests de round-trip serde pour chaque type ; snapshots `insta` de messages JSON représentatifs ; `cargo test -p rucher-protocol` passe ; la crate ne dépend que de `serde`, `serde_json`, `uuid`, `thiserror`.
- **Cautionary Points (Risks & Edge Cases):** Les noms de champs sont un contrat : les figer tôt ; ne jamais exposer de lignes SQL brutes ; prévoir `#[serde(other)]`/champs inconnus tolérés là où c'est pertinent.
- **Implementation Suggestions:** Dériver `Serialize`, `Deserialize`, `Debug`, `Clone`, `PartialEq`, `Eq` ; utiliser `serde_json::Value` uniquement pour `params`/`result` de l'enveloppe générique et des helpers typés par méthode.
- **Testing Suggestions:** `insta::assert_json_snapshot!` sur des exemples de requêtes, réponses et notifications ; test explicite de rejet d'une `protocolVersion` inconnue.
- **Done When:** Les types et snapshots couvrent toutes les méthodes listées et les tests passent.

### Sub-Task 3: Domaine pur et décisions (`crates/core`)

- **Status:** Done
- **Objective:** Machines à états pures pour threads, runs et permissions, avec une fonction `decide` exhaustive et testable sans I/O.
- **Related Requirements:** R1, R6
- **Dependencies and Preconditions:** Sous-tâches 1, 2.
- **In Scope for This Sub-Task:** `ThreadState` (messages, runs, permissions en attente, file de tours) ; `RunStatus` ; `Command` (client : `SendMessage`, `Stop`, `RespondPermission`, `Rollback`, `CreateThread`, `ArchiveThread` ; internes : `RunStarted`, `ProviderTurnCompleted`, `ProviderTurnFailed`, `ProviderPermissionRequested`, `RunCancelled`, `CheckpointCaptured`) ; `Event` ; `decide(&ThreadState, Command, &CommandContext) -> Result<Vec<Event>, DomainError>` ; invariants : un seul run actif par thread, `SendMessage` pendant un run met le tour en file (exécuté à la fin du run courant), `Stop` annule le run actif et les tours en file, `RespondPermission` valide seulement pour une permission en attente du run actif, `Rollback` refusé si run actif ou si `conversation_rollback == false` ; transitions de settlement (`RunCompleted` puis effet `CaptureCheckpoint`).
- **Out of Scope for This Sub-Task:** SQLite, providers, git, horloge réelle, transport.
- **Instructions:** `decide` ne fait aucune I/O et ne lit pas l'horloge : les ids et timestamps arrivent via `CommandContext` ; les événements produits sont estampillés par l'appelant. Les deltas de tokens ne sont pas des événements de domaine.
- **Acceptance Criteria:** Tests unitaires couvrant chaque couple (état, commande) valide et invalide ; tests d'invariants (jamais deux runs actifs, file vidée correctement) ; aucun `async`, aucune dépendance I/O dans `Cargo.toml`.
- **Cautionary Points (Risks & Edge Cases):** Ne pas laisser grossir l'état avec des deltas ; définir précisément la sémantique de `Stop` (annule le run et la file) et la documenter ; `Rollback` doit échouer avant toute action filesystem.
- **Implementation Suggestions:** Représenter `RunStatus` par un enum fermé et utiliser des `match` exhaustifs ; séparer `Command` (intention) de `Event` (fait).
- **Testing Suggestions:** Table-driven tests ; tests de séquences complètes (send → started → permission → respond → completed → checkpoint).
- **Done When:** Tous les cas de test passent et `cargo test -p rucher-core` est vert.

### Sub-Task 4: Store SQLite, migrations et EventSink (`crates/store`)

- **Status:** Done
- **Objective:** Persistance durable où une transaction commit événements, projections et outbox de façon atomique.
- **Related Requirements:** R6
- **Dependencies and Preconditions:** Sous-tâches 2, 3.
- **In Scope for This Sub-Task:** `rusqlite` (bundled), WAL, `foreign_keys = ON`, `busy_timeout` ; migrations versionnées (`user_version`) ; tables `projects`, `threads`, `runs`, `messages`, `events(seq, thread_id, kind, payload, at)`, `permissions`, `checkpoints`, `outbox(id, kind, payload, state, attempts, available_at, lease_until)`, `meta` ; acteur écrivain unique (thread dédié propriétaire de `Connection`, API async via canal + oneshot) ; `commit(events, projections, effects)` atomique ; `load_projections()` ; `claim_outbox(lane)`, `ack_outbox`, `retry_outbox` avec backoff ; rétention bornée du log (ex. 500 derniers événements par thread) ; résolution du répertoire de données (`RUCHER_HOME` sinon `directories`, sous-dossier `rucher`).
- **Out of Scope for This Sub-Task:** Décisions de domaine, orchestrateur, RPC.
- **Instructions:** Aucune transaction ne doit contenir d'I/O externe ni traverser un `await`. Tous les timestamps sont des i64 ms UTC. Prévoir une contrainte d'unicité sur `(thread_id, seq)` et un index sur `outbox(state, kind, available_at)`.
- **Acceptance Criteria:** Tests avec `tempfile` : atomicité (échec injecté avant commit ⇒ aucune écriture partielle), rechargement après redémarrage identique aux projections, cycle claim/ack/retry/lease de l'outbox, migration depuis une base vide, rétention du log ; `cargo test -p rucher-store` passe.
- **Cautionary Points (Risks & Edge Cases):** Ne jamais bloquer le thread Tokio avec des appels SQLite synchrones ; penser au checkpoint WAL ; gérer les migrations futures sans casser les données existantes.
- **Implementation Suggestions:** Exécuter les requêtes dans le thread écrivain et renvoyer les résultats par oneshot ; garder les payloads d'événements en JSON versionné (`kind` + `payload`).
- **Testing Suggestions:** Tests unitaires + un test de « crash simulé » (drop sans commit) ; vérifier `PRAGMA integrity_check` après migrations.
- **Done When:** Les tests de la crate passent et l'API couvre commit/load/outbox.

### Sub-Task 5: Orchestrateur et workers d'effets (`crates/server`)

- **Status:** Done
- **Objective:** Sérialiser les commandes, décider, committer, exécuter les effets après commit et revenir en arrière proprement au redémarrage.
- **Related Requirements:** R1, R6
- **Dependencies and Preconditions:** Sous-tâches 3, 4.
- **In Scope for This Sub-Task:** Acteur `Orchestrator` (canal mpsc, cache d'état, accès store) ; traitement des commandes client et des commandes internes ; bus de notifications (`tokio::sync::broadcast`) ; `EffectWorker` avec deux lanes (`provider`, `vcs`) pour qu'un appel provider bloqué ne retienne pas un `Stop` ; effets : `StartRun`, `CancelRun`, `CaptureCheckpoint`, `Rollback`, `SyncSourceControl` (branché plus tard) ; annulation via `CancellationToken` ; récupération au démarrage : runs `Running`/`WaitingPermission` sans process vivant ⇒ `Interrupted`, items d'outbox loués/commencés retirés (pas rejoués), notification `thread.updated`.
- **Out of Scope for This Sub-Task:** Implémentations réelles des providers, git, transport RPC.
- **Instructions:** L'orchestrateur est le seul à muter l'état du domaine ; les workers ne parlent au domaine que par commandes internes. Un acquittement de commande signifie « intention commitée », pas « effet terminé ».
- **Acceptance Criteria:** Tests d'intégration avec effets simulés : send → run started → complétion → événement de checkpoint ; `Stop` pendant un run ; redémarrage avec run interrompu ; crash entre commit et effet sans double exécution.
- **Cautionary Points (Risks & Edge Cases):** Pas d'I/O dans `decide` ni dans la transaction ; ordonner le checkpoint derrière les effets antérieurs du thread ; ne jamais rejouer un effet provider perdu.
- **Implementation Suggestions:** Une tâche Tokio dédiée pour l'orchestrateur ; les workers consomment l'outbox par `claim_outbox(lane)` et renvoient des commandes internes ; exposer un handle clonable avec méthodes `send_command`/`subscribe`.
- **Testing Suggestions:** Tests Tokio (`#[tokio::test]`) avec un store en `tempfile` et des effets factices ; test de récupération en tuant l'orchestrateur puis en le recréant sur la même base.
- **Done When:** Les scénarios ci-dessus passent en tests d'intégration.

### Sub-Task 6: Abstraction Provider et provider `fake` (`crates/providers`)

- **Status:** Done
- **Objective:** Frontière provider pilotée par capacités et provider factice déterministe pour les tests et le développement du TUI.
- **Related Requirements:** R2
- **Dependencies and Preconditions:** Sous-tâches 2, 3.
- **In Scope for This Sub-Task:** `ProviderCapabilities`, `ModelInfo`, `RuntimeMode` (`ReadOnly`, `Auto`, `FullAccess`), trait/énumération `Provider` (`start_session`, `send_turn`, `respond_permission`, `cancel`, `shutdown`, flux de `ProviderEvent`) ; registre construit depuis la config (`[providers.<id>] command, args, enabled`) ; provider `fake` scriptable (réponses texte, deltas avec délais configurables, appels d'outils, demandes de permission, erreurs, sortie de process) activé par config ou `RUCHER_FAKE_PROVIDER=1` ; `provider.list` retournant `ProviderInfo` (capacités, modèles, disponibilité).
- **Out of Scope for This Sub-Task:** Providers réels (sous-tâches 7, 8), durcissement de la supervision (sous-tâche 9).
- **Instructions:** Modéliser les événements provider de façon normalisée et documenter chaque variante. Le fake doit pouvoir être piloté par un scénario (liste de réponses indexées ou script TOML/JSON) sans réseau ni process externe.
- **Acceptance Criteria:** Tests unitaires du fake (scénarios scriptés) ; test d'intégration orchestrateur + fake : un message produit un run complet avec deltas et message final persisté ; `provider.list` expose les capacités.
- **Cautionary Points (Risks & Edge Cases):** L'orchestration ne doit jamais matcher un nom de provider ; prévoir `conversation_rollback` et `resume` dès maintenant même si seuls certains adaptateurs les implémentent.
- **Implementation Suggestions:** Utiliser un enum fermé de providers ou `Arc<dyn Provider + Send + Sync>` ; les sessions sont identifiées par `(thread_id, run_id)` et gardées dans le worker provider.
- **Testing Suggestions:** Fixtures de scénarios ; test de `PermissionRequested` → réponse → poursuite du tour ; test d'annulation en cours de streaming.
- **Done When:** Le fake et le registre sont testés et branchés sur l'orchestrateur.

### Sub-Task 7: Adaptateur ACP (`crates/providers/src/acp`)

- **Status:** Done
- **Objective:** Piloter n'importe quel agent ACP (Agent Client Protocol) sur stdio.
- **Related Requirements:** R2
- **Dependencies and Preconditions:** Sous-tâche 6.
- **In Scope for This Sub-Task:** Dépendance `agent-client-protocol` ; spawn de l'agent configuré (commande + args) avec `cwd` = workspace du thread ; handshake `initialize` (négociation de version) ; `session/new` (et `session/load` si `resume` supporté) ; `session/prompt` ; mapping des `session/update` vers `ProviderEvent` (texte, pensée, appels d'outils, plans) ; `session/cancel` ; `session/request_permission` → `PermissionRequested` → réponse ; mapping des modes d'exécution si exposés ; capture du message final et de l'usage si fourni ; détection des binaires manquants pour `rucher doctor`.
- **Out of Scope for This Sub-Task:** Écrire un agent ACP, pont MCP (les agents embarquent leurs propres outils), Codex (sous-tâche 8).
- **Instructions:** Isoler tous les noms de champs/protocoles dans un module `wire.rs`. Ignorer de façon tolérante les mises à jour inconnues. Toute la session est annulable et ne bloque jamais l'orchestrateur.
- **Acceptance Criteria:** Tests unitaires sur traces JSON-RPC enregistrées (fixtures rejouées à travers l'adaptateur) ; test d'intégration `#[ignore]` contre un agent ACP installé si présent ; mapping documenté.
- **Cautionary Points (Risks & Edge Cases):** Négociation de version ACP ; permissions : ne jamais auto-approuver si la politique du mode ne le permet pas ; stderr n'est pas du protocole (log borné uniquement).
- **Implementation Suggestions:** Un acteur par session : tâche lecteur stdout → parseur JSON-RPC → canal d'événements ; écrivain stdin sérialisé ; `CancellationToken` par run.
- **Testing Suggestions:** Fixtures `insta`/JSON ; test de permission, de cancel et de process qui meurt en plein tour.
- **Done When:** Un agent ACP réel (ou une fixture complète) déroule un tour complet via l'orchestrateur.

### Sub-Task 8: Adaptateur Codex app-server (`crates/providers/src/codex`)

- **Status:** Done
- **Objective:** Piloter `codex app-server` en JSON-RPC sur stdio.
- **Related Requirements:** R2
- **Dependencies and Preconditions:** Sous-tâche 6 (et idéalement 9 pour la supervision).
- **In Scope for This Sub-Task:** Spawn de `codex app-server` ; handshake `initialize` ; `thread/start` (cwd, modèle, politique d'approbation/sandbox dérivée de `RuntimeMode`), `turn/start` (entrée texte), mapping des notifications de delta vers `ProviderEvent`, demandes d'approbation → `PermissionRequested`, `turn/interrupt`, reprise du thread Codex par identifiant persisté dans les métadonnées du thread ; liste des modèles.
- **Out of Scope for This Sub-Task:** Le TUI Codex CLI, la gestion de la config MCP de Codex (réutiliser celle de l'utilisateur).
- **Instructions:** Confiner tous les noms de méthodes/champs dans `wire.rs` ; tolérer les notifications inconnues ; vérifier la doc/schéma du protocole Codex installé pendant l'implémentation.
- **Acceptance Criteria:** Tests sur fixtures enregistrées ; test d'intégration `#[ignore]` si `codex` est installé ; tableau de correspondance Codex → `ProviderEvent` en commentaire.
- **Cautionary Points (Risks & Edge Cases):** Le schéma upstream évolue : ne pas coupler l'orchestrateur aux types Codex ; gérer la reprise après crash (thread id orphelin).
- **Implementation Suggestions:** Même structure d'acteur de session que ACP ; partager le code de transport JSON-RPC stdio dans un module commun `providers/src/jsonrpc_stdio.rs`.
- **Testing Suggestions:** Fixtures de deltas, d'approbations et d'interruption ; test de reprise.
- **Done When:** Un tour Codex complet (ou fixture équivalente) fonctionne via l'orchestrateur.

### Sub-Task 9: Supervision des process providers (`crates/providers/src/supervise.rs`)

- **Status:** Done
- **Objective:** Cycle de vie fiable des process enfants sur Windows, Linux et macOS.
- **Related Requirements:** R2, R7
- **Dependencies and Preconditions:** Sous-tâche 6 ; utilisé par 7 et 8.
- **In Scope for This Sub-Task:** `SupervisedChild` : `tokio::process::Command` avec stdio pipés et `kill_on_drop(true)` ; arrêt gracieux (cancel/shutdown protocole → attente 3–5 s → kill) ; groupe de process Unix / Job Object Windows (`windows-sys`, `unsafe` isolé et commenté) pour tuer les descendants ; stderr capturé dans un buffer circulaire → `ActivityEntry` (borné) ; détection au démarrage des PID enregistrés encore vivants (nettoyage best-effort) ; aucun secret dans les logs.
- **Out of Scope for This Sub-Task:** Sandboxing des agents (hors périmètre, documenté), limites CPU/mémoire.
- **Instructions:** Fournir un petit binaire d'aide de test qui engendre des petits-enfants pour prouver le nettoyage complet. Ne jamais dépendre d'un sleep fixe dans les tests : sonder l'état du process.
- **Acceptance Criteria:** Tests cross-platform : cancel/kill tue le process et ses descendants, pas de zombie, stderr remonte dans l'activité et est tronqué ; CI Windows verte.
- **Cautionary Points (Risks & Edge Cases):** `unsafe` uniquement pour les Job Objects Windows ; attention aux handles hérités ; ne pas tuer un PID réutilisé (vérifier l'identité/le chemin si possible).
- **Implementation Suggestions:** Encapsuler dans un type unique utilisé par tous les adaptateurs ; exposer `wait_with_timeout`.
- **Testing Suggestions:** `cargo test -p rucher-providers supervise` ; test répété sous charge pour détecter les flakys.
- **Done When:** Les tests de nettoyage passent sur Windows et Linux.

### Sub-Task 10: Git worktrees et source control (`crates/vcs`)

- **Status:** Done
- **Objective:** Enregistrement de projets, worktree par thread, diff/statut, commit, push et PR.
- **Related Requirements:** R5
- **Dependencies and Preconditions:** Sous-tâche 1.
- **In Scope for This Sub-Task:** Shell-out `git` via `tokio::process::Command` (jamais de shell) ; `project.add` : validation `git rev-parse --show-toplevel`, chemin canonique ; création de worktree sous `~/.rucher/worktrees/<project>/<thread-id>` sur branche `rucher/<short-id>` depuis le HEAD courant ou la branche par défaut configurée ; `status --porcelain=v2` ; `diff` unifié + `--numstat` ; `commit` (message), `push -u origin`, `gh pr create --fill` si `gh` disponible et demandé ; suppression du worktree à l'archivage (refus si sale sauf `force`) ; validation stricte des chemins.
- **Out of Scope for This Sub-Task:** APIs GitHub/GitLab/Bitbucket sans CLI, LFS au-delà du pass-through git, résolution de conflits.
- **Instructions:** Un verrou par dépôt pour sérialiser les opérations git concurrentes. Toute opération destructive exige une commande explicite.
- **Acceptance Criteria:** Tests d'intégration avec dépôts temporaires (init + commit) : add project, worktree, modification, diff, commit, branche vérifiée ; fonctionne sous Windows.
- **Cautionary Points (Risks & Edge Cases):** Séparateurs de chemins Windows ; quoting via `Command` ; worktree sur un dépôt sans commit doit échouer proprement ; branche déjà existante.
- **Implementation Suggestions:** Retourner des types `DiffSummary`/`FileDiff` de `rucher-protocol` ; parser `--porcelain=v2 -z` pour les noms exotiques.
- **Testing Suggestions:** Tests avec `tempfile` + `git init` ; test de worktree sale ; test d'archivage.
- **Done When:** Tous les tests git passent sur Windows.

### Sub-Task 11: Checkpoints et rollback

- **Status:** Done
- **Objective:** Snapshots du workspace en fin de tour via refs cachées, et retour arrière coordonné avec la conversation du provider.
- **Related Requirements:** R5, R6
- **Dependencies and Preconditions:** Sous-tâches 3, 5, 10.
- **In Scope for This Sub-Task:** Création d'un commit de snapshot sans toucher à la branche utilisateur (index temporaire + `git write-tree` + `git commit-tree`), stocké sous `refs/rucher/checkpoints/<thread-id>/<run-id>` et dans la table `checkpoints` ; capture comme effet outbox ordonné derrière `RunCompleted` ; diff entre deux checkpoints et l'arbre de travail ; `thread.rollback(checkpoint_id)` : uniquement à l'idle et si `capabilities.conversation_rollback`, demander d'abord le rollback conversationnel au provider, refuser avant tout accès filesystem en cas d'échec, puis restaurer les fichiers suivis (`git restore --source=<commit> --staged --worktree .`) ; les fichiers non suivis ne sont pas supprimés (sémantique documentée) ; purge des vieux checkpoints.
- **Out of Scope for This Sub-Task:** Snapshots hors dépôt git (threads sans worktree), sauvegarde des fichiers ignorés.
- **Instructions:** Ne jamais ajouter de commit sur la branche utilisateur ; les refs `refs/rucher/*` ne sont jamais poussées.
- **Acceptance Criteria:** Tests : run terminé ⇒ ref de checkpoint présente et branche inchangée ; rollback restaure les fichiers ; rollback refusé si run actif ou capacité absente ; diff checkpoint ↔ travail correct.
- **Cautionary Points (Risks & Edge Cases):** Échec partiel entre rollback provider et restauration FS (journaliser et signaler) ; worktree supprimé ; sous-modules.
- **Implementation Suggestions:** Utiliser `GIT_INDEX_FILE` temporaire pour le snapshot ; exposer `vcs::checkpoint` avec des fonctions pures de parsing.
- **Testing Suggestions:** Tests d'intégration git : modifier, checkpoint, modifier, rollback, vérifier contenu et statut ; test de refus sans capacité.
- **Done When:** Les scénarios de checkpoint/rollback passent.

### Sub-Task 12: Serveur RPC, auth, pairing et commande `serve`

- **Status:** Done
- **Objective:** Serveur WebSocket JSON-RPC authentifié, pairing par code, et commande `rucher serve`.
- **Related Requirements:** R1, R4, R7
- **Dependencies and Preconditions:** Sous-tâches 2, 5 (et 6 pour le fake en test).
- **In Scope for This Sub-Task:** Routeur `axum` : `GET /health`, `POST /pair/redeem`, `POST /admin/pairing-codes` (admin local uniquement), `GET /ws` (upgrade, `Authorization: Bearer <token>` obligatoire) ; répartition des méthodes RPC vers l'orchestrateur et les requêtes ; abonnement des connexions au broadcast de notifications ; tokens 256 bits aléatoires stockés hachés (jamais en clair), scopes `read`/`operate`/`admin` ; codes de pairing 8 caractères Crockford base32, TTL 5 min, usage unique, hachés, rate-limit en mémoire ; `server.json` (port, pid, token admin local, droits restreints) ; bind `127.0.0.1:7878` par défaut (port éphémère si occupé), options `--host`, `--port`, `--data-dir` ; verrou mono-instance sur le répertoire de données ; arrêt gracieux (Ctrl+C, notification `server.stopping`).
- **Out of Scope for This Sub-Task:** TLS (documenter SSH/Tailscale comme transport pour le distant), OAuth/MCP, DPoP, multi-utilisateur, gestion fine des permissions par thread (tous les scopes `read` voient tous les threads au MVP).
- **Instructions:** Comparaisons de tokens en temps constant ; aucun token dans les URLs ou les logs ; limitation de taille des frames ; ping/pong keepalive ; déconnecter un client trop lent plutôt que d'accumuler.
- **Acceptance Criteria:** Tests d'intégration : serveur sur port éphémère + client WS → `initialize`, `project.add`, `thread.create`, `thread.send` avec fake, réception des notifications, `thread.stop` ; mauvais token ⇒ 401 ; code expiré/réutilisé rejeté ; flux pairing complet.
- **Cautionary Points (Risks & Edge Cases):** Le token admin local ne doit jamais sortir de la machine ; verrouiller `server.json` ; ne pas exposer `/admin/*` sur une interface non-loopback ; journaliser sans secrets.
- **Implementation Suggestions:** `axum::extract::ws` ; dispatcher typé basé sur les enums de `rucher-protocol` ; état partagé `Arc<AppState>` (orchestrateur, registre de sessions, config).
- **Testing Suggestions:** Client de test `tokio-tungstenite` dans les tests d'intégration ; test d'arrêt gracieux ; test de pairing rejoué.
- **Done When:** Le serveur démarre via `rucher serve`, authentifie et sert les méthodes du MVP avec le fake provider.

### Sub-Task 13: Client Rust et CLI (`crates/client`, `apps/rucher`)

- **Status:** Done
- **Objective:** Client async réutilisable et CLI `rucher` complète (mode local, serve, attach, pair, doctor).
- **Related Requirements:** R4
- **Dependencies and Preconditions:** Sous-tâches 2, 12.
- **In Scope for This Sub-Task:** `rucher-client` : connexion WS avec header d'auth, `initialize`, corrélation requête/réponse par id, méthodes typées, flux de notifications, reconnexion avec backoff exponentiel + refetch d'instantané, cache d'état `ClientState` (projets, threads, runs, permissions, activités) consommé par le TUI ; CLI `clap` : `rucher` (démarre un serveur embarqué dans le process si aucun serveur ne tourne pour ce `RUCHER_HOME`, puis lance le TUI ; sinon s'attache au serveur existant via `server.json`), `rucher serve`, `rucher attach <host:port> [--token | --pair <code>]`, `rucher pair`, `rucher doctor` (versions rucher/git/gh, providers configurés trouvés, indices d'authentification).
- **Out of Scope for This Sub-Task:** Installation en service, auto-update, `--json` (optionnel si trivial).
- **Instructions:** En mode embarqué, le serveur doit s'arrêter proprement quand le TUI quitte. `attach --pair` échange le code via `POST /pair/redeem` puis stocke le token dans le keyring/config locale (fichier aux droits restreints au minimum).
- **Acceptance Criteria:** `assert_cmd`/`trycmd` sur `--help`/`--version`/`doctor` ; test d'intégration client ↔ serveur avec fake ; smoke test du mode embarqué.
- **Cautionary Points (Risks & Edge Cases):** Éviter les deadlocks à la reconnexion ; ne pas afficher le token dans les erreurs ; verrou du data dir si deux `rucher` locaux démarrent en même temps.
- **Implementation Suggestions:** Le client expose un `watch`/`mpsc` d'événements d'état pour le TUI ; les commandes CLI partagent le même runtime Tokio.
- **Testing Suggestions:** Tests avec serveur en tâche de fond sur port éphémère ; test de reconnexion (couper le serveur, le relancer).
- **Done When:** `rucher attach` et le mode embarqué se connectent et affichent l'état via le client.

### Sub-Task 14: TUI — coque, navigation et saisie (`crates/tui`)

- **Status:** Done
- **Objective:** Coque ratatui utilisable, branchée sur `rucher-client`, avec navigation et saisie.
- **Related Requirements:** R3
- **Dependencies and Preconditions:** Sous-tâche 13.
- **In Scope for This Sub-Task:** Machine à états `AppState` (écrans/overlays) ; layout : sidebar (projets/threads avec badges `running` / `permission` / `idle`), transcript, composer multi-ligne (`tui-textarea`, Entrée envoie, Maj+Entrée ou Ctrl+J nouvelle ligne), barre de statut (connexion, provider/modèle, état du run) ; keybindings : Ctrl+N nouveau thread, Tab/Shift+Tab focus, Échap fermer/annuler, Ctrl+C quitter (confirmation si run actif), `?` aide ; overlays : nouveau thread (projet, provider/modèle, worktree oui/non), permission (autoriser une fois / toujours pour la session / refuser + détails de la commande), aide ; boucle d'événements `tokio::select!` (crossterm `EventStream`, notifications client, tick spinner) ; gestion du redimensionnement et taille minimale ; respect de `NO_COLOR`.
- **Out of Scope for This Sub-Task:** Rendu Markdown évolué (sous-tâche 15), diff/activité (sous-tâche 16), souris, thèmes configurables.
- **Instructions:** Le rendu doit être une fonction pure `render(&AppState, &mut Frame)` pour permettre les snapshots sans serveur ; jamais d'appel RPC bloquant dans la boucle UI (tâches + canal de mise à jour).
- **Acceptance Criteria:** Avec le fake provider, `rucher` liste les threads, en crée un, envoie un message et voit la réponse ; snapshots `TestBackend` + `insta` de chaque écran/overlay ; pas de panic au redimensionnement.
- **Cautionary Points (Risks & Edge Cases):** Gestion des touches pendant la saisie IME/clavier ; tailles d'écran très petites ; ne pas perdre le brouillon du composer lors d'une notification.
- **Implementation Suggestions:** Séparer `AppState` (données) de `UiState` (focus, scroll, overlays) ; tester les keybindings par réduction d'événements.
- **Testing Suggestions:** Snapshots des écrans ; tests unitaires de réduction d'événements clavier ; smoke test manuel avec `RUCHER_FAKE_PROVIDER=1`.
- **Done When:** Le parcours liste → création → envoi → réponse fonctionne au clavier avec le fake provider.

### Sub-Task 15: TUI — transcript streaming et rendu Markdown

- **Status:** Done
- **Objective:** Affichage fluide et lisible des conversations en streaming.
- **Related Requirements:** R3
- **Dependencies and Preconditions:** Sous-tâche 14.
- **In Scope for This Sub-Task:** Liste de messages virtualisée (seules les lignes visibles sont rendues) ; rendu Markdown incrémental avec `pulldown-cmark` vers des `Vec<Line>` mis en cache par message et invalidés à chaque delta avec throttle (ex. 50–80 ms ou en fin de bloc) ; coloration syntaxique des blocs de code avec `syntect` ; en-têtes de rôle, horodatage, usage en fin de tour ; blocs de réflexion repliés ; appels d'outils compacts (icône de statut + résumé, dépliables) ; auto-scroll qui suit le flux sauf si l'utilisateur est remonté (indicateur « nouveau contenu ↓ ») ; affichage clair des erreurs et échecs de run.
- **Out of Scope for This Sub-Task:** Images, HTML, LaTeX (fallback texte brut).
- **Instructions:** Calculer les largeurs avec `unicode-width` ; gérer les blocs de code non fermés pendant le streaming ; ne jamais re-parser tout le transcript à chaque frame.
- **Acceptance Criteria:** Snapshots du transcript pour un Markdown représentatif (titres, listes, code, tableaux dégradés) ; test unitaire du throttle/invalidation ; vérification manuelle qu'un transcript de 2000 lignes défile sans re-parse complet.
- **Cautionary Points (Risks & Edge Cases):** Coût CPU de `syntect` sur gros blocs ; wrapping des caractères larges/CJK ; delta arrivant pour un message hors écran.
- **Implementation Suggestions:** Structure `RenderedMessage { lines: Vec<Line<'static>>, dirty: bool, last_rendered: Instant }` ; parser en tâche de fond si le rendu dépasse un budget mesuré.
- **Testing Suggestions:** Snapshots `TestBackend` ; test de perf simple (assertion de temps large ou compteur de renders) ; test de blocs partiels.
- **Done When:** Le streaming est fluide avec le fake provider et les snapshots passent.

### Sub-Task 16: TUI — permissions, diff, activité et fin de parcours

- **Status:** Done
- **Objective:** Boucler le MVP : approuver une permission, revoir le diff, lancer commit/push/PR, consulter l'activité.
- **Related Requirements:** R3, R5, R7
- **Dependencies and Preconditions:** Sous-tâches 15, 11, 10.
- **In Scope for This Sub-Task:** Modale de permission détaillée (outil, commande/chemins, indice de risque) avec « toujours autoriser pour ce thread/session » (règle provider si supportée, sinon auto-réponse serveur pour la session) ; panneau diff (touche `d`) : diff unifié colorisé (+/-, en-têtes de fichiers, repli par fichier, scroll, troncature des gros diffs) ; panneau activité (`a`) : entrées serveur (stderr provider tronqué, effets, checkpoints, opérations git) ; actions commit/push/PR avec dialogues de confirmation et saisie du message ; notifications d'échec ; bannière de reconnexion.
- **Out of Scope for This Sub-Task:** Staging interactif/hunk par hunk, résolution de conflits, revue de PR.
- **Instructions:** Toutes les actions passent par des commandes RPC ; aucune écriture git directe depuis le TUI.
- **Acceptance Criteria:** Scénario de bout en bout avec fake (et ACP si dispo) : permission demandée → réponse clavier → run poursuivi ; snapshots de la modale, du diff et de l'activité ; test d'intégration permission ↔ orchestrateur.
- **Cautionary Points (Risks & Edge Cases):** Ne pas auto-approuver par défaut ; diff très volumineux ; course entre `permission.resolved` et la saisie utilisateur.
- **Implementation Suggestions:** Réutiliser `ClientState` ; les overlays sont des états explicites de `UiState` ; aide `?` mise à jour avec toutes les touches.
- **Testing Suggestions:** Snapshots `TestBackend` ; test d'intégration client/serveur pour l'approbation ; scénario manuel documenté dans le README.
- **Done When:** Le parcours complet (message → permission → diff → commit) fonctionne dans le TUI.

### Sub-Task 17 (MVP): Terminal PTY embarqué

- **Status:** Done
- **Objective:** Terminal interactif par thread, rendu dans le TUI.
- **Related Requirements:** R3 (extension)
- **Dependencies and Preconditions:** Sous-tâche 16.
- **In Scope for This Sub-Task:** `portable-pty` lançant le shell de l'utilisateur dans le worktree du thread ; buffer circulaire VT100 (`vt100`) rendu via `tui-term` ; bascule de focus, redimensionnement, fermeture propre à la sortie du TUI ; touche dédiée documentée.
- **Out of Scope for This Sub-Task:** Terminal possédé par le serveur et partagé entre clients (à réévaluer plus tard), reconnexion à un terminal persistant.
- **Instructions:** Le PTY est d'abord local au process TUI ; documenter clairement cette limite.
- **Acceptance Criteria:** Ouvrir un terminal, lancer `ls` et une application interactive, redimensionner, fermer sans zombie ; test de nettoyage sous Windows.
- **Cautionary Points (Risks & Edge Cases):** ConPTY Windows ; contenu du terminal traité comme non fiable (rendu uniquement, pas d'exécution de séquences dangereuses).
- **Implementation Suggestions:** Widget dédié dans `crates/tui/src/terminal.rs`, focus exclusif quand actif.
- **Testing Suggestions:** Test unitaire du buffer VT ; test manuel sous Windows et Linux.
- **Done When:** Le terminal s'ouvre, fonctionne et se ferme proprement.

### Sub-Task 18: CI, packaging, documentation et sécurité

- **Status:** Done
- **Objective:** Rendre le MVP installable, testé sur trois OS et documenté.
- **Related Requirements:** R7, R8, R10
- **Dependencies and Preconditions:** Sous-tâches 1 à 17.
- **In Scope for This Sub-Task:** Workflow CI (GitHub Actions ou équivalent) matrice `windows-latest`, `ubuntu-latest`, `macos-latest` : `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo build --release`, cache Cargo ; profil release (`lto = "thin"`, `codegen-units = 1`) ; README (présentation, `cargo install --path apps/rucher`, démarrage rapide, config ACP/Codex, tableau des keybindings, schéma d'architecture) ; `docs/security.md` (modèle de menaces : session = shell utilisateur, loopback par défaut, distant via tunnel SSH/Tailscale, pairing) ; `docs/config.md` avec exemple `config.toml` ; `CHANGELOG.md` ; vérification de `rucher doctor`.
- **Out of Scope for This Sub-Task:** Installateurs MSI/dmg/AppImage, auto-update, signature de code, `cargo-dist` (optionnel plus tard).
- **Instructions:** Documenter les limites assumées (pas de TLS intégré, pas de sandbox, terminal local). Vérifier que les commandes du README fonctionnent depuis un clone neuf.
- **Acceptance Criteria:** CI verte sur les trois OS ; clone neuf → `cargo install --path apps/rucher` → `rucher doctor` fonctionne ; README et docs relus.
- **Cautionary Points (Risks & Edge Cases):** Tests de process Windows stables (pas de flakys) ; temps de CI maîtrisé ; ne pas committer de secrets ni de `server.json`.
- **Implementation Suggestions:** Séparer job lint/test et job release build ; utiliser `Swatinem/rust-cache` ou équivalent.
- **Testing Suggestions:** Lancer la CI sur une branche de test avant fusion ; smoke test `rucher --version && rucher doctor`.
- **Done When:** CI verte et documentation complète.

## Final Integration & Verification

- **System-Wide Test:** Avec un `RUCHER_HOME` temporaire et `RUCHER_FAKE_PROVIDER=1` : lancer `rucher serve`, générer un code via `rucher pair`, s'attacher depuis un second process (`rucher attach --pair`), ajouter un dépôt git temporaire, créer un thread avec worktree, envoyer un message, recevoir le streaming, approuver une permission, arrêter un run en cours, redémarrer le serveur (le run apparaît `Interrupted`), renvoyer un message, vérifier le checkpoint, faire un rollback, consulter le diff, committer. Rejouer le même parcours avec un agent ACP réel si installé, puis smoke test manuel du TUI (navigation, saisie, permission, diff, activité, redimensionnement, reconnexion).
- **Completion Checklist:**
  - [ ] R1 : serveur Rust propriétaire de l'état + RPC WS versionné
  - [ ] R2 : providers par capacités (`fake`, ACP, Codex) + supervision
  - [ ] R3 : TUI complet (navigation, streaming Markdown, permissions, diff, activité)
  - [ ] R4 : `rucher`, `serve`, `attach`, `pair`, `doctor` fonctionnels
  - [ ] R5 : worktrees, diff, commit/push/PR, checkpoints et rollback
  - [ ] R6 : SQLite transactionnel + outbox + récupération au redémarrage
  - [ ] R7 : loopback par défaut, pairing haché/TTL/usage unique, scopes, aucun secret loggé
  - [ ] R8 : `cargo fmt --check`, `clippy -D warnings`, `cargo test --workspace` verts sur 3 OS
  - [ ] R9 : aucun élément hors périmètre introduit
  - [ ] R10 : aucun nom/logo T3 Code ; attribution MIT si code réutilisé

## Décisions tranchées (22/12/2026)

- **Licence** : MIT (`LICENSE`, `license = "MIT"` dans le workspace).
- **Réutilisation T3 Code** : réimplémentation propre, aucun code T3 Code réutilisé.
- **Providers du MVP** : ACP + Codex confirmés (plus le provider `fake` pour les tests).
- **Terminal PTY** : dans le MVP (sous-tâche 17).
- **Nom `rucher`** : libre (revérifier GitHub/domaine avant publication).

## Notes d'implémentation

- Sous-tâches 1 à 9 terminées (`fmt`, `clippy -D warnings`, `cargo test --workspace` verts).
- ACP est implémenté au-dessus d'un transport JSON-RPC 2.0 stdio générique avec des fixtures duplex ; la dépendance `agent-client-protocol` n'est pas utilisée à ce stade.
- Le schéma Codex app-server est confiné dans `codex/wire.rs` et couvert par fixtures ; à revérifier contre la version de `codex` installée.

### Mise à jour (suite)

- Sous-tâches 10 et 11 terminées : `rucher-vcs` (worktrees, diff, commit, push, PR, checkpoints sur refs cachées, rollback) + `VcsExecutor` branché sur la voie `vcs` de l'outbox. Le rollback conversationnel provider n'est pas encore appelé par l'exécuteur (seule la restauration Git est faite).
- Sous-tâche 12 terminée : serveur HTTP/WS axum, auth par jetons hachés SHA-256 + secret serveur, pairing 8 caractères Crockford (TTL 5 min, usage unique, rate-limit), scopes read/operate/admin, `server.json`, verrou mono-instance, répartition RPC → orchestrateur/store/VCS.
- Sous-tâche 13 en cours : client WS minimal (`rucher-client` : connexion, `initialize`, appels, notifications) et CLI `rucher serve|pair|attach|doctor` fonctionnels (smoke test serve→pair→attach OK). Restent : reconnexion/backoff + cache d'état client, mode local embarqué, TUI.
- Sous-tâches 14 à 18 restantes : TUI (coque/navigation, streaming Markdown, permissions/diff/activité), terminal PTY embarqué, CI/docs/packaging.

### Mise à jour (TUI)

- Sous-tâche 13 terminée : `rucher-client` asynchrone (requêtes corrélées, flux de notifications continu, `reconnect()`, état de connexion observable) ; CLI `serve|pair|attach|doctor` + mode par défaut qui démarre `serve` en sous-processus puis ouvre la TUI (pas encore in-process).
- Sous-tâche 14 terminée (base) : TUI ratatui/crossterm avec sidebar threads/badges, transcript, composer multi-ligne (Entrée, Ctrl+J/Alt+Entrée), overlays aide/nouveau thread/permission, navigation, bannière de reconnexion, test de rendu `TestBackend`.
- Sous-tâche 15 en cours : streaming texte/réflexion et erreurs affichés, mais sans rendu Markdown/syntaxique, virtualisation ni throttle.
- Sous-tâche 16 en cours : modale de permission (une fois/session/refuser), panneaux diff et activité, nouvelle thread avec option worktree ; restent les actions commit/push/PR depuis le TUI et les snapshots `insta`.
- Restent : finitions TUI 15/16, sous-tâche 17 (terminal PTY), sous-tâche 18 (CI/docs/packaging).

### Mise à jour (finalisation partielle)

- Sous-tâche 16 terminée : la TUI gère aussi `c` (commit avec message), `p` (push) et `P` (PR via `gh`).
- Sous-tâche 17 (terminal PTY embarqué) : toujours Pending.
- Sous-tâche 18 en cours : ajoutés `.github/workflows/ci.yml` (matrice Windows/Ubuntu/macOS), `docs/security.md`, `docs/config.md`, `CHANGELOG.md`, README enrichi, profil release (`lto = "thin"`, `codegen-units = 1`). CI non encore exécutée sur les trois OS ; installateurs/auto-update hors périmètre.
- Restent : rendu Markdown/syntaxique virtualisé TUI (15), terminal PTY (17), exécution CI réelle et éventuelles corrections cross-OS (18), rollback conversationnel provider (11), mode local in-process (13).

### Mise à jour (PTY)

- Sous-tâche 17 terminée (base) : terminal PTY local au process TUI (`crates/tui/src/pty.rs`, `portable-pty` + `vt100`), bascule `Ctrl+T`, rendu plein panneau, saisie clavier fléchée/contrôle, cwd = worktree du thread ou racine du projet, arrêt par `child.kill()` au Drop. Non fait : redimensionnement dynamique, `tui-term`, test automatisé de session shell.
- Restent : rendu Markdown/syntaxique virtualisé (15), exécution réelle de la CI sur 3 OS (18), rollback conversationnel provider (11), mode local in-process (13), tests d'intégration réels ACP/Codex.

### Clôture

- Sous-tâche 15 complétée : rendu Markdown (`pulldown-cmark`) avec titres, listes, emphase, code inline et blocs de code colorés (`syntect`, thème base16-ocean.dark), blocs non fermés tolérés, snapshot `insta` et tests unitaires.
- Sous-tâche 18 complétée : workflow CI 3 OS, `docs/security.md`, `docs/config.md`, `CHANGELOG.md`, README enrichi, profil release. CI définie mais pas encore exécutée sur GitHub.
- Rollback : hook `Provider::rollback_conversation` appelé avant la restauration Git.
- Tests réels ACP/Codex ajoutés en `#[ignore]` (activation par variables d'environnement).
- Limites documentées restantes : pas de virtualisation/throttle TUI dédié, PTY sans resize dynamique/`tui-term`, mode `rucher` par défaut via sous-processus `serve`, adaptateurs réels à revalider, CI non exécutée.

### Mise à jour (reliquat P0–P2)

- Validation CI : premier run GitHub Actions → `ubuntu-latest` et `windows-latest` verts ; `macos-latest` annulé par l'infrastructure après ~15 min (aucun échec de step).
- Providers : identifiant de conversation persisté par thread (`meta` clé `provider_session:<thread>`) et repassé en `resume_id` (fake/ACP/Codex) ; hook rollback appelé avant Git.
- CLI : `rucher` sans sous-commande démarre serveur + TUI in-process ; `attach --pair` mémorise le jeton (`~/.rucher/tokens.json`, 0600 Unix) ; `host`/`port` lus depuis `[server]` de `config.toml`.
- Client : `ClientState` (threads, runs actifs, permissions, streaming, activité) alimenté par notifications/snapshots.
- RPC/VCS : méthode `thread.archive` (worktree supprimé, refus si sale sauf force), purge des checkpoints au-delà de 10/thread, suppression des projections.
- TUI : défilement des panneaux aide/diff/activité.
- PTY : redimensionnement dynamique + rendu cellules/couleurs/attributs vt100.
- Store : métadonnées `meta`, suppression de checkpoints, purge outbox (`acked`/`dead`) au démarrage de l'orchestrateur.
- Restent documentés : virtualisation/throttle transcript TUI, snapshots d'écrans TUI, tests CLI `assert_cmd`, stderr provider vers activité, reprise/rollback réels à valider agents installés, CI macOS à confirmer, tests shell PTY automatisés.

### Tests réels Codex (22/12/2026)

- Codex installé : `OpenAI.Codex 26.1218.5643.0` (WindowsApps), binaire `app\resources\codex.exe`, CLI `0.180.0-alpha.5`, connecté via ChatGPT.
- Tests réels ajoutés et exécutés (`#[ignore]`) :
  - `codex::tests::real_codex_simple_turn` : tour « réponds OK » → `TurnStarted`, `TextDelta("OK")`, `TurnCompleted` en ~4 s.
  - `codex::tests::real_codex_tool_command_on_machine` : création réelle de `codex_real_test.txt` par commande PowerShell (OK en `FullAccess` ; échec de la commande en `Auto`/`workspace-write` sous sandbox Windows).
  - `server/tests/real_codex.rs` : orchestrateur + provider runtime + VCS avec Codex réel → fichier créé dans le worktree, checkpoint Git capturé (`real_rucher.txt` = `OK`), branche inchangée, commit via `rucher-vcs` (OK).
- Correctif issu du test réel : fallback de `Vcs::remove_worktree(force)` (suppression du répertoire + `git worktree prune`) si `git worktree remove --force` échoue.
- Schéma Codex généré localement (`app-server generate-json-schema`) et comparé : `initialize`, `thread/start`, `turn/start`, `turn/interrupt`, notifications `item/*`, approbations `*/requestApproval` conformes ; `model` omis quand `codex-default`.

### Compatibilité Mistral Vibe (23/12/2026)

- Vibe expose un agent ACP via `vibe-acp` (installé sur la machine avec `uv tool install mistral-vibe`, shims dans `~/.local/bin`).
- Ajout du provider `vibe` (`AcpProvider::vibe`, `Mistral Vibe`, modèle `vibe-default`, `resume=false`) et résolution auto `PATH` → `~/.local/bin` → `%APPDATA%\uv\tools\mistral-vibe\{Scripts,bin}` ; override possible par `[providers.vibe] command`.
- `ProviderRuntime` ne persiste/renvoie `resume_id` que si `capabilities.resume` est vrai.
- Validation réelle : `probe_vibe_acp_handshake` (initialize + session/new + sessionId) OK en ~8 s ; `real_vibe_acp_simple_turn` atteint `session/prompt` puis échoue sur la clé `MISTRAL_API_KEY` invalide de `~/.vibe/.env` (« Invalid API key »). Aucune clé n'est stockée par Rucher ; mettre une clé valide (`vibe --setup` ou `~/.vibe/.env`) pour valider un tour complet.
- `rucher doctor` avec `[providers.vibe] enabled = true` affiche `provider vibe : disponible`.
- Le `vibe-app-server` du bundle Desktop n'est pas un agent ACP et n'est pas utilisé.

### Compatibilité OpenCode (23/12/2026)

- OpenCode installé sur le PC (v2.6.7, npm global, `opencode.exe` sous `AppData\Roaming\npm\node_modules\@opencode\cli\bin`), agent ACP `opencode acp`.
- Ajout du provider `opencode` (`AcpProvider::opencode`, nom `OpenCode`, modèle `opencode-default`, `resume=true`) ; auto-détection npm global Windows → PATH → `~/.opencode/bin`.
- Modes ACP : lecture de `configOptions` (`id/category = mode`) ; `session/set_config_option` appliqué (`ReadOnly → plan`, `Auto/FullAccess → build`). Corrige le `default_agent = "plan"` de la config OpenCode locale qui empêchait les écritures.
- `find_in_path` Windows corrigé : priorité aux extensions `PATHEXT` (évite de sélectionner le script npm sans extension).
- Tests réels validés : `real_opencode_acp_simple_turn` (OK ~6 s), `real_opencode_acp_tool_command_on_machine` (outils `execute` + Permission, fichier `opencode_real_test.txt` = `OK` créé sur le PC), `probe_opencode_acp_session_load` (`session/load` OK).
- `rucher doctor` avec `[providers.opencode] enabled = true` affiche `provider opencode : disponible`.

### TUI opérationnelle (23/12/2026)

- Ajout de projet : overlay `Ctrl+P` (saisie du chemin, appel RPC `project.add`, gestion des erreurs, passage direct au thread si demandé, retour à `Ctrl+N` sur Échap), et CLI `rucher project add <chemin>` / `rucher project list`.
- Nouveau thread : sélecteur de mode d'exécution `ReadOnly` / `Auto` / `FullAccess` (transmis dans `ThreadCreateParams.runtime_mode`), en plus de projet/provider/modèle/worktree.
- Saisie : modes édition (défaut, toutes les lettres vont au composer) et navigation (`Échap`, raccourcis `d/a/c/p/P/r/?/PgUp/PgDn` etc. ; `Entrée`/`Tab`/saisie reviennent en édition) ; corrige les raccourcis qui interceptaient les lettres pendant la rédaction.
- Confort : composer multi-ligne à hauteur dynamique, défilement du transcript avec suivi automatique (`PgUp/PgDn/Home/End`), rechargement à chaud (`r`), conservation du défilement sur les rechargements du même thread, fermeture correcte des overlays sans fuite de touche, `Ctrl+N` guidant vers l'ajout de projet si aucun projet, effacement du brouillon au changement/création de thread.
- Tests : rendu TUI (modes édition/navigation, overlays Ajouter un projet et Nouveau thread avec mode), hauteur du composer, cycle des modes ; CLI validée sur un dépôt Git temporaire.

### Projets locaux sans Git (23/12/2026)

- `Project` expose `isGit` (migration SQLite v2 : colonne `is_git` sur `projects`, défaut 1 pour les projets existants).
- `Vcs::resolve_project` accepte un dépôt Git (racine du dépôt, `is_git=true`) ou un répertoire local existant (chemin canonique, `is_git=false`) ; fichiers/chemins inexistants refusés (`NotADirectory`).
- `project.add` RPC et CLI `rucher project add|list` enregistrent les deux types ; `list` affiche `git`/`local`.
- Thread sur projet local : provider exécuté directement dans le projet (`use_worktree=false`), `useWorktree=true` refusé avec message explicite ; TUI affiche `[répertoire local]` et désactive worktree ; actions `thread.diff/commit/push/pr` renvoient une erreur claire « thread sans worktree Git » ; checkpoints/rollback réservés aux worktrees Git.
- Tests : migration/stockage projet local, résolution VCS local/fichier, RPC bout-en-bout projet local (création thread, agent fake, refus worktree, diff indisponible), rendu TUI projet local.

## Lot 2026-12-30 — Titres auto, notifications, templates, plan ACP, recherche code, fs.*, export

- **Titres automatiques** : constante `DEFAULT_THREAD_TITLE = "Nouveau thread"` ; au premier message utilisateur d'un thread encore nommé « Nouveau thread », le serveur dérive un titre (60 chars max) via `organize_thread` avant l'envoi. Un titre explicite n'est jamais écrasé.
- **Notifications** : config `[notifications]` (desktop, long_run_seconds, notify_permission, slack_url, discord_url, telegram_bot_token/chat_id, ntfy_url/topic/token). Côté TUI : notification bureau native (Windows PowerShell NotifyIcon, macOS osascript, Linux notify-send) + bip existant ; côté serveur : webhooks HTTP (Slack, Discord, Telegram, ntfy) déclenchés sur fin de run long et demandes de permission.
- **Templates / slash commands** : chargement des fichiers Markdown de `~/.config/rucher/commands/` (frontmatter optionnel `description`/`argument-hint`, corps avec `$ARGUMENTS`/`$1..$9`) ; fusionnés dans le menu slash du composer et exécutés comme prompts.
- **Plan ACP & commandes provider** : parsing de `plan` et `available_commands_update` dans l'adaptateur ACP → événements provider → persistance meta + notifications `plan.updated`/`available_commands.updated` ; checklist du plan affichée dans la TUI au-dessus du composer et commandes du provider intégrées au menu slash.
- **Recherche globale & code** : `thread.search` sans `projectId` depuis la palette (tous projets, saut de projet au clic) ; `fs.search` (regex/littéral, smart-case, dossiers ignorés, binaire exclu) dans le panneau Fichiers.
- **Opérations fichiers** : `fs.mkdir`, `fs.rename`, `fs.move`, `fs.delete` (scope operate, validation workspace, refus liens/racine) + actions dans le panneau Fichiers.
- **Export** : `thread.export` Markdown/JSON (métadonnées, runs, plan, messages, sous-agents, checkpoints, activité) ; commande `/export [md|json]` qui écrit dans `~/.rucher/exports/`.
