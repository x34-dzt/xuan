//! Speech to text: streams audio to ElevenLabs Scribe Realtime over one WebSocket,
//! and cuts the transcript into sentences (segments) and turns.

use crate::audio::{Chunk, SAMPLE_RATE};
use crate::config::SttConfig;
use crate::event::{Event, Events};
use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::{borrow::Cow, collections::VecDeque, sync::Arc, time::Duration};
use tokio::{sync::mpsc, time::Instant};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
use tokio_util::sync::CancellationToken;

/// After the audio source ends, how long to wait for the last transcripts.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(4);
const DIAGNOSTIC_INTERVAL: Duration = Duration::from_secs(5);
const SENTENCE_END: [char; 7] = ['。', '！', '？', '…', '!', '?', '.'];

/// One finished sentence, ready to translate.
#[derive(Debug)]
pub struct Segment {
    pub id: u64,
    pub zh: Arc<str>,
    /// Draft speaker id from diarization, if known when the sentence ended.
    pub speaker: Option<Arc<str>>,
    /// First sentence after a pause of at least `turn_gap`.
    pub new_turn: bool,
    pub committed_at: Instant,
}

/// Reconnects after this many consecutive failed attempts no more.
const MAX_RECONNECTS: u32 = 5;
const MAX_BACKOFF: Duration = Duration::from_secs(4);

type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// How one connection ended.
enum Ended {
    /// Cancelled, or the audio source finished and the last transcripts are in.
    Done,
    /// Network drop, server error or unexpected close: worth reconnecting.
    /// `established` is true if the session had started, which resets the failure count.
    Dropped { error: anyhow::Error, established: bool },
    /// Bad key, no credits, invalid request: reconnecting won't help.
    Fatal(anyhow::Error),
}

/// Streams audio to ElevenLabs until cancelled or the audio ends, reconnecting on drops.
/// Audio that arrives while reconnecting waits in the channel and is sent once connected.
pub async fn run(
    cfg: &SttConfig,
    mut audio: mpsc::UnboundedReceiver<Chunk>,
    events: &Events,
    segments: mpsc::UnboundedSender<Segment>,
    cancel: CancellationToken,
) -> Result<()> {
    crate::diagnostics::log(format_args!("[xuan] STT: model={}, language={}, PCM {} Hz", cfg.model, cfg.language, SAMPLE_RATE));
    let url = format!(
        "{}?model_id={}&audio_format=pcm_{SAMPLE_RATE}&language_code={}\
         &commit_strategy=vad&vad_silence_threshold_secs={}&diarize={}",
        cfg.endpoint, cfg.model, cfg.language, cfg.vad_silence_secs, cfg.diarize
    );
    let mut state = Segmenter::new(cfg);
    let mut failures = 0;
    loop {
        let ended = match connect(&url, &cfg.api_key).await {
            Ok(ws) => stream(ws, &mut state, &mut audio, events, &segments, &cancel).await,
            Err(ended) => ended,
        };
        let error = match ended {
            Ended::Done => return Ok(()),
            Ended::Fatal(error) => return Err(error),
            Ended::Dropped { error, established } => {
                if established {
                    failures = 0;
                }
                error
            }
        };
        if cancel.is_cancelled() {
            return Ok(());
        }
        failures += 1;
        if failures > MAX_RECONNECTS {
            return Err(error.context(format!("ElevenLabs failed {MAX_RECONNECTS} reconnects in a row")));
        }
        // Words heard but not yet committed would be lost with the connection: keep them.
        dispatch(state.connection_lost(Instant::now()), events, &segments);
        events.error(format!("ElevenLabs connection lost ({error:#}); reconnecting…"));
        let backoff = (Duration::from_millis(250) * 2u32.pow(failures - 1)).min(MAX_BACKOFF);
        tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            _ = tokio::time::sleep(backoff) => {}
        }
    }
}

async fn connect(url: &str, api_key: &str) -> Result<Socket, Ended> {
    let mut request = url.into_client_request().map_err(|e| Ended::Fatal(e.into()))?;
    let key = api_key.parse().map_err(|_| Ended::Fatal(anyhow::anyhow!("ELEVENLABS_API_KEY has invalid characters")))?;
    request.headers_mut().insert("xi-api-key", key);
    // `true` disables Nagle: every 50 ms chunk leaves immediately.
    let (ws, _) = tokio_tungstenite::connect_async_with_config(request, None, true)
        .await
        .map_err(classify_connect_error)?;
    Ok(ws)
}

fn classify_connect_error(error: tokio_tungstenite::tungstenite::Error) -> Ended {
    use tokio_tungstenite::tungstenite::Error;
    match &error {
        Error::Http(resp) if resp.status().is_client_error() && resp.status().as_u16() != 429 => {
            let status = resp.status();
            Ended::Fatal(anyhow::anyhow!("ElevenLabs refused the connection: {status}"))
        }
        _ => Ended::Dropped { error: anyhow::Error::new(error).context("could not connect to ElevenLabs"), established: false },
    }
}

/// Close reasons that mean "stop", not "try again".
fn fatal_close(reason: &str) -> bool {
    ["auth", "quota", "invalid", "unauthorized", "permission", "insufficient"]
        .iter()
        .any(|k| reason.to_ascii_lowercase().contains(k))
}

fn dispatch(outputs: Vec<Output>, events: &Events, segments: &mpsc::UnboundedSender<Segment>) {
    for out in outputs {
        match out {
            Output::Event(e) => events.emit(e),
            Output::Segment(s) => {
                let _ = segments.send(s);
            }
        }
    }
}

#[derive(Default)]
struct StreamDiagnostics {
    chunks: u64,
    nonzero_chunks: u64,
    peak: u16,
    partials: u64,
    commits: u64,
    empty_transcripts: u64,
    malformed: u64,
    other_messages: u64,
}

impl StreamDiagnostics {
    fn sent(&mut self, chunk: &Chunk) {
        let peak = chunk.iter().map(|sample| sample.unsigned_abs()).max().unwrap_or(0);
        self.chunks += 1;
        self.peak = self.peak.max(peak);
        self.nonzero_chunks += u64::from(peak > 0);
    }

    fn received(&mut self, message: &ServerMessage<'_>) {
        match message.message_type.as_ref() {
            "partial_transcript" | "committed_transcript" if message.text.trim().is_empty() => {
                self.empty_transcripts += 1;
            }
            "partial_transcript" => self.partials += 1,
            "committed_transcript" => self.commits += 1,
            "session_started" | "diarized_transcript" => {}
            _ => self.other_messages += 1,
        }
    }

    fn report(&self, label: &str) {
        crate::diagnostics::log(format_args!(
            "[xuan] STT {label}: sent {} chunks ({:.1}s audio), {} nonzero, peak {}/32768; received {} partials, {} commits, {} empty, {} malformed, {} other",
            self.chunks,
            self.chunks as f64 * 0.05,
            self.nonzero_chunks,
            self.peak,
            self.partials,
            self.commits,
            self.empty_transcripts,
            self.malformed,
            self.other_messages,
        ));
    }
}

/// One connection's lifetime.
async fn stream(
    mut ws: Socket,
    state: &mut Segmenter,
    audio: &mut mpsc::UnboundedReceiver<Chunk>,
    events: &Events,
    segments: &mpsc::UnboundedSender<Segment>,
    cancel: &CancellationToken,
) -> Ended {
    let mut scratch = Vec::with_capacity(size_of::<Chunk>());
    let drain = tokio::time::sleep(Duration::MAX);
    tokio::pin!(drain);
    let mut draining = false;
    let mut established = false;
    let dropped = |error: anyhow::Error, established| Ended::Dropped { error, established };
    let mut diagnostics = StreamDiagnostics::default();
    let mut diagnostic_tick = tokio::time::interval_at(
        Instant::now() + DIAGNOSTIC_INTERVAL,
        DIAGNOSTIC_INTERVAL,
    );
    diagnostic_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let ended = loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break Ended::Done,
            _ = &mut drain, if draining => break Ended::Done,
            _ = diagnostic_tick.tick() => {
                if diagnostics.partials == 0 && diagnostics.commits == 0 {
                    diagnostics.report("waiting for speech");
                }
            },
            frame = ws.next() => match frame {
                None => break if draining { Ended::Done } else { dropped(anyhow::anyhow!("connection closed"), established) },
                Some(Err(e)) => break dropped(e.into(), established),
                Some(Ok(Message::Text(text))) => {
                    let msg = match serde_json::from_str::<ServerMessage>(&text) {
                        Ok(msg) => msg,
                        Err(error) => {
                            diagnostics.malformed += 1;
                            if diagnostics.malformed == 1 {
                                crate::diagnostics::log(format_args!("[xuan] STT unreadable message: {:?} at line {}, column {}", error.classify(), error.line(), error.column()));
                            }
                            continue;
                        }
                    };
                    diagnostics.received(&msg);
                    established |= msg.message_type == "session_started";
                    dispatch(state.on_message(msg, &text, Instant::now()), events, segments);
                }
                Some(Ok(Message::Close(close))) => {
                    let reason = close.as_ref().map(|c| c.reason.to_string()).unwrap_or_default();
                    if draining {
                        break Ended::Done;
                    }
                    if fatal_close(&reason) {
                        break Ended::Fatal(anyhow::anyhow!("ElevenLabs closed the session: {reason}"));
                    }
                    break dropped(anyhow::anyhow!("ElevenLabs closed the session: {reason}"), established);
                }
                Some(Ok(_)) => {}
            },
            chunk = audio.recv(), if !draining => {
                let (msg, done) = match chunk {
                    Some(chunk) => (encode(&chunk, state.should_commit(Instant::now()), &mut scratch), false),
                    // Audio source ended: flush what was said, then wait briefly for the result.
                    None => (encode(&[0; _], true, &mut scratch), true),
                };
                if let Err(e) = ws.send(msg).await {
                    break dropped(e.into(), established);
                }
                if let Some(chunk) = chunk.as_ref() {
                    diagnostics.sent(chunk);
                }
                if done {
                    draining = true;
                    drain.as_mut().reset(Instant::now() + DRAIN_TIMEOUT);
                }
            },
        }
    };
    diagnostics.report("connection summary");
    let _ = ws.close(None).await;
    ended
}

#[derive(Deserialize)]
struct ServerMessage<'a> {
    #[serde(borrow)]
    message_type: Cow<'a, str>,
    #[serde(default, borrow)]
    text: Cow<'a, str>,
    #[serde(default)]
    segment_index: Option<u64>,
    #[serde(default)]
    words: Vec<Word>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct Word {
    speaker_id: Option<String>,
}

#[derive(Debug)]
enum Output {
    Event(Event),
    Segment(Segment),
}

/// Pure state machine over server messages and time, so it's testable without a network.
struct Segmenter {
    turn_gap: Duration,
    sentence_commit_after: Duration,
    max_segment: Option<Duration>,
    next_id: u64,
    /// When the in-progress sentence started; `None` between sentences.
    segment_start: Option<Instant>,
    /// When the last sentence ended, for telling a new turn from a short breath.
    last_commit: Option<Instant>,
    new_turn: bool,
    commit_requested: bool,
    partial: String,
    speaker: Option<Arc<str>>,
    /// Recent (server segment index, our id) pairs, to label speakers when diarization lands.
    recent: VecDeque<(u64, u64)>,
}

impl Segmenter {
    fn new(cfg: &SttConfig) -> Self {
        Self {
            turn_gap: cfg.turn_gap,
            sentence_commit_after: cfg.sentence_commit_after,
            max_segment: cfg.max_segment,
            next_id: 0,
            segment_start: None,
            last_commit: None,
            new_turn: true,
            commit_requested: false,
            partial: String::new(),
            speaker: None,
            recent: VecDeque::with_capacity(8),
        }
    }

    fn on_message(&mut self, msg: ServerMessage, raw: &str, now: Instant) -> Vec<Output> {
        let text = msg.text.trim();
        match &*msg.message_type {
            "session_started" => vec![Output::Event(Event::Status { running: true, detail: "listening".into() })],
            "partial_transcript" if !text.is_empty() && text != self.partial => {
                if self.segment_start.is_none() {
                    self.segment_start = Some(now);
                    self.new_turn = self.last_commit.is_none_or(|t| now - t >= self.turn_gap);
                }
                if let Some(s) = msg.words.iter().rev().find_map(|w| w.speaker_id.as_deref())
                    && self.speaker.as_deref() != Some(s)
                {
                    self.speaker = Some(s.into());
                }
                self.partial.clear();
                self.partial.push_str(text);
                vec![Output::Event(Event::Partial { text: text.into() })]
            }
            "committed_transcript" => self.on_commit(text, msg.segment_index, now),
            "diarized_transcript" => {
                let id = msg.segment_index.and_then(|i| self.recent.iter().find(|r| r.0 == i).map(|r| r.1));
                let speaker = msg.words.into_iter().find_map(|w| w.speaker_id);
                match (id, speaker) {
                    (Some(id), Some(s)) => vec![Output::Event(Event::Speaker { id, speaker: s.into() })],
                    _ => vec![],
                }
            }
            kind if kind.contains("error") || kind.contains("exceeded") => {
                let detail = msg.error.as_deref().unwrap_or(raw);
                vec![Output::Event(Event::Error { message: format!("ElevenLabs {kind}: {detail}").into() })]
            }
            _ => vec![],
        }
    }

    fn on_commit(&mut self, text: &str, segment_index: Option<u64>, now: Instant) -> Vec<Output> {
        let new_turn = self.new_turn;
        self.segment_start = None;
        self.commit_requested = false;
        self.partial.clear();
        let mut out = vec![Output::Event(Event::Partial { text: "".into() })];
        if text.is_empty() {
            return out;
        }
        self.last_commit = Some(now);
        self.new_turn = false;
        let id = self.next_id;
        self.next_id += 1;
        if let Some(index) = segment_index {
            if self.recent.len() == self.recent.capacity() {
                self.recent.pop_front();
            }
            self.recent.push_back((index, id));
        }
        let zh: Arc<str> = text.into();
        out.push(Output::Event(Event::Committed { id, zh: zh.clone() }));
        out.push(Output::Segment(Segment { id, zh, speaker: self.speaker.clone(), new_turn, committed_at: now }));
        out
    }

    /// The connection dropped mid-sentence: commit what was heard so far ourselves,
    /// so those words still get translated.
    fn connection_lost(&mut self, now: Instant) -> Vec<Output> {
        let heard = std::mem::take(&mut self.partial);
        self.on_commit(&heard, None, now)
    }

    /// Whether to ask the server to commit now, without waiting for a pause.
    /// Only during long non-stop speech: at a sentence end if there is one, or
    /// at `max_segment` as a last resort. Asks at most once per sentence.
    fn should_commit(&mut self, now: Instant) -> bool {
        let Some(start) = self.segment_start else { return false };
        if self.commit_requested {
            return false;
        }
        let elapsed = now - start;
        let at_sentence_end = self.partial.ends_with(SENTENCE_END);
        let commit = (elapsed >= self.sentence_commit_after && at_sentence_end)
            || self.max_segment.is_some_and(|max| elapsed >= max);
        self.commit_requested = commit;
        commit
    }
}

const CHUNK_HEAD: &str = r#"{"message_type":"input_audio_chunk","sample_rate":16000,"commit":"#;
const _: () = assert!(SAMPLE_RATE == 16_000, "CHUNK_HEAD hardcodes the sample rate");

/// Builds the `input_audio_chunk` JSON by hand: one allocation, no serializer.
fn encode(chunk: &Chunk, commit: bool, scratch: &mut Vec<u8>) -> Message {
    scratch.clear();
    scratch.extend(chunk.iter().flat_map(|s| s.to_le_bytes()));
    let mut json = String::with_capacity(CHUNK_HEAD.len() + 32 + scratch.len().div_ceil(3) * 4);
    json.push_str(CHUNK_HEAD);
    json.push_str(if commit { r#"true,"audio_base_64":""# } else { r#"false,"audio_base_64":""# });
    STANDARD.encode_string(&scratch, &mut json);
    json.push_str("\"}");
    Message::text(json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::CHUNK_SAMPLES;

    #[test]
    fn diagnostics_distinguish_silence_signal_and_transcripts() {
        let mut diagnostics = StreamDiagnostics::default();
        diagnostics.sent(&[0; CHUNK_SAMPLES]);
        let mut audio = [0; CHUNK_SAMPLES];
        audio[0] = i16::MIN;
        diagnostics.sent(&audio);
        for message in [
            r#"{"message_type":"partial_transcript","text":""}"#,
            r#"{"message_type":"partial_transcript","text":"你好"}"#,
            r#"{"message_type":"committed_transcript","text":"你好。"}"#,
        ] {
            diagnostics.received(&serde_json::from_str(message).unwrap());
        }
        assert_eq!(diagnostics.chunks, 2);
        assert_eq!(diagnostics.nonzero_chunks, 1);
        assert_eq!(diagnostics.peak, 32768);
        assert_eq!(diagnostics.empty_transcripts, 1);
        assert_eq!(diagnostics.partials, 1);
        assert_eq!(diagnostics.commits, 1);
    }

    fn cfg() -> SttConfig {
        SttConfig {
            engine: crate::config::Engine::ElevenLabs,
            endpoint: String::new(),
            api_base: String::new(),
            api_key: String::new(),
            model: String::new(),
            language: String::new(),
            diarize: true,
            vad_silence_secs: 0.4,
            turn_gap: Duration::from_secs(1),
            sentence_commit_after: Duration::from_secs(3),
            max_segment: Some(Duration::from_secs(20)),
        }
    }

    fn feed(s: &mut Segmenter, json: &str, now: Instant) -> Vec<Output> {
        s.on_message(serde_json::from_str(json).unwrap(), json, now)
    }

    fn segments(out: Vec<Output>) -> Vec<Segment> {
        out.into_iter().filter_map(|o| if let Output::Segment(s) = o { Some(s) } else { None }).collect()
    }

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn encoded_chunk_is_valid_json_with_the_audio() {
        let mut chunk = [0i16; CHUNK_SAMPLES];
        chunk[0] = 1234;
        chunk[CHUNK_SAMPLES - 1] = -1;
        let Message::Text(text) = encode(&chunk, true, &mut Vec::new()) else { panic!() };
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["message_type"], "input_audio_chunk");
        assert_eq!(v["commit"], true);
        assert_eq!(v["sample_rate"], 16000);
        let bytes = STANDARD.decode(v["audio_base_64"].as_str().unwrap()).unwrap();
        assert_eq!(bytes.len(), CHUNK_SAMPLES * 2);
        assert_eq!(i16::from_le_bytes([bytes[0], bytes[1]]), 1234);
        assert_eq!(i16::from_le_bytes([bytes[bytes.len() - 2], bytes[bytes.len() - 1]]), -1);
    }

    #[test]
    fn commit_produces_a_segment_and_turns_follow_pauses() {
        let t0 = Instant::now();
        let mut s = Segmenter::new(&cfg());
        feed(&mut s, r#"{"message_type":"partial_transcript","text":"你好"}"#, t0);
        let first = segments(feed(&mut s, r#"{"message_type":"committed_transcript","text":"你好。"}"#, t0 + ms(800)));
        assert_eq!(first.len(), 1);
        assert_eq!(&*first[0].zh, "你好。");
        assert!(first[0].new_turn, "the first sentence starts a turn");

        // A short breath (0.5 s) keeps the same turn.
        feed(&mut s, r#"{"message_type":"partial_transcript","text":"我是"}"#, t0 + ms(1300));
        let second = segments(feed(&mut s, r#"{"message_type":"committed_transcript","text":"我是小明。"}"#, t0 + ms(2000)));
        assert!(!second[0].new_turn);
        assert_eq!(second[0].id, 1);

        // A 1.5 s pause starts a new turn.
        feed(&mut s, r#"{"message_type":"partial_transcript","text":"真的吗"}"#, t0 + ms(3500));
        let third = segments(feed(&mut s, r#"{"message_type":"committed_transcript","text":"真的吗？"}"#, t0 + ms(4000)));
        assert!(third[0].new_turn);
    }

    #[test]
    fn empty_commits_are_ignored_and_dont_end_a_turn() {
        let t0 = Instant::now();
        let mut s = Segmenter::new(&cfg());
        feed(&mut s, r#"{"message_type":"committed_transcript","text":"好。"}"#, t0);
        assert!(segments(feed(&mut s, r#"{"message_type":"committed_transcript","text":"  "}"#, t0 + ms(500))).is_empty());
        assert_eq!(s.next_id, 1);
        assert_eq!(s.last_commit, Some(t0));
    }

    #[test]
    fn long_speech_commits_only_at_a_sentence_end() {
        let t0 = Instant::now();
        let mut s = Segmenter::new(&cfg());
        feed(&mut s, r#"{"message_type":"partial_transcript","text":"今天是我们最后一次"}"#, t0);
        assert!(!s.should_commit(t0 + ms(4000)), "mid-sentence: keep listening");
        feed(&mut s, r#"{"message_type":"partial_transcript","text":"今天是我们最后一次一起逛操场。"}"#, t0 + ms(4100));
        assert!(!s.should_commit(t0 + ms(2000)), "too short to cut early");
        assert!(s.should_commit(t0 + ms(4200)));
        assert!(!s.should_commit(t0 + ms(4250)), "asks only once per sentence");
    }

    #[test]
    fn max_segment_is_the_last_resort() {
        let t0 = Instant::now();
        let mut s = Segmenter::new(&cfg());
        feed(&mut s, r#"{"message_type":"partial_transcript","text":"然后然后然后"}"#, t0);
        assert!(!s.should_commit(t0 + ms(19_000)));
        assert!(s.should_commit(t0 + ms(20_000)));

        let mut unlimited = Segmenter::new(&SttConfig { max_segment: None, ..cfg() });
        feed(&mut unlimited, r#"{"message_type":"partial_transcript","text":"然后然后然后"}"#, t0);
        assert!(!unlimited.should_commit(t0 + Duration::from_secs(600)));
    }

    #[test]
    fn diarization_labels_the_matching_sentence() {
        let t0 = Instant::now();
        let mut s = Segmenter::new(&cfg());
        feed(&mut s, r#"{"message_type":"partial_transcript","text":"你好","words":[{"text":"你好","speaker_id":"speaker_1"}]}"#, t0);
        let seg = segments(feed(&mut s, r#"{"message_type":"committed_transcript","text":"你好。","segment_index":7}"#, t0));
        assert_eq!(seg[0].speaker.as_deref(), Some("speaker_1"));

        let out = feed(&mut s, r#"{"message_type":"diarized_transcript","segment_index":7,"text":"你好。","words":[{"text":"你好。","speaker_id":"speaker_0"}]}"#, t0);
        assert!(matches!(&out[..], [Output::Event(Event::Speaker { id: 0, speaker })] if &**speaker == "speaker_0"));
        assert!(feed(&mut s, r#"{"message_type":"diarized_transcript","segment_index":99,"words":[{"speaker_id":"speaker_0"}]}"#, t0).is_empty());
    }

    #[test]
    fn words_in_flight_survive_a_dropped_connection() {
        let t0 = Instant::now();
        let mut s = Segmenter::new(&cfg());
        feed(&mut s, r#"{"message_type":"partial_transcript","text":"我们马上就要离开"}"#, t0);
        let kept = segments(s.connection_lost(t0));
        assert_eq!(kept.len(), 1);
        assert_eq!(&*kept[0].zh, "我们马上就要离开");
        assert!(segments(s.connection_lost(t0)).is_empty(), "nothing heard, nothing to keep");
    }

    #[test]
    fn only_account_problems_stop_reconnecting() {
        assert!(fatal_close("auth_error"));
        assert!(fatal_close("quota_exceeded"));
        assert!(fatal_close("invalid_request"));
        assert!(!fatal_close("internal server error"));
        assert!(!fatal_close(""));
    }

    #[test]
    fn server_errors_become_error_events() {
        let mut s = Segmenter::new(&cfg());
        let out = feed(&mut s, r#"{"message_type":"quota_exceeded","error":"out of credits"}"#, Instant::now());
        assert!(matches!(&out[..], [Output::Event(Event::Error { message })] if message.contains("out of credits")));
    }
}
