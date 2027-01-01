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
use tokio::sync::{broadcast, mpsc};

use crate::keymap::{ConfigWatch, Keymap};
use crate::state::{App, CatalogFetch};
use crate::update::{Action, reduce};

// Ré-exports utilisés par les benchmarks (`benches/markdown.rs`).
pub use crate::markdown::{FileLinkSpan, FileLinkTarget, MarkdownRender, render_markdown};
pub use crate::theme::Theme;

/// Lance la TUI connectée à un serveur (bloque jusqu'à la commande `/exit`).
pub async fn run_attach(addr: &str, token: &str) -> Result<(), Box<dyn std::error::Error>> {
    let client = Client::connect(addr, token).await?;
    client.initialize().await?;
    let mut app = App::new();
    app.notifications = notify::load();
    let (catalog_tx, mut catalog_rx) = mpsc::unbounded_channel::<CatalogFetch>();
    app.catalog_tx = Some(catalog_tx);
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
    let result: Result<(), Box<dyn std::error::Error>> = async {
        let mut notifications = client.subscribe();
        let mut events = EventStream::new();
        let mut config_watch = ConfigWatch::new();
        let mut last_config_poll = Instant::now();
        loop {
            terminal.draw(|frame| render::draw(frame, &mut app))?;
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
                    }
                }
                notif = notifications.recv() => {
                    match notif {
                        Ok(notification) => {
                            let effects = reduce(&mut app, Action::Notification(notification));
                            effects::execute_effects(&mut app, effects, &client).await;
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => effects::reload(&mut app, &client).await,
                        Err(broadcast::error::RecvError::Closed) => {}
                    }
                }
                Some(fetched) = catalog_rx.recv() => {
                    let effects = reduce(&mut app, Action::Catalog(fetched));
                    effects::execute_effects(&mut app, effects, &client).await;
                }
                () = tokio::time::sleep(Duration::from_millis(120)) => {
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
                        } else {
                            app.error("Déconnecté - reconnexion en cours.");
                        }
                    }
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
