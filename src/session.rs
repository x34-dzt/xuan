//! One listening session: audio source → speech to text → translation.

use crate::audio::{self, Loopback};
use crate::config::{Config, ContextConfig, DraftConfig, Engine, SttConfig};
use crate::event::{Event, Events};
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
    /// Only the default input microphone.
    Microphone,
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
    /// Reused for REST speech uploads or the ElevenLabs credit balance.
    pub http: reqwest::Client,
}

impl App {
    pub fn new(config: Config) -> Result<Self> {
        let Config {
            stt,
            translators,
            draft_provider,
            context,
            drafts,
            pair,
            ..
        } = config;
        let prompts = translate::Prompts::for_pair(pair);
        let llm = Arc::new(translate::Router::new(translators, draft_provider.as_deref(), prompts)?);
        let http = match stt.engine {
            Engine::OpenRouter => llm.primary_client(),
            Engine::ElevenLabs | Engine::Hybrid => reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()?,
        };
        Ok(Self {
            stt,
            context,
            drafts,
            llm,
            events: Events::new(),
            http,
        })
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
    pub events: Events,
    source: Source,
    state: Mutex<SessionState>,
}

struct SessionState {
    app: Arc<App>,
    alternates: Vec<Arc<App>>,
    active: Option<CancellationToken>,
}

impl SessionState {
    fn engine(&self) -> Event {
        Event::Engine {
            selected: self.app.stt.engine,
            switchable: !self.alternates.is_empty(),
            available: std::iter::once(self.app.stt.engine).chain(self.alternates.iter().map(|app| app.stt.engine)).collect(),
        }
    }
}

impl Controller {
    pub fn new(app: Arc<App>, source: Source) -> Arc<Self> {
        let events = app.events.clone();
        let alternates = Engine::ALL.into_iter()
            .filter(|engine| *engine != app.stt.engine)
            .filter_map(|engine| Config::for_engine(engine).and_then(App::new).ok())
            .map(|mut other| {
                other.events = events.clone();
                Arc::new(other)
            }).collect();
        Arc::new(Self {
            events,
            source,
            state: Mutex::new(SessionState {
                app,
                alternates,
                active: None,
            }),
        })
    }

    pub fn engine(&self) -> Event {
        self.state.lock().unwrap().engine()
    }

    pub fn select(self: &Arc<Self>, engine: Engine) -> Result<()> {
        {
            let mut state = self.state.lock().unwrap();
            anyhow::ensure!(state.active.is_none(), "Stop recording before switching engines.");
            if engine != state.app.stt.engine {
                let index = state.alternates.iter().position(|app| app.stt.engine == engine)
                    .ok_or_else(|| anyhow::anyhow!("Configure this engine's credentials in .env to switch."))?;
                let other = state.alternates.swap_remove(index);
                let previous = std::mem::replace(&mut state.app, other);
                state.alternates.push(previous);
            }
            self.events.emit(state.engine());
        }
        self.prepare();
        Ok(())
    }

    /// Ignore a slow balance response if the user switched during startup.
    pub fn prepare(self: &Arc<Self>) {
        let app = self.state.lock().unwrap().app.clone();
        app.warm_up();
        let this = self.clone();
        tokio::spawn(async move {
            let health = crate::health::snapshot(&app).await;
            let state = this.state.lock().unwrap();
            if Arc::ptr_eq(&app, &state.app) && state.active.is_none() {
                this.events.emit(Event::Health(health));
            }
        });
    }

    pub fn is_running(&self) -> bool {
        self.state.lock().unwrap().active.is_some()
    }

    pub fn start(self: &Arc<Self>) {
        let (app, cancel) = {
            let mut state = self.state.lock().unwrap();
            if state.active.is_some() {
                return;
            }
            (state.app.clone(), state.active.insert(CancellationToken::new()).clone())
        };
        let this = self.clone();
        tokio::spawn(async move {
            let _ = run(&app, &this.source, cancel).await;
            this.state.lock().unwrap().active.take();
        });
    }

    pub fn stop(&self) {
        if let Some(cancel) = self.state.lock().unwrap().active.as_ref() {
            cancel.cancel();
        }
    }
}

pub async fn run(app: &App, source: &Source, cancel: CancellationToken) -> Result<()> {
    app.llm.reset_session();
    // Unbounded so a network hiccup never drops audio; it drains as soon as the socket catches up.
    let (audio_tx, audio_rx) = mpsc::unbounded_channel();
    let (segment_tx, segment_rx) = mpsc::unbounded_channel();
    let translator = translate::run(app.llm.clone(), &app.context, segment_rx, app.events.clone());

    // Keeps system capture alive for the whole session; dropped when the session ends.
    let _capture = match source {
        Source::SystemAudio | Source::Microphone => {
            let result = if matches!(source, Source::Microphone) {
                Loopback::microphone(audio_tx, app.events.clone())
            } else {
                Loopback::start(audio_tx, app.events.clone())
            };
            let capture = match result {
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
        let result = match app.stt.engine {
            Engine::ElevenLabs | Engine::Hybrid => stt::run(&app.stt, audio_rx, &app.events, segment_tx, cancel).await,
            Engine::OpenRouter => {
                crate::openrouter::run(app, !matches!(source, Source::Wav(_)), audio_rx, segment_tx, cancel).await
            }
        };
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
