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
        openrouter_provider: None,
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
            engine: xuan::config::Engine::ElevenLabs,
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

#[tokio::test]
async fn openrouter_sends_wav_and_replaces_preview_with_one_translation() {
    use axum::{Json, http::HeaderMap};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use serde_json::{Value, json};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicU32::new(0));
    let speech_calls = calls.clone();
    let final_started = Arc::new(tokio::sync::Notify::new());
    let speech = move |headers: HeaderMap, Json(body): Json<Value>| async move {
        assert_eq!(headers["authorization"], "Bearer test");
        assert_eq!(body["model"], "qwen/qwen3-asr-1.7b");
        assert_eq!(body["language"], "en");
        assert_eq!(body["input_audio"]["format"], "wav");
        let wav = STANDARD.decode(body["input_audio"]["data"].as_str().unwrap()).unwrap();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[24..28], &16000u32.to_le_bytes());
        assert_eq!(
            wav.len() - 44,
            u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize
        );
        let n = speech_calls.fetch_add(1, Ordering::SeqCst);
        // The final must start before this slow preview responds. The late
        // preview should still produce a draft while the final is processing.
        if n == 0 {
            final_started.notified().await;
        } else {
            final_started.notify_one();
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
        Json(json!({"text": if n == 0 { "Can you hear" } else { "Can you hear me?" }}))
    };
    let chat = |headers: HeaderMap, Json(body): Json<Value>| async move {
        assert_eq!(headers["authorization"], "Bearer test");
        assert_eq!(body["stream"], true);
        assert_eq!(body["max_completion_tokens"], 256);
        let msg = body["messages"][1]["content"].as_str().unwrap();
        let text = if msg.contains("unfinished") {
            "能听到"
        } else {
            assert_eq!(msg, "Translate:\nCan you hear me?");
            "能听到我吗？"
        };
        let sse = json!({"choices":[{"delta":{"content":text}}]});
        format!("data: {sse}\n\ndata: [DONE]\n\n")
    };
    let router = Router::new()
        .route("/audio/transcriptions", post(speech))
        .route("/chat/completions", post(chat));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut translator = llm("openrouter", base.clone());
    translator.max_tokens = Some(256);
    let mut cfg = config(vec![translator]).await;
    cfg.pair = LanguagePair::EnZh;
    cfg.drafts.enabled = true;
    cfg.stt.engine = xuan::config::Engine::OpenRouter;
    cfg.stt.language = "en".into();
    cfg.stt.model = "qwen/qwen3-asr-1.7b".into();
    cfg.stt.endpoint = format!("{base}/audio/transcriptions");
    let app = App::new(cfg).unwrap();
    let mut rx = app.events.subscribe();
    let path = wav(2);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[44..].fill(4);
    std::fs::write(&path, bytes).unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(7),
        session::run(&app, &Source::Wav(path.clone()), CancellationToken::new()),
    )
    .await;
    std::fs::remove_file(path).unwrap();
    result.unwrap().unwrap();
    let mut drafts = Vec::new();
    let mut commits = Vec::new();
    let mut translated = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            Event::Committed { id, zh } => commits.push((id, zh.to_string())),
            Event::Translated { id, en, provider, .. } => {
                assert_eq!(provider.as_ref(), "openrouter");
                translated.push((id, en.to_string()));
            }
            Event::Draft { text, .. } => drafts.push(text),
            Event::Health(h) => assert!(h.credits.is_none()),
            Event::Error { message } => panic!("{message}"),
            _ => {}
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(drafts.iter().any(|s| s.as_ref() == "能听到"));
    assert_eq!(drafts.last().unwrap().as_ref(), "");
    assert_eq!(commits, [(0, "Can you hear me?".into())]);
    assert_eq!(translated, [(0, "能听到我吗？".into())]);
}

#[tokio::test]
async fn openrouter_skips_declined_preview_and_recovers_from_temporary_final_402() {
    use axum::response::IntoResponse;
    use serde_json::json;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/audio/transcriptions", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicU32::new(0));
    let speech = |State(calls): State<Arc<AtomicU32>>| async move {
        match calls.fetch_add(1, Ordering::SeqCst) {
            0 => (StatusCode::PAYMENT_REQUIRED, "sensitive preview error").into_response(),
            1 => (
                StatusCode::PAYMENT_REQUIRED,
                [("retry-after", "0")],
                axum::Json(json!({"error":{"metadata":{"limit_source":"openrouter_in_flight_budget"}}})),
            )
                .into_response(),
            _ => axum::Json(json!({"text":"你好。"})).into_response(),
        }
    };
    let router = Router::new().route("/audio/transcriptions", post(speech)).with_state(calls.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (base, chats) = start_fake_llm(0, "").await;
    let mut cfg = config(vec![llm("openrouter", base)]).await;
    cfg.stt.engine = xuan::config::Engine::OpenRouter;
    cfg.stt.endpoint = endpoint;
    cfg.drafts.enabled = true;
    let app = App::new(cfg).unwrap();
    let mut rx = app.events.subscribe();
    // The second phrase should submit only its final after the 402.
    let path = wav(3);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[44..].fill(4);
    bytes[44 + 40000..44 + 56000].fill(0);
    std::fs::write(&path, bytes).unwrap();
    let result = session::run(&app, &Source::Wav(path.clone()), CancellationToken::new()).await;
    std::fs::remove_file(path).unwrap();
    result.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert_eq!(chats.load(Ordering::SeqCst), 2);
    let mut commits = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            Event::Committed { id, zh } => commits.push((id, zh.to_string())),
            Event::Error { message } => panic!("{message}"),
            _ => {}
        }
    }
    assert_eq!(commits, [(0, "你好。".into()), (1, "你好。".into())]);
}

#[tokio::test]
async fn openrouter_only_needs_its_own_key_and_reports_audio_credit_errors() {
    use std::process::Stdio;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let speech = |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<serde_json::Value>| async move {
        assert_eq!(headers["authorization"], "Bearer local-test-only");
        assert_eq!(body["language"], "zh");
        assert_eq!(body["model"], "qwen/qwen3-asr-1.7b");
        (StatusCode::PAYMENT_REQUIRED, "sensitive upstream error")
    };
    let router = Router::new().route("/audio/transcriptions", post(speech));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let path = wav(1);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[44..].fill(5);
    std::fs::write(&path, bytes).unwrap();
    // Use a separate process and blank legacy credentials so a real .env cannot mask errors.
    let result = tokio::process::Command::new(env!("CARGO_BIN_EXE_xuan"))
        .current_dir(std::env::temp_dir())
        .env("OPENROUTER_API_KEY", "local-test-only")
        .env("OPENROUTER_BASE_URL", &base)
        .env("XUAN_ENGINE", "openrouter")
        .env("LANGUAGE_PAIR", "zh-en")
        .env("ELEVENLABS_API_KEY", "")
        .env("TRANSLATE_PROVIDER", "not-configured")
        .arg("--file")
        .arg(&path)
        .stderr(Stdio::piped())
        .output()
        .await
        .unwrap();
    std::fs::remove_file(path).unwrap();
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(
        error.contains("OpenRouter speech 402") && error.contains("key limits") && !error.contains("$0.50"),
        "{error}"
    );
    assert!(!error.contains("sensitive upstream error") && !error.contains("local-test-only"));
}

#[tokio::test]
async fn cannot_switch_engines_while_listening() {
    use xuan::{config::Engine, session::Controller};
    let mut cfg = config(vec![llm("openrouter", "http://127.0.0.1:9".into())]).await;
    cfg.stt.engine = Engine::OpenRouter;
    cfg.stt.endpoint = "http://127.0.0.1:9/audio/transcriptions".into();
    let path = wav(1);
    let controller = Controller::new(Arc::new(App::new(cfg).unwrap()), Source::Wav(path.clone()));
    controller.start();
    assert!(
        controller
            .select(Engine::ElevenLabs)
            .unwrap_err()
            .to_string()
            .contains("Stop recording")
    );
    assert!(matches!(
        controller.engine(),
        Event::Engine {
            selected: Engine::OpenRouter,
            ..
        }
    ));
    controller.stop();
    tokio::time::timeout(Duration::from_secs(2), async {
        while controller.is_running() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    std::fs::remove_file(path).unwrap();
}

#[tokio::test]
async fn hybrid_uses_elevenlabs_and_openrouter_third_fallback() {
    use axum::{Json, http::HeaderMap, response::IntoResponse};
    use serde_json::{Value, json};

    let stt = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stt_url = format!("ws://{}/v1/speech-to-text/realtime", stt.local_addr().unwrap());
    tokio::spawn(async move {
        let (tcp, _) = stt.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_hdr_async(tcp, |req: &tokio_tungstenite::tungstenite::handshake::server::Request, response| {
            assert_eq!(req.headers()["xi-api-key"], "eleven-test");
            Ok(response)
        }).await.unwrap();
        ws.send(Message::text(r#"{"message_type":"session_started"}"#)).await.unwrap();
        let mut sent = false;
        while let Some(Ok(Message::Text(_))) = ws.next().await {
            if !sent {
                ws.send(Message::text(r#"{"message_type":"committed_transcript","text":"你好。"}"#)).await.unwrap();
                sent = true;
            }
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let received = calls.clone();
    let chat = move |headers: HeaderMap, Json(body): Json<Value>| {
        let received = received.clone();
        async move {
            assert_eq!(headers["authorization"], "Bearer router-test");
            let provider = body["provider"]["only"][0].as_str().unwrap_or("deepseek");
            received.lock().unwrap().push(provider.to_owned());
            if provider == "groq" {
                assert_eq!(body["provider"]["allow_fallbacks"], false);
                assert_eq!(body["model"], "meta-llama/llama-3.3-70b-instruct");
                assert!(body["reasoning_effort"].is_null());
                return (StatusCode::FORBIDDEN, "route unavailable").into_response();
            }
            if provider == "cerebras" {
                assert_eq!(body["provider"]["allow_fallbacks"], false);
                assert_eq!(body["model"], "qwen/qwen3.8-27b");
                assert_eq!(body["reasoning_effort"], "none");
                return (StatusCode::FORBIDDEN, "<html>security service blocked private-user-id</html>").into_response();
            }
            assert_eq!(provider, "deepseek");
            assert_eq!(body["model"], "deepseek/deepseek-v4.1-flash-1214");
            assert_eq!(body["reasoning_effort"], "none");
            format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[{"delta":{"content":"Hello."}}]})).into_response()
        }
    };
    let router = Router::new().route("/chat/completions", post(chat));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let path = wav(1);
    let output = tokio::time::timeout(Duration::from_secs(15),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_xuan"))
            .current_dir(std::env::temp_dir())
            .env("XUAN_ENGINE", "hybrid")
            .env("LANGUAGE_PAIR", "zh-en")
            .env("ELEVENLABS_API_KEY", "eleven-test")
            .env("ELEVENLABS_STT_URL", stt_url)
            .env("ELEVENLABS_API_URL", "http://127.0.0.1:9")
            .env("OPENROUTER_API_KEY", "router-test")
            .env("OPENROUTER_BASE_URL", base)
            .env_remove("OPENROUTER_MODEL_NAME")
            .env("TRANSLATE_PROVIDER", "not-configured")
            .env("LIVE_DRAFTS", "false")
            .arg("--file").arg(&path)
            .output()
    ).await;
    std::fs::remove_file(path).unwrap();
    let output = output.unwrap().unwrap();
    assert!(output.status.success(), "{:?}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(*calls.lock().unwrap(), ["groq", "cerebras", "deepseek"]);
    assert!(String::from_utf8_lossy(&output.stdout).contains("Hello."));
}
