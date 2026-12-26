# xuan

Real-time translated subtitles for system audio: video calls, YouTube, Discord, and other apps.
Xuan translates Chinese speech into English or English speech into Simplified Chinese in an
always-on-top desktop overlay.

<p align="center">
  <img src="docs/overlay.png" alt="Dark Xuan overlay translating Chinese speech into English" width="400">
  <img src="docs/overlay-light.png" alt="Light Xuan overlay translating English speech into Simplified Chinese" width="400">
</p>

<p align="center"><em>Both translation directions, shown with example dialogue in the current overlay.</em></p>

## What it does

- **Two translation directions.** Choose Chinese → English or English → Simplified Chinese in `.env`.
- **System audio capture.** Listen to audio playing through the default speakers or headphones.
- **Live drafts and streaming translations.** Read provisional subtitles while someone is speaking, followed by the finalized translation.
- **Conversation context.** Speaker labels and recent dialogue help preserve meaning, tone, and continuity.
- **Uncensored translations.** Profanity, insults, and adult language are translated faithfully in both directions, preserving the original tone and intensity without masking or censorship.
- **Floating overlay.** Switch between transcript history and compact caption mode. Choose light, dark, or system appearance, adjust text size, and optionally show the original speech.
- **Reading controls.** Scroll back through recent dialogue and jump to the latest subtitle when ready.
- **Resilience and status.** Automatic provider failover, reconnects, latency indicators, credit estimates, and warnings.

## How it works

**OpenRouter** uses one API key for Qwen3 ASR speech recognition and streamed translation via Groq Llama 3.3 70B with Cerebras Qwen 3.8 27B and DeepSeek V4.1 Flash fallbacks. Short audio clips produce previews and final lines. This path has no speaker labels. See [setup, model comparisons and costs](docs/OPENROUTER.md).

**Hybrid** uses ElevenLabs realtime speech recognition and the same OpenRouter translation routes.

**Original (ElevenLabs)** uses the original pipeline shown below. The timing measurements in this section apply to that engine.

```
system audio ──► 16 kHz chunks ──► ElevenLabs Scribe Realtime ──► sentence (text)
 (system loopback)   (every 50 ms)    (WebSocket, speaker labels)        │
                                                                        ▼
       overlay / terminal / web page  ◄── streamed translation ◄── Cerebras → Groq fallback
```

| Stage | Typical time |
|---|---|
| Pause that ends a sentence | 400 ms |
| Transcript finalized | 100–200 ms |
| First translated word (Cerebras, from India) | ~360 ms |
| First translated word (Groq) | ~155 ms |

Measured on Chinese-to-English runs: translated text starts appearing about **0.8 s after someone stops talking**,
and drafts show up while they are still speaking.

## Discord microphone translation

Use a bot installed in a shared Discord server and a consenting recipient.
Set `DISCORD_BOT_TOKEN`, `ELEVENLABS_API_KEY` and `OPENROUTER_API_KEY` in
the private workspace `.env`. Configure `DISCORD_CHANNEL_ID` to send to the
selected server channel, including a voice channel’s chat, or use
`DISCORD_RECIPIENT_ID` for bot DMs. A configured channel takes precedence. Run:

```bash
./run-discord.sh
```

Xuan captures the default microphone and uses Hybrid mode to translate English
to Simplified Chinese. Completed translations are sent to the configured
Discord destination in order. The recipient can listen to the original voice
in Discord while reading the translated text. Press Ctrl+C to stop. Check
macOS microphone permissions if capture fails. The ordinary subtitle overlay
continues to capture system audio when launched separately.

Run `cargo run --release -- --discord-check` to verify bot authentication and
the intended Discord destination without sending a message. Run
`cargo run --release -- --discord-preview` to try microphone translation
locally without sending messages.

## Requirements

- macOS 14.6 or later for system-audio capture. The x86-64 Windows desktop build also exists, with live Windows runtime verification pending.
- Current stable Rust toolchain (`rustup`) for building from source.
- Choose among three engines.
  - [OpenRouter](https://openrouter.ai) with a funded balance for speech and translation
  - [ElevenLabs](https://elevenlabs.io) for speech-to-text (Scribe Realtime)
    plus [Cerebras](https://cloud.cerebras.ai) and/or [Groq](https://console.groq.com) for translation
    (any OpenAI-compatible provider works)

## Setup

```bash
git clone git@github.com:x34-dzt/xuan.git
cd xuan
cp .env.example .env      # then fill in your keys
```

With a funded OpenRouter key, set `OPENROUTER_API_KEY` in `.env`. For the original route, set `ELEVENLABS_API_KEY` and the configured translators’ keys. For Hybrid, configure both OpenRouter and ElevenLabs keys. Choose **⋯ → Engine** or the web selector while stopped. The choice lasts until exit. Set `XUAN_ENGINE` to choose the startup engine.

## Run

**Overlay** (the floating window):

```bash
./run.sh
```

Press **Record**, play speech through your speakers or headphones, and press **Stop** when done.
Drag the header to move the overlay and resize it from the corners. Open the **⋯** menu to
change appearance, text size, source-text visibility, or caption mode. Use ⌘− / ⌘+ on macOS
or Ctrl− / Ctrl+ on Windows to adjust text size. Caption mode retains the listening session
and can expand back into the transcript.

### Translation direction

Set one of these in `.env` before launching the app:

```dotenv
LANGUAGE_PAIR=zh-en  # Chinese speech → English subtitles
```

```dotenv
LANGUAGE_PAIR=en-zh  # English speech → Simplified Chinese subtitles
```

The overlay header shows the configured direction. Restart the app after changing it.

**Terminal**:

```bash
cargo run --release -- --headless            # listen until Ctrl+C
cargo run --release -- --file clip.wav       # translate a WAV file instead
```

Each line prints with its latency and provider, and a summary (latency percentiles,
tokens used) prints when you stop.

**Web page**:

```bash
cargo run --release                          # then open http://127.0.0.1:7878
```

## Configuration

Everything is set in `.env`; [`.env.example`](.env.example) lists every option. The main ones:

| Setting | Default | What it does |
|---|---|---|
| `XUAN_ENGINE` | `openrouter` with a key, otherwise `elevenlabs` | Startup engine for all interfaces (`openrouter`, `hybrid`, `elevenlabs`) |
| `OPENROUTER_STT_MODEL` | `qwen/qwen3-asr-1.7b` | OpenRouter speech model |
| `OPENROUTER_MODEL_NAME` | unset | Optional custom OpenRouter model override. Default Groq Llama 3.3 70B, Cerebras Qwen 3.8 27B and DeepSeek fallback |
| `LANGUAGE_PAIR` | `zh-en` | `zh-en` (Chinese → English) or `en-zh` (English → Simplified Chinese) |
| `TRANSLATE_PROVIDER` | `cerebras` in example config | Primary translator (defaults to Groq when unset) |
| `TRANSLATE_FALLBACK` | `groq` in example config | Providers to try when the primary is rate-limited or down |
| `DRAFT_PROVIDER` | `cerebras` in example config | Where live drafts go, so they don't spend the primary's budget |
| `LIVE_DRAFTS` | `true` | Translate while someone is still speaking |
| `ELEVENLABS_STT_MODEL` | `scribe_v3_live` | `scribe_v2_realtime` is ~150 ms faster but less accurate and has no speaker labels |
| `VAD_SILENCE_SECS` | `0.25` OpenRouter, `0.4` ElevenLabs | Shorter pauses reduce latency and can split more sentences |

## Desktop builds

macOS packaging (locally signed app):

```bash
./package-macos.sh
```

The ZIP is created at `dist/xuan-macos.zip`. Configure an adjacent `.env` with your own credentials when
running on another Mac. If prompted, grant system audio recording permission.

Windows x86-64 cross-compilation from macOS requires the installed Rust target and
`cargo-xwin`. Review the Microsoft SDK license before accepting it:

```bash
rustup target add x86_64-pc-windows-msvc
cargo install cargo-xwin
XWIN_ACCEPT_LICENSE=1 cargo xwin build --release -p xuan-overlay --target x86_64-pc-windows-msvc
```

The executable is under `target/x86_64-pc-windows-msvc/release/`. Place a locally configured
`.env` beside it. The Windows executable is unsigned and runtime testing is pending.

Build directories, archives in `dist/`, local plans, and credentials are Git-ignored.

## Diagnostics

The desktop app records capture, connection and transcription diagnostics to
`~/Library/Logs/Xuan/xuan.log` on macOS and `%LOCALAPPDATA%/Xuan/logs/xuan.log` on Windows.
If subtitles do not appear after pressing Record, check system audio permissions and the log.

## Cost

See the [OpenRouter budget and limits](docs/OPENROUTER.md#budget). The original engine was measured on non-stop two-person dialogue.

| | Usage | Cost |
|---|---|---|
| ElevenLabs Scribe Realtime | ~2,000 credits per hour of recording | Billed while **Record** is on, silence included |
| Cerebras, Qwen 3.8 27B | ~840k input + ~48k output tokens per hour (with drafts) | ≈ $0.90 / hour |
| Cerebras, gpt-oss-120b | same tokens | ≈ $0.35 / hour |

## Project layout

```
src/
  audio/        system-audio capture, resampling, WAV playback
  stt.rs        ElevenLabs Scribe Realtime: sentences, turns, speakers, reconnects
  translate/    prompts, context, provider client, failover router, live drafts
  health.rs     credit balance, rate limits and warnings
  diagnostics.rs  desktop diagnostic logging
  session.rs    wires one listening session together
  main.rs       CLI (terminal + web page)
overlay/        Tauri app: the floating window
website/        project website and overlay previews
tests/          end-to-end tests against fake servers
examples/       translation latency benchmark
```

## Tests

```bash
cargo test --workspace
```

Includes end-to-end runs against local fake servers that misbehave on purpose: the fake
ElevenLabs drops the connection mid-sentence, the fake translator rate-limits. Every
sentence must still arrive translated, in order. No API credits are used.

```bash
TRANSLATE_PROVIDER=cerebras cargo run --release --example bench_llm
```

compares translation latency across providers on the same lines.

## Known limitations

- macOS has been tested with the packaged application. The Windows release has been built,
  but live capture and translation on Windows still require verification.
- It captures everything the selected output device plays, so close other audio while recording.
- The output device is picked when you press Record; after plugging in or unplugging
  headphones, press Stop and Record again.
- Mishearings come from speech recognition, mostly with background music or
  similar-sounding words. The translator can only translate what it is given.
- Long speech split into multiple segments can produce repeated translation phrasing. Speaker
  changes inside a segment and automatic audio-device switching remain areas for improvement.

## License

All rights reserved. You may download, build and run xuan for personal use with your own
API keys. You may not redistribute it, share modified versions or use it commercially without
permission. See [LICENSE](LICENSE).

Xuan is developed by one person and does not accept contributions; pull requests will be
closed without review.
