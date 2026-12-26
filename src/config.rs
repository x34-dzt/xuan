use anyhow::{Context, Result};
use std::{env, str::FromStr, time::Duration};

/// Every timing below is a default you can override in `.env`; none caps how long
/// you can listen or how much gets translated.
pub struct Config {
    pub port: u16,
    /// Which way to translate: `LANGUAGE_PAIR=zh-en` (default) or `en-zh`.
    pub pair: LanguagePair,
    pub stt: SttConfig,
    /// Translation providers in order of preference (primary first).
    pub translators: Vec<LlmConfig>,
    /// Provider for live drafts; `None` means the last of `translators`.
    pub draft_provider: Option<String>,
    pub context: ContextConfig,
    pub drafts: DraftConfig,
}

/// A complete speech and translation route. Never mix credentials across engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    ElevenLabs,
    OpenRouter,
    Hybrid,
}

impl Engine {
    pub const ALL: [Self; 3] = [Self::OpenRouter, Self::Hybrid, Self::ElevenLabs];

    pub fn uses_elevenlabs(self) -> bool {
        self != Self::OpenRouter
    }

    pub fn uses_openrouter_translation(self) -> bool {
        self != Self::ElevenLabs
    }
}

pub struct SttConfig {
    pub engine: Engine,
    pub endpoint: String,
    /// REST API base, for the credit balance.
    pub api_base: String,
    pub api_key: String,
    pub model: String,
    pub language: String,
    pub diarize: bool,
    /// Pause that ends a sentence (server-side voice detection).
    pub vad_silence_secs: f32,
    /// Pause that ends a turn: what's said after it is treated as a new turn.
    pub turn_gap: Duration,
    /// During non-stop speech, once a sentence is this long, commit it at the
    /// next sentence-ending punctuation so subtitles keep flowing.
    pub sentence_commit_after: Duration,
    /// Last resort for speech with no punctuation and no pauses at all. `0` turns it off.
    pub max_segment: Option<Duration>,
}

/// Translation direction. Picks the speech language, the prompts, and sensible defaults.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanguagePair {
    /// Chinese speech → English subtitles.
    ZhEn,
    /// English speech → Simplified Chinese subtitles.
    EnZh,
}

impl LanguagePair {
    /// Language code ElevenLabs listens for.
    pub fn source_code(self) -> &'static str {
        match self {
            Self::ZhEn => "zh",
            Self::EnZh => "en",
        }
    }

    /// New characters worth a fresh draft: Chinese packs a word into one or two
    /// characters, English needs a dozen letters for the same progress.
    fn draft_min_new_chars(self) -> usize {
        match self {
            Self::ZhEn => 4,
            Self::EnZh => 12,
        }
    }
}

impl std::str::FromStr for LanguagePair {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "zh-en" => Ok(Self::ZhEn),
            "en-zh" => Ok(Self::EnZh),
            other => anyhow::bail!("LANGUAGE_PAIR must be zh-en or en-zh, not {other}"),
        }
    }
}

/// The translation model: any OpenAI-compatible chat API (Groq, Cerebras, ...).
pub struct LlmConfig {
    /// Provider name, for messages.
    pub provider: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    /// `None` leaves it out of the request (the model's default).
    pub reasoning_effort: Option<String>,
    /// Groq-only switch to keep reasoning text out of the stream; others reject it.
    pub include_reasoning: Option<bool>,
    /// `None` sends no limit, so every model uses its own maximum output.
    pub max_tokens: Option<u32>,
    /// Optional provider pin for OpenRouter; fallback stays inside Xuan.
    pub openrouter_provider: Option<String>,
}

impl LlmConfig {
    /// Settings for one provider, from
    /// `<PROVIDER>_API_KEY`, `<PROVIDER>_MODEL_NAME`, `<PROVIDER>_REASONING_EFFORT`,
    /// `<PROVIDER>_MAX_TOKENS` and, for unknown providers, `<PROVIDER>_BASE_URL`.
    fn from_env(provider: &str) -> Result<Self> {
        let provider = provider.trim().to_ascii_lowercase();
        let prefix = provider.to_ascii_uppercase();
        let var = |name: &str| format!("{prefix}_{name}");
        let (default_url, include_reasoning) = match provider.as_str() {
            "groq" => (Some("https://api.groq.com/openai/v1"), Some(false)),
            "cerebras" => (Some("https://api.cerebras.ai/v1"), None),
            _ => (None, None),
        };
        let base_url = match (env::var(var("BASE_URL")), default_url) {
            (Ok(url), _) => url,
            (Err(_), Some(url)) => url.to_owned(),
            (Err(_), None) => required(&var("BASE_URL"))?,
        };
        Ok(Self {
            base_url,
            api_key: required(&var("API_KEY"))?,
            model: required(&var("MODEL_NAME"))?,
            reasoning_effort: env::var(var("REASONING_EFFORT")).ok().filter(|v| !v.is_empty()),
            include_reasoning,
            max_tokens: env::var(var("MAX_TOKENS"))
                .ok()
                .map(|v| v.parse())
                .transpose()
                .with_context(|| format!("invalid {}", var("MAX_TOKENS")))?,
            provider,
            openrouter_provider: None,
        })
    }
}

/// Live drafts: translate the sentence while it's still being spoken.
pub struct DraftConfig {
    pub enabled: bool,
    /// Wait for at least this many new characters before asking again.
    pub min_new_chars: usize,
    /// And at least this long since the last draft request started.
    pub interval: Duration,
}

pub struct ContextConfig {
    /// How many earlier sentences go along with each translation.
    pub lines: usize,
    /// Silence long enough to assume a new scene and start context fresh.
    pub reset_after: Duration,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let engine = match env::var("XUAN_ENGINE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "openrouter" => Engine::OpenRouter,
            "elevenlabs" => Engine::ElevenLabs,
            "hybrid" => Engine::Hybrid,
            "" if required("OPENROUTER_API_KEY").is_ok() => Engine::OpenRouter,
            "" => Engine::ElevenLabs,
            _ => anyhow::bail!("XUAN_ENGINE must be openrouter, hybrid or elevenlabs"),
        };
        Self::for_engine(engine)
    }

    pub fn for_engine(engine: Engine) -> Result<Self> {
        let openrouter = engine == Engine::OpenRouter;
        let max_segment = or("MAX_SEGMENT_SECS", 20.0_f32)?;
        let pair: LanguagePair = env::var("LANGUAGE_PAIR").map_or(Ok(LanguagePair::ZhEn), |v| v.parse())?;
        let (endpoint, api_base, api_key, model) = if openrouter {
            let base = or("OPENROUTER_BASE_URL", "https://openrouter.ai/api/v1".to_owned())?;
            (
                format!("{}/audio/transcriptions", base.trim_end_matches('/')),
                base,
                required("OPENROUTER_API_KEY")?,
                or("OPENROUTER_STT_MODEL", "qwen/qwen3-asr-1.7b".to_owned())?,
            )
        } else {
            (
                or(
                    "ELEVENLABS_STT_URL",
                    "wss://api.elevenlabs.io/v1/speech-to-text/realtime".to_owned(),
                )?,
                or("ELEVENLABS_API_URL", "https://api.elevenlabs.io".to_owned())?,
                required("ELEVENLABS_API_KEY")?,
                or("ELEVENLABS_STT_MODEL", "scribe_v3_live".to_owned())?,
            )
        };
        let translators = if engine.uses_openrouter_translation() {
            let limit = or("OPENROUTER_MAX_TOKENS", 256u32)?;
            anyhow::ensure!(limit > 0, "OPENROUTER_MAX_TOKENS must be positive");
            let base = or("OPENROUTER_BASE_URL", "https://openrouter.ai/api/v1".to_owned())?;
            let key = required("OPENROUTER_API_KEY")?;
            let make = |name: &str, model: String, provider: Option<&str>, reasoning_effort: Option<String>| LlmConfig {
                provider: name.into(),
                base_url: base.clone(),
                api_key: key.clone(),
                model,
                reasoning_effort,
                include_reasoning: None,
                max_tokens: Some(limit),
                openrouter_provider: provider.map(str::to_owned),
            };
            if let Ok(model) = env::var("OPENROUTER_MODEL_NAME") {
                vec![make("openrouter", model, None, Some(or("OPENROUTER_REASONING_EFFORT", "none".to_owned())?))]
            } else {
                vec![
                    make("openrouter-groq", "meta-llama/llama-3.3-70b-instruct".into(), Some("groq"), None),
                    make("openrouter-cerebras", "qwen/qwen3.8-27b".into(), Some("cerebras"), Some("none".into())),
                    make("openrouter-deepseek", "deepseek/deepseek-v4.1-flash-1214".into(), None, Some("none".into())),
                ]
            }
        } else {
            let primary = or("TRANSLATE_PROVIDER", "groq".to_owned())?;
            let fallback = env::var("TRANSLATE_FALLBACK").unwrap_or_default();
            std::iter::once(primary.as_str())
                .chain(fallback.split(',').filter(|p| !p.trim().is_empty()))
                .map(LlmConfig::from_env)
                .collect::<Result<_>>()?
        };
        let draft_provider = if engine.uses_openrouter_translation() {
            translators.first().map(|llm| llm.provider.clone())
        } else {
            env::var("DRAFT_PROVIDER").ok().filter(|p| !p.is_empty())
        };
        Ok(Self {
            port: or("PORT", 7878)?,
            pair,
            stt: SttConfig {
                engine,
                endpoint,
                api_base,
                api_key,
                model,
                language: or("SOURCE_LANGUAGE", pair.source_code().to_owned())?,
                diarize: !openrouter && or("DIARIZE", true)?,
                vad_silence_secs: or("VAD_SILENCE_SECS", if openrouter { 0.25 } else { 0.4 })?,
                turn_gap: secs(or("TURN_GAP_SECS", 1.0)?),
                sentence_commit_after: secs(or("SENTENCE_COMMIT_AFTER_SECS", 8.0)?),
                max_segment: (max_segment > 0.0).then(|| secs(max_segment)),
            },
            translators,
            draft_provider,
            drafts: DraftConfig {
                enabled: or("LIVE_DRAFTS", true)?,
                min_new_chars: or("DRAFT_MIN_NEW_CHARS", pair.draft_min_new_chars())?,
                interval: Duration::from_millis(or("DRAFT_INTERVAL_MS", 350)?),
            },
            context: ContextConfig {
                lines: or("CONTEXT_LINES", 4)?,
                reset_after: secs(or("CONTEXT_RESET_SECS", 30.0)?),
            },
        })
    }
}

fn secs(s: f32) -> Duration {
    Duration::from_secs_f32(s)
}

fn required(name: &str) -> Result<String> {
    env::var(name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .with_context(|| format!("{name} is missing from .env"))
}

fn or<T: FromStr>(name: &str, default: T) -> Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    env::var(name).map_or(Ok(default), |v| v.parse().with_context(|| format!("invalid {name}")))
}
