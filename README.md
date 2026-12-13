# xuan

Real-time subtitles for whatever your Mac is playing: video calls, YouTube, Discord, anything.
Chinese speech becomes English (or English becomes Simplified Chinese) in a small floating
window, about a third of a second after each sentence ends.

```
╭──────────────────────────────────────────────────────╮
│ ⠿ xuan  03:42  ◔ 362 ms   [■ Stop] A− A+ 中  🗑  ✕  │
├──────────────────────────────────────────────────────┤
│ S1 你有什么话想说？                                    │
│ Is there anything you want to say?                    │
│                                                        │
│ S2 说实话，我他妈的终于解脱了！                          │
│ Honestly, I'm fucking relieved to be free!            │
│                                                        │
│ ● 不过说真的，我会                                     │
│ But seriously, I'll…                                  │
├──────────────────────────────────────────────────────┤
│ ElevenLabs 36,103 credits · ~18 h   ✓ cerebras ✓ groq │
╰──────────────────────────────────────────────────────╯
```

## What it does

- **Listens to system audio, not your microphone.** It taps what the Mac sends to the
  speakers or headphones, so your own voice and room noise are never picked up.
- **Translates like a subtitler, not word for word.** Natural word order, idioms by meaning,
  the same tone and intensity. Swearing is translated, not censored.
- **Live drafts.** A gray translation appears while someone is still talking; the final
  line replaces it when the sentence ends.
- **Knows who is speaking.** Speakers are labeled S1, S2, ... and the previous lines go
  along as context, so a reply is translated knowing what it answers.
- **Doesn't break.** Rate limits fail over to a second provider, dropped connections
  reconnect on their own, and the footer warns before credits or daily limits run out.

## How it works

```
system audio ──► 16 kHz chunks ──► ElevenLabs Scribe Realtime ──► sentence (中文)
 (Core Audio tap)   (every 50 ms)    (WebSocket, speaker labels)        │
                                                                        ▼
       overlay / terminal / web page  ◄── streamed English ◄── Cerebras → Groq fallback
```

| Stage | Typical time |
|---|---|
| Pause that ends a sentence | 400 ms |
| Transcript finalized | 100–200 ms |
| First translated word (Cerebras, from India) | ~360 ms |
| First translated word (Groq) | ~155 ms |

Measured on real runs: English starts appearing about **0.8 s after someone stops talking**,
and drafts show up while they are still speaking.

## Requirements

- macOS 14.6 or later (system-audio capture uses a Core Audio process tap)
- Rust 1.85+ (`rustup`)
- API keys:
  - [ElevenLabs](https://elevenlabs.io) for speech-to-text (Scribe Realtime)
  - [Cerebras](https://cloud.cerebras.ai) and/or [Groq](https://console.groq.com) for translation
    (any OpenAI-compatible provider works)

## Setup

```bash
git clone git@github.com:x34-dzt/xuan.git
cd xuan
cp .env.example .env      # then fill in your keys
```

## Run

**Overlay** (the floating window):

```bash
./run.sh
```

Press **Record**, play something, press **Stop** when done. Drag it by the `⠿` handle,
resize from the edges, change text size with **A− / A+** (or ⌘− / ⌘+), hide the source
text with **中**.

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
| `LANGUAGE_PAIR` | `zh-en` | `zh-en` (Chinese → English) or `en-zh` (English → Simplified Chinese) |
| `TRANSLATE_PROVIDER` | `groq` | Primary translator |
| `TRANSLATE_FALLBACK` | | Providers to try when the primary is rate-limited or down |
| `DRAFT_PROVIDER` | last provider | Where live drafts go, so they don't spend the primary's budget |
| `LIVE_DRAFTS` | `true` | Translate while someone is still speaking |
| `ELEVENLABS_STT_MODEL` | `scribe_v3_live` | `scribe_v2_realtime` is ~150 ms faster but less accurate and has no speaker labels |
| `VAD_SILENCE_SECS` | `0.4` | Pause that ends a sentence; lower is faster, higher splits less |

## Cost

Measured on non-stop two-person dialogue:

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
  session.rs    wires one listening session together
  main.rs       CLI (terminal + web page)
overlay/        Tauri app: the floating window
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

- macOS only for now. The audio library also supports Windows loopback, but a Windows
  build hasn't been tested.
- It captures everything the Mac plays, so close other audio while recording.
- The output device is picked when you press Record; after plugging in or unplugging
  headphones, press Stop and Record again.
- Mishearings come from speech recognition, mostly with background music or
  similar-sounding words. The translator can only translate what it is given.
