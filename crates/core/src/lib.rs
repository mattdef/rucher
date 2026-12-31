//! Domaine pur : états, commandes, décisions et événements des threads et des runs.
//!
//! Cette crate ne fait aucune I/O, ne lit jamais l'horloge et ne génère aucun UUID :
//! les identifiants et horodatages arrivent via [`CommandContext`].

mod command;
mod decide;
mod error;
mod event;
mod state;

pub use command::{Command, CommandContext};
pub use decide::decide;
pub use error::DomainError;
pub use event::{Effect, Event, RestoreStrategy, effects_for};
pub use state::{PendingRestore, ThreadConfig, ThreadLifecycle, ThreadState};
