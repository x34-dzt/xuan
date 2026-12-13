//! End-to-end session against local fake servers that misbehave on purpose:
//! the fake ElevenLabs drops the connection mid-sentence, the fake Groq rate-limits.
//! Every sentence must still come out translated, in order, with nothing lost.

use axum::{Router, body::Body, extract::State, http::StatusCode, response::Response, routing::post};
use futures_util::{SinkExt, StreamExt};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use xuan::config::{Config, ContextConfig, DraftConfig, LanguagePair, LlmConfig, SttConfig};
use xuan::event::Event;
use xuan::session::{self, App, Source};

/// Every 10 audio chunks (0.5 s) the fake transcribes one sentence: a partial halfway,
/// then a commit. The first connection dies right after the partial of its third sentence.
async fn fake_elevenlabs(listener: TcpListener) {
    let connections = Arc::new(AtomicU32::new(0));
    let sentences = Arc::new(AtomicU32::new(0));
    loop {
        let Ok((tcp, _)) = listener.accept().await else { return };
        let conn = connections.fetch_add(1, Ordering::SeqCst);
        let sentences = sentences.clone();
        tokio::spawn(async move {
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.send(Message::text(r#"{"message_type":"session_started"}"#)).await.unwrap();
            let mut chunks = 0u32;
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(text) = msg else { continue };
                assert!(text.contains(r#""message_type":"input_audio_chunk""#));
                chunks += 1;
                let n = sentences.load(Ordering::SeqCst);
                if chunks % 10 == 5 {
                    let partial = format!(r#"{{"message_type":"partial_transcript","text":"第{n}句话"}}"#);
                    ws.send(Message::text(partial)).await.unwrap();
                    if conn == 0 && chunks == 25 {
                        sentences.fetch_add(1, Ordering::SeqCst);
                        return; // Drop without a close frame, mid-sentence.
                    }
                } else if chunks.is_multiple_of(10) {
                    sentences.fetch_add(1, Ordering::SeqCst);
                    let commit = format!(r#"{{"message_type":"committed_transcript","text":"第{n}句话。"}}"#);
                    ws.send(Message::text(commit)).await.unwrap();
                }
            }
        });
    }
}

#[derive(Clone)]
struct FakeLlm {
    calls: Arc<AtomicU32>,
    /// The first this-many requests get a 429.
    rate_limited: u32,
    retry_after: &'static str,
}

/// Echoes the sentence back as "EN(...)", streamed in two pieces, after the configured 429s.
async fn fake_llm(State(fake): State<FakeLlm>, body: String) -> Response {
    if fake.calls.fetch_add(1, Ordering::SeqCst) < fake.rate_limited {
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header("retry-after", fake.retry_after)
            .body(Body::from(r#"{"error":{"message":"rate limited"}}"#))
            .unwrap();
    }
    let req: serde_json::Value = serde_json::from_str(&body).unwrap();
    let user = req["messages"][1]["content"].as_str().unwrap();
    let line = user.rsplit('\n').next().unwrap();
    let sse = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"EN(\"}}}}]}}\n\n\
         data: {{\"choices\":[{{\"delta\":{{\"content\":\"{line})\"}}}}]}}\n\n\
         data: {{\"choices\":[],\"x_groq\":{{\"usage\":{{\"prompt_tokens\":100,\"completion_tokens\":5}}}}}}\n\n\
         data: [DONE]\n\n"
    );
    Response::builder().header("content-type", "text/event-stream").body(Body::from(sse)).unwrap()
}

async fn start_fake_llm(rate_limited: u32, retry_after: &'static str) -> (String, Arc<AtomicU32>) {
    let calls = Arc::new(AtomicU32::new(0));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let fake = FakeLlm { calls: calls.clone(), rate_limited, retry_after };
    let router = Router::new().route("/chat/completions", post(fake_llm)).with_state(fake);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (format!("http://{addr}"), calls)
}

fn llm(provider: &str, base_url: String) -> LlmConfig {
    LlmConfig {
        provider: provider.into(),
        base_url,
        api_key: "test".into(),
        model: "test".into(),
        reasoning_effort: Some("none".into()),
        include_reasoning: None,
        max_tokens: None,
    }
}

async fn config(translators: Vec<LlmConfig>) -> Config {
    let stt = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stt_addr = stt.local_addr().unwrap();
    tokio::spawn(fake_elevenlabs(stt));
    Config {
        port: 0,
        pair: LanguagePair::ZhEn,
        stt: SttConfig {
            endpoint: format!("ws://{stt_addr}/v1/speech-to-text/realtime"),
            api_base: "http://127.0.0.1:9".into(),
            api_key: "test".into(),
            model: "scribe_v3_live".into(),
            language: "zh".into(),
            diarize: false,
            vad_silence_secs: 0.4,
            turn_gap: Duration::from_secs(1),
            sentence_commit_after: Duration::from_secs(8),
            max_segment: None,
        },
        translators,
        draft_provider: None,
        context: ContextConfig { lines: 4, reset_after: Duration::from_secs(30) },
        drafts: DraftConfig { enabled: false, min_new_chars: 4, interval: Duration::from_millis(350) },
    }
}

fn wav(seconds: u32) -> std::path::PathBuf {
    let samples = 16_000 * seconds;
    let mut b = Vec::with_capacity(44 + samples as usize * 2);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + samples * 2).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&[1, 0, 1, 0]);
    b.extend_from_slice(&16_000u32.to_le_bytes());
    b.extend_from_slice(&32_000u32.to_le_bytes());
    b.extend_from_slice(&[2, 0, 16, 0]);
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(samples * 2).to_le_bytes());
    b.resize(44 + samples as usize * 2, 0);
    let path = std::env::temp_dir().join(format!("xuan-pipeline-{}-{}.wav", std::process::id(), rand_suffix()));
    std::fs::write(&path, b).unwrap();
    path
}

/// Tests run in parallel; each needs its own file.
fn rand_suffix() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::SeqCst)
}

struct Outcome {
    committed: Vec<(u64, String)>,
    /// (id, English, prompt tokens, provider)
    translated: Vec<(u64, String, u32, String)>,
    errors: Vec<String>,
}

async fn run_session(config: Config) -> Outcome {
    let app = App::new(config).unwrap();
    let mut events = app.events.subscribe();
    let path = wav(4);
    session::run(&app, &Source::Wav(path.clone()), CancellationToken::new()).await.unwrap();
    std::fs::remove_file(path).unwrap();

    let mut out = Outcome { committed: Vec::new(), translated: Vec::new(), errors: Vec::new() };
    while let Ok(event) = events.try_recv() {
        match event {
            Event::Committed { id, zh } => out.committed.push((id, zh.to_string())),
            Event::Translated { id, en, prompt_tokens, provider, .. } => {
                out.translated.push((id, en.to_string(), prompt_tokens, provider.to_string()))
            }
            Event::Error { message } => out.errors.push(message.to_string()),
            _ => {}
        }
    }
    out.translated.sort_by_key(|t| t.0);
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn survives_a_dropped_connection_and_rate_limits() {
    let (url, calls) = start_fake_llm(2, "0.05").await;
    let Outcome { committed, translated, errors } = run_session(config(vec![llm("only", url)]).await).await;

    let zh: Vec<&str> = committed.iter().map(|(_, z)| z.as_str()).collect();
    assert!(zh.contains(&"第2句话"), "words heard before the drop are kept: {zh:?}");
    assert!(zh.len() >= 6, "sentences keep coming after reconnecting: {zh:?}");
    assert!(errors.iter().any(|e| e.contains("reconnecting")), "the drop is reported: {errors:?}");
    assert!(!errors.iter().any(|e| e.contains("translation failed")), "429s are retried, not lost: {errors:?}");

    assert_eq!(translated.len(), committed.len(), "every sentence gets a translation");
    for ((id, zh), (tid, en, tokens, _)) in committed.iter().zip(&translated) {
        assert_eq!(id, tid);
        assert_eq!(en, &format!("EN({zh})"));
        assert_eq!(*tokens, 100);
    }
    assert_eq!(calls.load(Ordering::SeqCst) as usize, committed.len() + 2, "two 429s, then one call per sentence");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rate_limited_primary_hands_every_line_to_the_fallback() {
    // The primary is over its limit and says so for a minute, like a daily cap would.
    let (primary_url, primary_calls) = start_fake_llm(u32::MAX, "60").await;
    let (fallback_url, fallback_calls) = start_fake_llm(0, "0").await;
    let translators = vec![llm("primary", primary_url), llm("fallback", fallback_url)];
    let Outcome { committed, translated, errors } = run_session(config(translators).await).await;

    assert!(!errors.iter().any(|e| e.contains("translation failed")), "{errors:?}");
    assert_eq!(translated.len(), committed.len());
    assert!(translated.iter().all(|(_, en, _, provider)| provider == "fallback" && en.starts_with("EN(")), "{translated:?}");
    assert_eq!(primary_calls.load(Ordering::SeqCst), 1, "asked once, then skipped while cooling down");
    assert_eq!(fallback_calls.load(Ordering::SeqCst) as usize, committed.len());
}
