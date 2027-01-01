//! TUI terminal (ratatui/crossterm) : navigation threads, transcript streaming,
//! composer multi-ligne, permissions, diff, fichiers, activité, terminaux serveur,
//! palette de commandes, recherche, organisation et paramètres.

mod clipboard;
mod commands;
mod effects;
mod keymap;
mod markdown;
mod notify;
mod render;
mod selection;
mod state;
mod templates;
mod theme;
mod transcript;
mod update;

use std::time::{Duration, Instant};

use crossterm::event::{Event, EventStream, KeyEventKind};
use futures_util::StreamExt;
use rucher_client::Client;
use rucher_protocol::{Notification, NotificationMethod, RucherError};
use tokio::sync::{broadcast, mpsc};

use crate::keymap::{ConfigWatch, Keymap};
use crate::state::{App, BackgroundFetch, CatalogFetch};
use crate::update::{Action, reduce};

// Ré-exports utilisés par les benchmarks (`benches/markdown.rs`).
pub use crate::markdown::{FileLinkSpan, FileLinkTarget, MarkdownRender, render_markdown};
pub use crate::theme::Theme;

/// Harnais de mesure du rendu du transcript, réservé aux benchmarks
/// (`benches/render.rs`). Ne fait pas partie de l'API stable : aucun
/// comportement runtime n'en dépend.
#[doc(hidden)]
pub mod render_bench {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::text::Line;
    use rucher_protocol::{
        Message, MessageId, MessageRole, ModelInfo, Project, ProjectId, ProviderCapabilities,
        ProviderInfo, Run, RunId, RunStatus, RuntimeMode, ThreadDetail, ThreadId, ThreadStatus,
        ThreadSummary,
    };

    use crate::markdown::FileLinkSpan;
    use crate::state::App;
    use crate::theme::Theme;

    pub use crate::transcript::{VirtualRow, virtualize_rows_with_links};

    /// Dimensions du faux terminal, alignées sur le helper de test
    /// `render_snapshot` (`src/tests.rs`) : 120×36 cellules.
    pub const BENCH_WIDTH: u16 = 120;
    pub const BENCH_HEIGHT: u16 = 36;

    fn user_content(index: usize) -> String {
        format!(
            "Question {index} : peux-tu analyser ce point précis et détailler \
             la justification de la réponse envisagée ?"
        )
    }

    fn assistant_content(index: usize, with_rust_blocks: bool) -> String {
        if with_rust_blocks {
            let mut content = format!(
                "Voici l'analyse {index} : le point clé est résumé ci-dessous.\n\n```rust\n"
            );
            for line in 0..10 {
                content.push_str(&format!(
                    "fn traiter_{line}(valeur: usize) -> usize {{ valeur * {} + {index} }}\n",
                    line + 2
                ));
            }
            content.push_str(
                "```\n\nConclusion : cette implémentation reste simple à relire et \
                 préserve le comportement décrit dans les paragraphes précédents du fil.",
            );
            content
        } else {
            format!(
                "Analyse {index} : le comportement observé reste cohérent avec la \
                 description initiale, sous réserve des cas limites évoqués plus \
                 haut et des vérifications complémentaires à mener ensuite.\n\n\
                 - Premier point d'attention relevé lors de la revue du fil.\n\
                 - Deuxième point, lié au rendu des longs transcripts dans la TUI.\n\
                 - Troisième point, concernant la gestion des entrées volumineuses.\n\n\
                 En résumé, la suite de la discussion doit confirmer ces hypothèses \
                 avant toute modification du comportement par défaut du programme."
            )
        }
    }

    fn fixture_content(index: usize, with_rust_blocks: bool) -> String {
        if index.is_multiple_of(2) {
            user_content(index)
        } else {
            assistant_content(index, with_rust_blocks)
        }
    }

    fn streaming_base(with_rust_blocks: bool) -> String {
        assistant_content(999_999, with_rust_blocks)
    }

    /// Faux terminal + `App` ensemencée avec un long thread, pour mesurer
    /// `Terminal::draw` sans E/S ni serveur.
    pub struct RenderBench {
        terminal: Terminal<TestBackend>,
        app: App,
        run_id: RunId,
        with_rust_blocks: bool,
        tick: u64,
    }

    impl RenderBench {
        /// Construit un terminal 120×36 et une `App` portant `message_count`
        /// messages (alternance utilisateur/assistant). Si `streaming`,
        /// un run actif porte un texte de streaming initial ; sinon le run
        /// est terminé et aucun streaming n'est présent.
        pub fn new(message_count: usize, with_rust_blocks: bool, streaming: bool) -> Self {
            let mut app = App::new();
            // `App::new()` fournit déjà thème par défaut et notifications
            // bureau désactivées (aucune commande système pendant la mesure),
            // comme dans les tests de rendu.
            app.theme = Theme::load_default();
            app.providers.push(ProviderInfo {
                id: "fake".to_owned(),
                name: "Fake".to_owned(),
                available: true,
                detail: None,
                capabilities: ProviderCapabilities {
                    models: vec![ModelInfo::new("fake-fast", "Fake Fast")],
                    resume: true,
                    permission_modes: vec![RuntimeMode::Auto],
                    steering: true,
                    conversation_rollback: true,
                    subagents: false,
                },
            });
            app.projects.push(Project {
                id: ProjectId::new(),
                name: "demo".to_owned(),
                path: "D:\\demo".to_owned(),
                created_at: 0,
                is_git: true,
            });
            app.current_project_id = Some(app.projects[0].id);
            let project_id = app.projects[0].id;
            let thread_id = ThreadId::new();
            let run_id = RunId::new();
            let last_at = 1_000_000 + message_count as i64 * 10;
            let run = Run {
                id: run_id,
                thread_id,
                status: if streaming {
                    RunStatus::Running
                } else {
                    RunStatus::Completed
                },
                error: None,
                usage: None,
                diff_stats: None,
                created_at: last_at + 100,
                started_at: Some(last_at + 100),
                finished_at: if streaming { None } else { Some(last_at + 110) },
            };
            let summary = ThreadSummary {
                id: thread_id,
                project_id,
                title: "Thread de mesure".to_owned(),
                provider_id: "fake".to_owned(),
                model_id: "fake-fast".to_owned(),
                model_variant: None,
                runtime_mode: RuntimeMode::Auto,
                status: if streaming {
                    ThreadStatus::Running
                } else {
                    ThreadStatus::Idle
                },
                worktree: None,
                active_run: if streaming { Some(run.clone()) } else { None },
                pinned: false,
                settled: false,
                snoozed_until: None,
                unread: false,
                archived: false,
                last_read_at: None,
                total_usage: None,
                agent_id: None,
                pending_restore: None,
                created_at: 1_000_000,
                updated_at: last_at,
            };
            let messages = (0..message_count)
                .map(|index| Message {
                    id: MessageId::new(),
                    thread_id,
                    run_id: None,
                    role: if index % 2 == 0 {
                        MessageRole::User
                    } else {
                        MessageRole::Assistant
                    },
                    content: fixture_content(index, with_rust_blocks),
                    usage: None,
                    attachments: Vec::new(),
                    created_at: 1_000_000 + index as i64 * 10,
                })
                .collect();
            app.threads.push(summary.clone());
            app.detail = Some(ThreadDetail {
                summary,
                messages,
                runs: vec![run],
                pending_permissions: Vec::new(),
                checkpoints: Vec::new(),
                queue: Vec::new(),
                subagents: Vec::new(),
                plan: Vec::new(),
                available_commands: Vec::new(),
            });
            if streaming {
                app.streaming
                    .insert(run_id, streaming_base(with_rust_blocks));
            }
            Self {
                terminal: Terminal::new(TestBackend::new(BENCH_WIDTH, BENCH_HEIGHT))
                    .expect("terminal de mesure"),
                app,
                run_id,
                with_rust_blocks,
                tick: 0,
            }
        }

        /// Dessine une frame complète sur le faux terminal (qui ne peut
        /// pas échouer en E/S : backend de test en mémoire).
        pub fn draw_frame(&mut self) {
            self.terminal
                .draw(|frame| crate::render::draw(frame, &mut self.app))
                .expect("draw sur TestBackend");
        }

        /// Ajoute un delta au flux actif (longueur changeante à chaque
        /// appel, pour invalider le cache de streaming comme en réel).
        /// Le texte est réinitialisé passé 16 Ko pour borner la mesure.
        pub fn append_streaming_delta(&mut self) {
            self.tick += 1;
            if let Some(text) = self.app.streaming.get_mut(&self.run_id) {
                text.push_str(&format!(
                    "{} Suite du flux {} : précision supplémentaire sur le rendu en cours.",
                    if self.tick.is_multiple_of(2) {
                        "Poursuite."
                    } else {
                        "Note."
                    },
                    self.tick
                ));
                if text.len() > 16 * 1024 {
                    *text = streaming_base(self.with_rust_blocks);
                }
            }
        }

        /// Lignes logiques + liens du même jeu de messages, rendues via le
        /// même parseur Markdown que le transcript (pour mesurer
        /// directement `virtualize_rows_with_links`).
        pub fn fixture_lines(
            message_count: usize,
            with_rust_blocks: bool,
        ) -> (Vec<Line<'static>>, Vec<FileLinkSpan>) {
            let theme = Theme::load_default();
            let mut lines: Vec<Line<'static>> = Vec::new();
            let mut links: Vec<FileLinkSpan> = Vec::new();
            for index in 0..message_count {
                let rendered = crate::markdown::render_markdown_document(
                    &fixture_content(index, with_rust_blocks),
                    &theme,
                );
                let base = lines.len();
                for link in rendered.file_links {
                    links.push(FileLinkSpan {
                        line: base + link.line,
                        ..link
                    });
                }
                lines.extend(rendered.lines);
            }
            (lines, links)
        }
    }
}

/// Intervalle fixe du tick TUI (120 ms) : contrairement à un `sleep` recréé
/// à chaque tour de `select!`, les ticks arrivent à échéance régulière même
/// sous flux continu d'événements, et les ticks manqués sont sautés plutôt
/// que rattrapés en rafale.
pub(crate) fn tick_interval() -> tokio::time::Interval {
    let mut interval = tokio::time::interval(Duration::from_millis(120));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    interval
}

/// Vrai si la notification doit déclencher un dessin immédiat. Un delta de
/// streaming ne fait que bufferiser du texte (appliqué au prochain tick,
/// qui redessine) : le dessiner tout de suite coûterait un rendu complet
/// par delta sans rien montrer de plus.
pub(crate) fn notification_triggers_redraw(notification: &Notification) -> bool {
    notification.method != NotificationMethod::RunDelta
}

/// Lance la TUI connectée à un serveur (bloque jusqu'à la commande `/exit`).
pub async fn run_attach(addr: &str, token: &str) -> Result<(), RucherError> {
    let client = Client::connect(addr, token).await?;
    client.initialize().await?;
    let mut app = App::new();
    // Repli local immédiat, puis préférences fraîches via `config.get`.
    app.notifications = notify::load();
    effects::load_notifications(&mut app, &client).await;
    let (catalog_tx, mut catalog_rx) = mpsc::unbounded_channel::<CatalogFetch>();
    app.catalog_tx = Some(catalog_tx);
    let (background_tx, mut background_rx) = mpsc::unbounded_channel::<BackgroundFetch>();
    app.background_tx = Some(background_tx);
    let startup_dir = std::env::current_dir().ok();
    effects::start(&mut app, &client, startup_dir.as_deref()).await;
    effects::load_settings(&mut app, &client).await;
    effects::open_setup_if_first_run(&mut app, &client).await;

    let reconnect_client = client.clone();
    tokio::spawn(async move {
        let mut state = reconnect_client.connection_state();
        loop {
            while !*state.borrow() {
                tokio::time::sleep(Duration::from_millis(800)).await;
                if reconnect_client.reconnect().await.is_ok()
                    && reconnect_client.initialize().await.is_ok()
                {
                    break;
                }
            }
            if state.changed().await.is_err() {
                break;
            }
        }
    });

    let mut terminal = ratatui::init();
    // Souris : clic pour changer de thread / focus, molette pour défiler.
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::EnableMouseCapture);
    // Collage terminal (texte et chemins glissés-déposés) via bracketed paste,
    // hors Windows uniquement : crossterm Windows (API console héritée) n'émet
    // jamais `Event::Paste`, et émettre `?2004h` y ferait entourer les collages
    // texte de marqueurs que Windows Terminal ne sait pas faire parser ensuite.
    #[cfg(not(windows))]
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::EnableBracketedPaste);
    // Protocole clavier progressif Kitty (Linux/macOS, y compris via tmux/SSH) :
    // permet de distinguer Maj+Entrée et Ctrl+Entrée d'Entrée. Sur Windows natif,
    // crossterm lit ReadConsoleInputW qui rapporte déjà les modificateurs sur VK_RETURN.
    #[cfg(not(windows))]
    {
        use crossterm::event::{KeyboardEnhancementFlags, PushKeyboardEnhancementFlags};
        let _ = crossterm::execute!(
            std::io::stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );
    }
    let result: Result<(), RucherError> = async {
        let mut notifications = client.subscribe();
        let mut events = EventStream::new();
        let mut config_watch = ConfigWatch::new();
        let mut last_config_poll = Instant::now();
        let mut tick = tick_interval();
        // Le premier tick d'un intervalle est immédiat : on le consomme pour
        // aligner les suivants sur la période de 120 ms.
        tick.tick().await;
        let mut needs_redraw = true;
        loop {
            if needs_redraw {
                terminal.draw(|frame| render::draw(frame, &mut app))?;
                needs_redraw = false;
            }
            if app.quit {
                break Ok(());
            }
            tokio::select! {
                maybe = events.next() => {
                    if let Some(Ok(event)) = maybe {
                        match event {
                            Event::Key(key) if key.kind == KeyEventKind::Press => {
                                let effects = reduce(&mut app, Action::Key(key));
                                effects::execute_effects(&mut app, effects, &client).await;
                            }
                            Event::Mouse(mouse) => {
                                effects::handle_mouse(&mut app, mouse, &client).await;
                            }
                            Event::Paste(text) => {
                                effects::handle_paste(&mut app, text, &client).await;
                            }
                            Event::Resize(_, _) => {
                                app.clear_selection();
                            }
                            _ => {}
                        }
                        needs_redraw = true;
                    }
                }
                notif = notifications.recv() => {
                    match notif {
                        Ok(notification) => {
                            // Un `RunDelta` ne fait que bufferiser du texte :
                            // pas de dessin immédiat, le tick dessine après
                            // le flush des deltas bufferisés.
                            let triggers_redraw = notification_triggers_redraw(&notification);
                            let effects = reduce(&mut app, Action::Notification(notification));
                            effects::execute_effects(&mut app, effects, &client).await;
                            if triggers_redraw {
                                needs_redraw = true;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            effects::reload(&mut app, &client).await;
                            needs_redraw = true;
                        }
                        Err(broadcast::error::RecvError::Closed) => {}
                    }
                }
                Some(fetched) = catalog_rx.recv() => {
                    let effects = reduce(&mut app, Action::Catalog(fetched));
                    effects::execute_effects(&mut app, effects, &client).await;
                    needs_redraw = true;
                }
                Some(fetched) = background_rx.recv() => {
                    effects::apply_background_fetch(&mut app, fetched);
                    needs_redraw = true;
                }
                _ = tick.tick() => {
                    let effects = reduce(&mut app, Action::Tick);
                    effects::execute_effects(&mut app, effects, &client).await;
                    if last_config_poll.elapsed() >= Duration::from_secs(1) {
                        last_config_poll = Instant::now();
                        let changes = config_watch.poll();
                        if changes.keybindings {
                            app.keymap = Keymap::load_default();
                            app.info("Raccourcis rechargés");
                        }
                        if changes.theme {
                            app.theme = Theme::load_default();
                            app.clear_render_caches();
                            app.info("Thème rechargé");
                        }
                    }
                    let connected = client.is_connected();
                    if connected != app.connected {
                        app.connected = connected;
                        if connected {
                            app.success("Reconnecté");
                            let _ = client.initialize().await;
                            effects::reload(&mut app, &client).await;
                            effects::load_settings(&mut app, &client).await;
                            effects::load_notifications(&mut app, &client).await;
                        } else {
                            app.error("Déconnecté - reconnexion en cours.");
                        }
                    }
                    needs_redraw = true;
                }
            }
        }
    }
    .await;
    #[cfg(not(windows))]
    {
        let _ = crossterm::execute!(
            std::io::stdout(),
            crossterm::event::PopKeyboardEnhancementFlags
        );
    }
    #[cfg(not(windows))]
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableBracketedPaste);
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableMouseCapture);
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests;
