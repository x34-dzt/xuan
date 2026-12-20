//! Live speech translation: system audio → ElevenLabs Scribe → an LLM (Groq, Cerebras, ...), as a stream of [`event::Event`]s.
//!
//! Front ends (the CLI, the web page, the overlay app) build an [`session::App`] and
//! either run one session or drive sessions through a [`session::Controller`].

pub mod audio;
pub mod config;
pub mod diagnostics;
pub mod event;
pub mod health;
pub mod session;
pub mod stt;
pub mod translate;
