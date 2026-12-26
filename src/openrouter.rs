//! OpenRouter accepts complete audio clips. Capture continues while a single worker
//! transcribes them in order. A preview never enters the committed transcript.
use crate::{
    audio::{CHUNK_SAMPLES, Chunk, SAMPLE_RATE},
    config::SttConfig,
    event::Event,
    session::App,
    stt::Segment,
};
use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{FutureExt, future::Fuse};
use serde::Deserialize;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{sync::mpsc, time::Instant};
use tokio_util::sync::CancellationToken;

const HZ: usize = SAMPLE_RATE as usize / CHUNK_SAMPLES;
const MAX_FRAMES: usize = 6 * HZ;
const PRE_ROLL: usize = 3;
const FIRST_PREVIEW: usize = 900 * HZ / 1000;

struct Clip {
    samples: Vec<i16>,
    preview: bool,
    new_turn: bool,
}

struct Phrases {
    lead: VecDeque<Chunk>,
    samples: Vec<i16>,
    voiced: usize,
    quiet: usize,
    silence: usize,
    turn_gap: usize,
    new_turn: bool,
    limit: usize,
    previews: bool,
    next_preview: Option<usize>,
}

impl Phrases {
    fn new(cfg: &SttConfig, previews: bool) -> Self {
        let frames = |secs: f32| (secs * HZ as f32).ceil() as usize;
        Self {
            lead: VecDeque::with_capacity(PRE_ROLL),
            samples: Vec::new(),
            voiced: 0,
            quiet: usize::MAX,
            silence: frames(cfg.vad_silence_secs).clamp(1, HZ * 2),
            turn_gap: frames(cfg.turn_gap.as_secs_f32()),
            new_turn: true,
            limit: cfg.max_segment.map_or(MAX_FRAMES, |s| {
                frames(s.as_secs_f32()).clamp(HZ, MAX_FRAMES)
            }),
            previews,
            next_preview: None,
        }
    }

    fn push(&mut self, chunk: Chunk) -> Option<Clip> {
        // About -50 dBFS. Keep a little preceding audio to preserve soft onsets.
        let power: i64 = chunk.iter().map(|&v| i64::from(v).pow(2)).sum();
        if power >= 100 * 100 * CHUNK_SAMPLES as i64 {
            if self.voiced == 0 {
                self.new_turn = self.quiet >= self.turn_gap;
                // Count from speech onset, excluding pre-roll. If the target falls
                // in a brief pause, use the next voiced frame instead of missing it.
                self.next_preview = self.previews.then_some(self.lead.len() + FIRST_PREVIEW);
                for frame in self.lead.drain(..) {
                    self.samples.extend_from_slice(&frame);
                }
            }
            self.quiet = 0;
            self.voiced += 1;
        } else {
            self.quiet = self.quiet.saturating_add(1);
            if self.voiced == 0 {
                if self.lead.len() == PRE_ROLL {
                    self.lead.pop_front();
                }
                self.lead.push_back(chunk);
                return None;
            }
        }
        self.samples.extend_from_slice(&chunk);
        let frames = self.samples.len() / CHUNK_SAMPLES;
        // Prefer a short breath to cutting straight through a word at the hard limit.
        if self.quiet >= self.silence
            || frames >= self.limit
            || (frames >= 4 * HZ && self.quiet >= 2)
        {
            return self.finish();
        }
        if self.quiet == 0 && self.next_preview.is_some_and(|target| frames >= target) {
            // A second upload near the end of a phrase can compete with the
            // final for OpenRouter's in-flight spending allowance.
            self.next_preview = None;
            return Some(Clip {
                samples: self.samples.clone(),
                preview: true,
                new_turn: self.new_turn,
            });
        }
        None
    }

    fn finish(&mut self) -> Option<Clip> {
        let samples = std::mem::take(&mut self.samples);
        let voiced = std::mem::take(&mut self.voiced);
        (voiced >= 2).then_some(Clip {
            samples,
            preview: false,
            new_turn: self.new_turn,
        })
    }
}

fn wav(samples: &[i16]) -> Vec<u8> {
    // PCM16 mono, little endian, 16 kHz. Audio stays in memory.
    let len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&[1, 0, 1, 0]);
    bytes.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    bytes.extend_from_slice(&[2, 0, 16, 0]);
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

#[derive(Deserialize)]
struct Transcript {
    text: String,
}

// Only surface known categories. Provider messages can echo private request data.
#[derive(Debug, PartialEq)]
enum SpeechLimit {
    InFlight,
    Key,
    Credits,
    Unknown,
}

impl SpeechLimit {
    fn from_body(body: &serde_json::Value) -> Self {
        let metadata = &body["error"]["metadata"];
        match metadata["limit_source"].as_str() {
            Some("openrouter_in_flight_budget") => Self::InFlight,
            Some("openrouter_key_limit") => Self::Key,
            Some("openrouter_credits") => Self::Credits,
            _ => Self::Unknown,
        }
    }

    fn hint(&self) -> &'static str {
        match self {
            Self::InFlight => {
                "Temporary spending limit. Wait for pending requests to settle, then restart recording."
            }
            Self::Key => "This API key reached its spending limit. Check the key's budget.",
            Self::Credits => {
                "OpenRouter says the available credits cannot cover this request. Check the account budget."
            }
            Self::Unknown => {
                "OpenRouter declined the audio request. Check account credits and key limits. If funded, try again shortly."
            }
        }
    }

    fn retryable(&self, delay: Duration) -> bool {
        matches!(self, Self::InFlight | Self::Unknown) && delay <= Duration::from_secs(3)
    }
}

enum Speech {
    Text(String),
    Cooldown(Duration),
}

async fn transcribe(app: &App, clip: &Clip, previews: &AtomicBool) -> Result<Speech> {
    let cfg = &app.stt;
    let body = serde_json::json!({
        "model": cfg.model,
        "language": cfg.language,
        "input_audio": { "format": "wav", "data": STANDARD.encode(wav(&clip.samples)) }
    });
    for attempt in 0..=1 {
        let result = app
            .http
            .post(&cfg.endpoint)
            .bearer_auth(&cfg.api_key)
            .timeout(Duration::from_secs(if clip.preview { 3 } else { 10 }))
            .json(&body)
            .send()
            .await;
        let transient = match &result {
            Ok(r) => r.status().is_server_error() || r.status().as_u16() == 429,
            Err(e) => e.is_connect() || e.is_timeout(),
        };
        if transient && clip.preview {
            return Ok(Speech::Text(String::new()));
        }
        if transient && attempt == 0 {
            tokio::time::sleep(Duration::from_millis(500)).await;
            continue;
        }
        let response = result.context("OpenRouter speech connection failed")?;
        let status = response.status();
        if status == reqwest::StatusCode::PAYMENT_REQUIRED {
            let delay = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                .map(Duration::from_secs)
                .unwrap_or(Duration::from_secs(1));
            let limit = SpeechLimit::from_body(&response.json().await.unwrap_or_default());
            // Keep the remaining allowance for final clips until recording restarts.
            previews.store(false, Ordering::Relaxed);
            let retry = !clip.preview && attempt == 0 && limit.retryable(delay);
            crate::diagnostics::log(format_args!(
                "[xuan] OpenRouter speech 402 limit={limit:?} preview={} retry={retry} delay={}s previews disabled",
                clip.preview,
                delay.as_secs()
            ));
            if clip.preview {
                return Ok(Speech::Text(String::new()));
            }
            if retry {
                tokio::time::sleep(delay).await;
                continue;
            }
            if limit == SpeechLimit::InFlight && (4..=120).contains(&delay.as_secs()) {
                return Ok(Speech::Cooldown(delay));
            }
            bail!("OpenRouter speech {status}. {}", limit.hint());
        }
        if !status.is_success() {
            let hint = match status.as_u16() {
                401 => "Check OPENROUTER_API_KEY.",
                403 => "Check model access and account permissions on this network.",
                429 => "Speech rate limit reached. Try again shortly.",
                _ => "Check the speech model and network.",
            };
            bail!("OpenRouter speech {status}. {hint}");
        }
        let result: Transcript = response
            .json()
            .await
            .context("Invalid OpenRouter speech response")?;
        return Ok(Speech::Text(result.text.trim().to_owned()));
    }
    unreachable!()
}

async fn preview(app: &App, clip: Clip, previews: &AtomicBool) {
    // A preview is optional. Let the final report any persistent error.
    if let Ok(Speech::Text(text)) = transcribe(app, &clip, previews).await
        && previews.load(Ordering::Relaxed)
        && !text.is_empty()
    {
        app.events.emit(Event::Partial { text: text.into() });
    }
}

pub async fn run(
    app: &App,
    live: bool,
    mut audio: mpsc::UnboundedReceiver<Chunk>,
    segments: mpsc::UnboundedSender<Segment>,
    cancel: CancellationToken,
) -> Result<()> {
    app.events.status(true, "listening");
    crate::diagnostics::log(format_args!(
        "[xuan] OpenRouter speech model={}, language={}",
        app.stt.model, app.stt.language
    ));
    let previews = &AtomicBool::new(app.drafts.enabled);
    let paused = &AtomicBool::new(false);
    let (tx, mut rx) = mpsc::channel::<Clip>(6);
    let capture = async move {
        let mut phrases = Phrases::new(&app.stt, app.drafts.enabled);
        let queue = |clip: Clip| -> Result<()> {
            if clip.preview
                && (!previews.load(Ordering::Relaxed) || tx.capacity() < tx.max_capacity())
            {
                return Ok(());
            }
            tx.try_send(clip).map_err(|_| {
                anyhow::anyhow!(
                    "OpenRouter speech fell behind. Check the network and restart recording."
                )
            })
        };
        while let Some(chunk) = audio.recv().await {
            if paused.load(Ordering::Relaxed) {
                if phrases.voiced > 0 || !phrases.lead.is_empty() {
                    phrases = Phrases::new(&app.stt, false);
                }
                continue;
            }
            if let Some(clip) = phrases.push(chunk) {
                queue(clip)?;
            }
        }
        if let Some(clip) = phrases.finish() {
            queue(clip)?;
        }
        drop(tx);
        Ok::<_, anyhow::Error>(())
    };
    let worker = async {
        let mut id = 0;
        let mut preview_ready = Instant::now();
        // At most one preview and one final can be in flight. A preview that
        // returns during the final upload can still give the reader a head start.
        let partial = Fuse::terminated();
        tokio::pin!(partial);
        loop {
            let clip = tokio::select! {
                clip = rx.recv() => match clip {
                    Some(clip) => clip,
                    None => break,
                },
                () = &mut partial => continue,
            };
            // Give the previous translation a head start during quick exchanges.
            // If the next final arrives first, discard the unsent preview.
            let clip = if clip.preview && Instant::now() < preview_ready {
                tokio::select! {
                    biased;
                    newer = rx.recv() => match newer {
                        Some(newer) => newer,
                        None => break,
                    },
                    _ = tokio::time::sleep_until(preview_ready) => clip,
                }
            } else {
                clip
            };
            if clip.preview {
                if previews.load(Ordering::Relaxed) && rx.is_empty() {
                    partial.set(preview(app, clip, previews).fuse());
                }
                continue;
            }
            let final_text = transcribe(app, &clip, previews);
            tokio::pin!(final_text);
            let result = tokio::select! {
                biased;
                text = &mut final_text => text?,
                () = &mut partial => final_text.await?,
            };
            partial.set(Fuse::terminated());
            preview_ready = Instant::now() + Duration::from_millis(600);
            let text = match result {
                Speech::Text(text) => text,
                Speech::Cooldown(delay) => {
                    let secs = delay.as_secs();
                    if !live {
                        bail!(
                            "OpenRouter speech 402. Temporary spending limit. Retry the file in {secs}s."
                        );
                    }
                    // Don't build up minutes of stale audio. Stop still cancels immediately.
                    paused.store(true, Ordering::Relaxed);
                    while rx.try_recv().is_ok() {}
                    app.events.emit(Event::Partial { text: "".into() });
                    app.events.error(format!(
                        "OpenRouter temporary spending limit. Skipping live audio for {secs}s, then resuming."
                    ));
                    app.events.status(true, format!("Paused for {secs}s"));
                    tokio::time::sleep(delay).await;
                    paused.store(false, Ordering::Relaxed);
                    app.events.status(true, "listening");
                    continue;
                }
            };
            if text.is_empty() {
                app.events.emit(Event::Partial { text: "".into() });
                continue;
            }
            let zh: Arc<str> = text.into();
            // Let the overlay carry the current draft into this row before clearing it.
            app.events.emit(Event::Committed { id, zh: zh.clone() });
            app.events.emit(Event::Partial { text: "".into() });
            let segment = Segment {
                id,
                zh,
                speaker: None,
                new_turn: clip.new_turn,
                committed_at: Instant::now(),
            };
            segments
                .send(segment)
                .map_err(|_| anyhow::anyhow!("Translation worker stopped"))?;
            id += 1;
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::select! {
        _ = cancel.cancelled() => Ok(()),
        result = async { tokio::try_join!(capture, worker) } => result.map(|_| ()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Engine;

    #[test]
    fn billing_hints_use_only_recognized_metadata() {
        for (source, expected) in [
            ("openrouter_key_limit", SpeechLimit::Key),
            ("openrouter_credits", SpeechLimit::Credits),
            ("openrouter_in_flight_budget", SpeechLimit::InFlight),
            ("private details", SpeechLimit::Unknown),
        ] {
            let body = serde_json::json!({
                "error": {"metadata": {"limit_source": source}, "message": "private details"}
            });
            let limit = SpeechLimit::from_body(&body);
            assert_eq!(limit, expected);
            assert!(!limit.hint().contains("private details"));
        }
    }

    fn speech_settings() -> SttConfig {
        SttConfig {
            engine: Engine::OpenRouter,
            endpoint: String::new(),
            api_base: String::new(),
            api_key: String::new(),
            model: String::new(),
            language: "zh".into(),
            diarize: false,
            vad_silence_secs: 0.4,
            turn_gap: Duration::from_secs(1),
            sentence_commit_after: Duration::from_secs(8),
            max_segment: None,
        }
    }

    fn phrases(previews: bool) -> Phrases {
        Phrases::new(&speech_settings(), previews)
    }

    #[tokio::test]
    async fn live_cooldown_skips_audio_and_resumes_at_the_current_phrase() {
        use crate::config::{Config, ContextConfig, DraftConfig, LanguagePair, LlmConfig};
        use axum::{Json, Router, http::StatusCode, routing::post};
        use serde_json::json;
        use std::sync::atomic::AtomicUsize;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let speech = move || async move {
            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                (
                    StatusCode::PAYMENT_REQUIRED,
                    [("retry-after", "120")],
                    Json(
                        json!({"error":{"metadata":{"limit_source":"openrouter_in_flight_budget"}}}),
                    ),
                )
            } else {
                (
                    StatusCode::OK,
                    [("retry-after", "0")],
                    Json(json!({"text":"你好"})),
                )
            }
        };
        let router = Router::new().route("/", post(speech));
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let app = App::new(Config {
            port: 0,
            pair: LanguagePair::ZhEn,
            stt: SttConfig {
                endpoint: endpoint.clone(),
                ..speech_settings()
            },
            translators: vec![LlmConfig {
                provider: "openrouter".into(),
                base_url: endpoint,
                model: "test".into(),
                api_key: "test".into(),
                reasoning_effort: None,
                include_reasoning: None,
                openrouter_provider: None,
                max_tokens: None,
            }],
            draft_provider: None,
            context: ContextConfig {
                lines: 1,
                reset_after: Duration::from_secs(10),
            },
            drafts: DraftConfig {
                enabled: false,
                min_new_chars: 4,
                interval: Duration::ZERO,
            },
        })
        .unwrap();
        let mut events = app.events.subscribe();
        let (tx, audio) = mpsc::unbounded_channel();
        let (segments, mut results) = mpsc::unbounded_channel();
        let send_phrase = || {
            for value in [500, 500, 0, 0, 0, 0, 0, 0, 0, 0] {
                tx.send([value; CHUNK_SAMPLES]).unwrap();
            }
        };
        let task = tokio::spawn(async move {
            run(&app, true, audio, segments, CancellationToken::new()).await
        });
        send_phrase();
        while let Ok(event) = events.recv().await {
            if matches!(event, Event::Status { detail, .. } if detail.as_ref() == "Paused for 120s")
            {
                break;
            }
        }
        tokio::time::pause();
        send_phrase();
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(121)).await;
        assert!(
            matches!(events.recv().await.unwrap(), Event::Status { detail, .. } if detail.as_ref() == "listening")
        );
        tokio::time::resume();
        send_phrase();
        drop(tx);
        task.await.unwrap().unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(results.recv().await.unwrap().id, 0);
        assert!(results.recv().await.is_none());
    }

    #[test]
    fn retries_only_short_temporary_delays() {
        assert!(SpeechLimit::InFlight.retryable(Duration::from_secs(2)));
        assert!(!SpeechLimit::InFlight.retryable(Duration::from_secs(120)));
        assert!(!SpeechLimit::Unknown.retryable(Duration::from_secs(5)));
        assert!(!SpeechLimit::Key.retryable(Duration::ZERO));
        assert!(!SpeechLimit::Credits.retryable(Duration::ZERO));
    }

    #[test]
    fn first_preview_counts_from_onset_and_survives_a_short_pause() {
        let mut p = phrases(true);
        for _ in 0..10 {
            assert!(p.push([0; CHUNK_SAMPLES]).is_none());
        }
        for _ in 0..17 {
            assert!(p.push([500; CHUNK_SAMPLES]).is_none());
        }
        assert!(p.push([0; CHUNK_SAMPLES]).is_none());
        assert!(p.push([500; CHUNK_SAMPLES]).unwrap().preview);
        let rest: Vec<_> = (0..MAX_FRAMES - 19 - PRE_ROLL)
            .filter_map(|_| p.push([500; CHUNK_SAMPLES]))
            .collect();
        assert_eq!(rest.len(), 1);
        assert!(!rest[0].preview);
    }

    #[test]
    fn silence_and_isolated_clicks_never_trigger_speech() {
        let mut p = phrases(true);
        for _ in 0..300 {
            assert!(p.push([20; CHUNK_SAMPLES]).is_none());
        }
        assert!(p.push([2000; CHUNK_SAMPLES]).is_none());
        for _ in 0..20 {
            assert!(p.push([0; CHUNK_SAMPLES]).is_none());
        }
        assert!(p.finish().is_none());
    }

    #[test]
    fn continuous_speech_is_bounded_and_eof_flushes_the_rest() {
        let mut p = phrases(false);
        let clips: Vec<_> = (0..MAX_FRAMES + 5)
            .filter_map(|_| p.push([500; CHUNK_SAMPLES]))
            .collect();
        assert_eq!(clips.len(), 1);
        assert!(clips[0].new_turn && !clips[0].preview);
        assert_eq!(clips[0].samples.len(), MAX_FRAMES * CHUNK_SAMPLES);
        let last = p.finish().unwrap();
        assert!(!last.new_turn);
        assert_eq!(last.samples.len(), 5 * CHUNK_SAMPLES);
        assert!(p.finish().is_none());
    }

    #[test]
    fn pauses_preserve_short_replies_and_mark_turns() {
        let mut p = phrases(false);
        for (gap, is_new) in [(0, true), (2, false), (22, true)] {
            for _ in 0..gap {
                assert!(p.push([0; CHUNK_SAMPLES]).is_none());
            }
            for _ in 0..4 {
                assert!(p.push([400; CHUNK_SAMPLES]).is_none());
            }
            let clip = (0..8).find_map(|_| p.push([0; CHUNK_SAMPLES])).unwrap();
            assert_eq!(clip.new_turn, is_new);
        }
    }
}
