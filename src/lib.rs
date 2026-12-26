//! Live speech translation: system audio → speech recognition → streaming translation, as a stream of [`event::Event`]s.
//!
//! Front ends (the CLI, the web page, the overlay app) build an [`session::App`] and
//! either run one session or drive sessions through a [`session::Controller`].

pub mod audio;
pub mod config;
pub mod diagnostics;
pub mod event;
pub mod health;
mod openrouter;
pub mod session;
pub mod stt;
pub mod translate;
