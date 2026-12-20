//! One listening session: audio source → speech to text → translation.

use crate::audio::{self, Loopback};
use crate::config::{Config, ContextConfig, DraftConfig, SttConfig};
use crate::event::Events;
use crate::{stt, translate};
use anyhow::Result;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub enum Source {
    /// Whatever the Mac is playing.
    SystemAudio,
    /// A WAV file played at real-time speed (for testing).
    Wav(PathBuf),
}

/// Everything a session needs, shared by every front end (CLI, web page, overlay).
pub struct App {
    pub stt: SttConfig,
    pub context: ContextConfig,
    pub drafts: DraftConfig,
    pub llm: Arc<translate::Router>,
    pub events: Events,
    /// For small REST calls (the credit balance).
    pub http: reqwest::Client,
}

impl App {
    pub fn new(config: Config) -> Result<Self> {
        let Config { stt, translators, draft_provider, context, drafts, pair, .. } = config;
        let prompts = translate::Prompts::for_pair(pair);
        let llm = Arc::new(translate::Router::new(translators, draft_provider.as_deref(), prompts)?);
        Ok(Self { stt, context, drafts, llm, events: Events::new(), http: reqwest::Client::new() })
    }

    /// Opens the translation connection in the background so the first sentence is fast.
    /// Needs a running Tokio runtime.
    pub fn warm_up(&self) {
        let llm = self.llm.clone();
        tokio::spawn(async move { llm.warm_up().await });
    }
}

/// Start/stop for front ends with a Record button: at most one session at a time.
pub struct Controller {
    app: Arc<App>,
    source: Source,
    active: Mutex<Option<CancellationToken>>,
}

impl Controller {
    pub fn new(app: Arc<App>, source: Source) -> Arc<Self> {
        Arc::new(Self { app, source, active: Mutex::new(None) })
    }

    pub fn app(&self) -> &App {
        &self.app
    }

    pub fn is_running(&self) -> bool {
        self.active.lock().unwrap().is_some()
    }

    /// Starts a session unless one is running. Needs a running Tokio runtime.
    pub fn start(self: &Arc<Self>) {
        let cancel = {
            let mut active = self.active.lock().unwrap();
            if active.is_some() {
                return;
            }
            active.insert(CancellationToken::new()).clone()
        };
        let this = self.clone();
        tokio::spawn(async move {
            // The session reports its own errors as events.
            let _ = run(&this.app, &this.source, cancel).await;
            this.active.lock().unwrap().take();
        });
    }

    pub fn stop(&self) {
        if let Some(cancel) = self.active.lock().unwrap().as_ref() {
            cancel.cancel();
        }
    }
}

pub async fn run(app: &App, source: &Source, cancel: CancellationToken) -> Result<()> {
    // Unbounded so a network hiccup never drops audio; it drains as soon as the socket catches up.
    let (audio_tx, audio_rx) = mpsc::unbounded_channel();
    let (segment_tx, segment_rx) = mpsc::unbounded_channel();
    let translator = translate::run(app.llm.clone(), &app.context, segment_rx, app.events.clone());

    // Keeps system capture alive for the whole session; dropped when the session ends.
    let _capture = match source {
        Source::SystemAudio => {
            let capture = match Loopback::start(audio_tx, app.events.clone()) {
                Ok(capture) => capture,
                Err(error) => {
                    app.events.error(format!("{error:#}"));
                    app.events.status(false, "could not start audio capture");
                    return Err(error);
                }
            };
            app.events.status(true, format!("capturing {}", capture.device));
            Some(capture)
        }
        Source::Wav(path) => {
            let (path, cancel) = (path.clone(), cancel.clone());
            app.events.status(true, format!("playing {}", path.display()));
            tokio::spawn(async move {
                if let Err(e) = audio::play_wav(&path, audio_tx, cancel).await {
                    eprintln!("wav: {e:#}");
                }
            });
            None
        }
    };

    let drafts_cancel = cancel.child_token();
    let drafts = async {
        if app.drafts.enabled {
            translate::draft::run(app.llm.clone(), &app.drafts, app.events.clone(), drafts_cancel.clone()).await;
        }
    };
    let monitor_cancel = cancel.child_token();
    let monitor = crate::health::monitor(app, monitor_cancel.clone());
    let speech = async {
        let result = stt::run(&app.stt, audio_rx, &app.events, segment_tx, cancel).await;
        drafts_cancel.cancel();
        monitor_cancel.cancel();
        result
    };
    let (result, (), (), ()) = tokio::join!(speech, translator, drafts, monitor);
    match &result {
        Ok(()) => app.events.status(false, "stopped"),
        Err(e) => {
            app.events.error(format!("{e:#}"));
            app.events.status(false, "stopped after an error");
        }
    }
    result
}
