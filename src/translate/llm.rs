//! One OpenAI-compatible chat provider (Groq, Cerebras, ...): streaming requests,
//! retries, and the provider's health. Choosing between providers is `router`'s job.

use crate::config::LlmConfig;
use anyhow::{Result, anyhow, bail};
use futures_util::StreamExt;
use reqwest::{StatusCode, header::RETRY_AFTER};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    sync::{
        Mutex,
        atomic::{AtomicU16, Ordering},
    },
    time::{Duration, Instant},
};

/// Longest wait between retries, even if the provider asks for more.
const MAX_BACKOFF: Duration = Duration::from_secs(4);
/// Cooldown after a 429 that didn't say how long to wait.
const DEFAULT_COOLDOWN: Duration = Duration::from_secs(2);

pub struct Llm {
    pub(super) http: reqwest::Client,
    url: String,
    cfg: LlmConfig,
    /// Until when the provider told us to slow down (its last 429's `retry-after`;
    /// hours for a daily limit).
    cooldown_until: Mutex<Option<Instant>>,
    /// Bad key or out of credit: no point asking again this session.
    disabled_status: AtomicU16,
    /// Daily quota as of the last response's rate-limit headers.
    quota: Mutex<DailyQuota>,
}

/// What's left of a provider's daily allowance, from its `x-ratelimit-*` headers.
/// Cerebras sends explicit `-day` headers; Groq's plain `requests` ones are per day.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct DailyQuota {
    pub requests_left: Option<u64>,
    pub requests_limit: Option<u64>,
    pub tokens_left: Option<u64>,
    pub tokens_limit: Option<u64>,
}

impl DailyQuota {
    fn from_headers(headers: &reqwest::header::HeaderMap) -> Self {
        let num = |name: &str| headers.get(name)?.to_str().ok()?.parse::<u64>().ok();
        let either = |a: &str, b: &str| num(a).or_else(|| num(b));
        Self {
            requests_left: either("x-ratelimit-remaining-requests-day", "x-ratelimit-remaining-requests"),
            requests_limit: either("x-ratelimit-limit-requests-day", "x-ratelimit-limit-requests"),
            tokens_left: num("x-ratelimit-remaining-tokens-day"),
            tokens_limit: num("x-ratelimit-limit-tokens-day"),
        }
    }
}

/// A provider's state, for the status bar.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ProviderHealth {
    pub name: String,
    /// Seconds until a rate limit lifts; 0 if not limited.
    pub cooldown_secs: u32,
    /// Switched off after an auth or credit failure.
    pub disabled: bool,
    pub disabled_status: Option<u16>,
    pub quota: DailyQuota,
}

/// Tokens billed for one request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: u32,
    #[serde(default)]
    pub completion_tokens: u32,
}

#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    messages: [Message<'a>; 2],
    temperature: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    include_reasoning: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_completion_tokens: Option<u32>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<ProviderRoute<'a>>,
}

#[derive(Serialize)]
struct ProviderRoute<'a> {
    only: [&'a str; 1],
    allow_fallbacks: bool,
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'static str,
    content: &'a str,
}

#[derive(Deserialize)]
struct StreamChunk<'a> {
    #[serde(default, borrow)]
    choices: Vec<Choice<'a>>,
    #[serde(default)]
    error: Option<serde_json::Value>,
    /// OpenAI-style usage, on the last chunk.
    #[serde(default)]
    usage: Option<Usage>,
    /// Groq's own copy of the usage, on the last chunk.
    #[serde(default)]
    x_groq: Option<XGroq>,
}

#[derive(Deserialize)]
struct XGroq {
    #[serde(default)]
    usage: Option<Usage>,
}

#[derive(Deserialize)]
struct Choice<'a> {
    #[serde(borrow)]
    delta: Delta<'a>,
}

#[derive(Deserialize)]
struct Delta<'a> {
    #[serde(default, borrow)]
    content: Option<Cow<'a, str>>,
}

impl Llm {
    pub fn new(cfg: LlmConfig) -> Result<Self> {
        let mut builder = reqwest::Client::builder();
        if cfg.provider.starts_with("openrouter") {
            builder = builder.timeout(Duration::from_secs(15));
        }
        let http = builder
            .tcp_nodelay(true)
            .pool_idle_timeout(None)
            .http2_keep_alive_interval(Duration::from_secs(15))
            .http2_keep_alive_while_idle(true)
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        let url = format!("{}/chat/completions", cfg.base_url.trim_end_matches('/'));
        Ok(Self {
            http,
            url,
            cfg,
            cooldown_until: Mutex::new(None),
            disabled_status: AtomicU16::new(0),
            quota: Mutex::new(DailyQuota::default()),
        })
    }

    pub fn name(&self) -> &str {
        &self.cfg.provider
    }

    pub fn health(&self) -> ProviderHealth {
        let cooldown = self.cooldown_until.lock().unwrap().map_or(Duration::ZERO, |t| t.saturating_duration_since(Instant::now()));
        let disabled_status = self.disabled_status.load(Ordering::Relaxed);
        ProviderHealth {
            name: self.cfg.provider.clone(),
            cooldown_secs: cooldown.as_secs_f32().ceil() as u32,
            disabled: disabled_status != 0,
            disabled_status: (disabled_status != 0).then_some(disabled_status),
            quota: *self.quota.lock().unwrap(),
        }
    }

    /// False while rate-limited or after an auth/credit failure.
    pub fn available(&self) -> bool {
        self.disabled_status.load(Ordering::Relaxed) == 0
            && self.cooldown_until.lock().unwrap().is_none_or(|t| Instant::now() >= t)
    }

    pub fn reset_session(&self) {
        self.disabled_status.store(0, Ordering::Relaxed);
    }

    /// Opens the TLS connection ahead of time so the first sentence doesn't pay for the handshake.
    pub async fn warm_up(&self) {
        let _ = self
            .http
            .get(format!("{}/models", self.cfg.base_url.trim_end_matches('/')))
            .bearer_auth(&self.cfg.api_key)
            .send()
            .await;
    }

    /// Streams a completion of `system` + `user`, calling `on_delta` for every piece of
    /// text. Tries up to `attempts` times, only before any text arrives (so a retry can
    /// never duplicate words). Returns the tokens billed.
    pub async fn complete(&self, system: &str, user: &str, attempts: u32, mut on_delta: impl FnMut(&str)) -> Result<Usage> {
        let body = Request {
            model: &self.cfg.model,
            messages: [
                Message { role: "system", content: system },
                Message { role: "user", content: user },
            ],
            temperature: 0,
            reasoning_effort: self.cfg.reasoning_effort.as_deref(),
            include_reasoning: self.cfg.include_reasoning,
            max_completion_tokens: self.cfg.max_tokens,
            stream: true,
            provider: self.cfg.openrouter_provider.as_deref().map(|provider| ProviderRoute { only: [provider], allow_fallbacks: false }),
        };
        let resp = self.send_with_retries(&body, attempts).await?;

        // Server-sent events: one `data: {json}` per line. Bytes are buffered until a full
        // line arrives, so multi-byte characters split across packets decode correctly.
        let mut stream = resp.bytes_stream();
        let mut buf = Vec::with_capacity(4096);
        let mut usage = Usage::default();
        while let Some(bytes) = stream.next().await {
            buf.extend_from_slice(&bytes?);
            let mut start = 0;
            while let Some(end) = buf[start..].iter().position(|&b| b == b'\n') {
                if let Some(u) = handle_line(&buf[start..start + end], &mut on_delta)? {
                    usage = u;
                }
                start += end + 1;
            }
            buf.drain(..start);
        }
        Ok(usage)
    }

    /// Sends the request, retrying rate limits, server errors and failed connections
    /// with a short backoff (the provider's `retry-after` when it gives one).
    async fn send_with_retries(&self, body: &Request<'_>, attempts: u32) -> Result<reqwest::Response> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let result = self.http.post(&self.url).bearer_auth(&self.cfg.api_key).json(body).send().await;
            let (retry_after, error) = match result {
                Ok(resp) if resp.status().is_success() => {
                    let quota = DailyQuota::from_headers(resp.headers());
                    if quota != DailyQuota::default() {
                        *self.quota.lock().unwrap() = quota;
                    }
                    return Ok(resp);
                }
                Ok(resp) => {
                    let status = resp.status();
                    let retry_after = resp
                        .headers()
                        .get(RETRY_AFTER)
                        .and_then(|v| v.to_str().ok()?.parse::<f32>().ok())
                        .map(Duration::from_secs_f32);
                    let raw = resp.text().await.unwrap_or_default();
                    let error = anyhow!("{status}: {}", safe_provider_error(&raw, Some(status)));
                    if status == StatusCode::TOO_MANY_REQUESTS {
                        let wait = retry_after.unwrap_or(DEFAULT_COOLDOWN);
                        *self.cooldown_until.lock().unwrap() = Some(Instant::now() + wait);
                    }
                    if account_problem(status) {
                        self.disabled_status.store(status.as_u16(), Ordering::Relaxed);
                    }
                    if !retryable(status) {
                        return Err(error);
                    }
                    (retry_after, error)
                }
                Err(e) if e.is_connect() || e.is_timeout() || e.is_request() => (None, e.into()),
                Err(e) => return Err(e.into()),
            };
            if attempt >= attempts {
                return Err(error.context(format!("gave up after {attempts} attempts")));
            }
            let backoff = retry_after.unwrap_or(Duration::from_millis(100 << attempt.min(5))).min(MAX_BACKOFF);
            tokio::time::sleep(backoff).await;
        }
    }
}

fn retryable(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

/// Bad key (401), out of credit (402), no access (403): retrying can't fix these.
fn account_problem(status: StatusCode) -> bool {
    matches!(status.as_u16(), 401..=403)
}

/// Upstream errors can contain HTML, user IDs, prompts or credentials.
fn safe_provider_error(raw: &str, status: Option<StatusCode>) -> String {
    let value: serde_json::Value = serde_json::from_str(raw).unwrap_or_default();
    let error = value.get("error").unwrap_or(&value);
    let code = error["code"].as_u64().filter(|code| (400..=599).contains(code));
    let effective = status.map(|status| u64::from(status.as_u16())).or(code);
    let lower = raw.to_ascii_lowercase();
    let reason = if lower.contains("security service") || lower.contains("cloudflare") || lower.contains("access denied") {
        "upstream security or access restriction"
    } else {
        match effective {
            Some(401) => "authentication rejected",
            Some(402) => "payment or spending limit",
            Some(403) => "access forbidden",
            Some(429) => "rate limited",
            Some(500..=599) => "upstream service error",
            _ if lower.contains("rate limit") => "rate limited",
            _ => "provider request failed",
        }
    };
    if status.is_none() && let Some(code) = effective {
        return format!("HTTP {code}: {reason}");
    }
    reason.into()
}

/// Handles one SSE line; returns the usage if this line carried it.
fn handle_line(line: &[u8], on_delta: &mut impl FnMut(&str)) -> Result<Option<Usage>> {
    let Some(data) = line.strip_prefix(b"data:") else { return Ok(None) };
    let data = data.trim_ascii();
    if data == b"[DONE]" {
        return Ok(None);
    }
    let chunk: StreamChunk = serde_json::from_slice(data)?;
    if let Some(err) = chunk.error {
        bail!("{}", safe_provider_error(&err.to_string(), None));
    }
    for content in chunk.choices.into_iter().filter_map(|c| c.delta.content) {
        if !content.is_empty() {
            on_delta(&content);
        }
    }
    Ok(chunk.x_groq.and_then(|x| x.usage).or(chunk.usage))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(lines: &[&[u8]]) -> Result<String> {
        let mut out = String::new();
        for line in lines {
            handle_line(line, &mut |d| out.push_str(d))?;
        }
        Ok(out)
    }

    #[test]
    fn reads_content_and_skips_everything_else() {
        let out = collect(&[
            b"",
            b": keep-alive",
            br#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#,
            br#"data: {"choices":[{"delta":{"content":"Fuck, "}}]}"#,
            br#"data: {"choices":[{"delta":{"content":"I'm finally free."}}]}"#,
            br#"data: {"choices":[{"delta":{}}],"x_groq":{"usage":{}}}"#,
            b"data: [DONE]",
        ])
        .unwrap();
        assert_eq!(out, "Fuck, I'm finally free.");
    }

    #[test]
    fn usage_comes_from_the_last_chunk() {
        let mut sink = |_: &str| {};
        let line = br#"data: {"choices":[],"x_groq":{"usage":{"prompt_tokens":812,"completion_tokens":23,"total_tokens":835}}}"#;
        assert_eq!(handle_line(line, &mut sink).unwrap(), Some(Usage { prompt_tokens: 812, completion_tokens: 23 }));
        let openai = br#"data: {"choices":[],"usage":{"prompt_tokens":5,"completion_tokens":6}}"#;
        assert_eq!(handle_line(openai, &mut sink).unwrap(), Some(Usage { prompt_tokens: 5, completion_tokens: 6 }));
        assert_eq!(handle_line(b"data: [DONE]", &mut sink).unwrap(), None);
    }

    #[test]
    fn only_rate_limits_and_server_errors_are_retried() {
        assert!(retryable(StatusCode::TOO_MANY_REQUESTS));
        assert!(retryable(StatusCode::SERVICE_UNAVAILABLE));
        assert!(!retryable(StatusCode::BAD_REQUEST));
        assert!(!retryable(StatusCode::UNAUTHORIZED));
    }

    #[test]
    fn daily_quota_reads_both_header_styles() {
        use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
        let headers = |pairs: &[(&'static str, &'static str)]| {
            pairs.iter().map(|(k, v)| (HeaderName::from_static(k), HeaderValue::from_static(v))).collect::<HeaderMap>()
        };
        let cerebras = DailyQuota::from_headers(&headers(&[
            ("x-ratelimit-remaining-requests-day", "647999"),
            ("x-ratelimit-limit-requests-day", "648000"),
            ("x-ratelimit-remaining-tokens-day", "215983598"),
            ("x-ratelimit-limit-tokens-day", "216000000"),
            ("x-ratelimit-remaining-requests-minute", "449"),
        ]));
        assert_eq!(cerebras.requests_left, Some(647_999));
        assert_eq!(cerebras.tokens_limit, Some(216_000_000));

        let groq = DailyQuota::from_headers(&headers(&[
            ("x-ratelimit-remaining-requests", "980"),
            ("x-ratelimit-limit-requests", "1000"),
            ("x-ratelimit-remaining-tokens", "5800"),
        ]));
        assert_eq!((groq.requests_left, groq.requests_limit), (Some(980), Some(1000)));
        assert_eq!(groq.tokens_left, None, "Groq's plain token header is per minute, not per day");
    }

    #[test]
    fn account_problems_switch_a_provider_off() {
        assert!(account_problem(StatusCode::UNAUTHORIZED));
        assert!(account_problem(StatusCode::PAYMENT_REQUIRED));
        assert!(account_problem(StatusCode::FORBIDDEN));
        assert!(!account_problem(StatusCode::TOO_MANY_REQUESTS));
    }

    #[test]
    fn upstream_security_error_never_exposes_the_raw_body() {
        let body = r#"{"error":{"code":403,"message":"website is using a security service","metadata":{"raw":"private-user-id"}}}"#;
        let message = safe_provider_error(body, Some(StatusCode::FORBIDDEN));
        assert_eq!(message, "upstream security or access restriction");
        assert!(!message.contains("private-user-id"));
        assert_eq!(safe_provider_error(body, None), "HTTP 403: upstream security or access restriction");
    }

    #[test]
    fn stream_errors_surface() {
        let err = collect(&[br#"data: {"error":{"message":"rate limited"}}"#]).unwrap_err();
        assert!(err.to_string().contains("rate limited"));
    }

    #[test]
    fn character_split_across_packets_survives() {
        // "你" is 3 bytes in UTF-8. Split it across two packets the way TCP might.
        let line = r#"data: {"choices":[{"delta":{"content":"你好"}}]}"#.as_bytes();
        let cut = line.windows(3).position(|w| w == "你".as_bytes()).unwrap() + 1;
        let mut buf = Vec::new();
        let mut out = String::new();
        for packet in [&line[..cut], &line[cut..], b"\n"] {
            buf.extend_from_slice(packet);
            let mut start = 0;
            while let Some(end) = buf[start..].iter().position(|&b| b == b'\n') {
                handle_line(&buf[start..start + end], &mut |d| out.push_str(d)).unwrap();
                start += end + 1;
            }
            buf.drain(..start);
        }
        assert_eq!(out, "你好");
    }
}
