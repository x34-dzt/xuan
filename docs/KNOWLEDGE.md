# xuan: knowledge for the next agent

What the code can't tell you: why things are the way they are, what was measured, what
broke and how it was fixed, and what's still open. For layout and commands, read
`../../AGENTS.md` and `../README.md` first. Last updated 25 Dec 2026.

## Development priorities

- Low translation latency, a clean overlay, and reliable long-running sessions.
- Prefer idiomatic, modular Rust and bounded UI memory.
- Use automated tests and local fake servers for verification. Avoid spending real API
  credit without approval.

## Current working-tree state

| Area | State |
|---|---|
| Chinese → English, macOS | Packaged app tested successfully by the owner |
| English → Simplified Chinese | Implemented and translation-tested; live end-to-end runtime verification pending |
| Windows x86-64 | Release executable and local ZIP built; live Windows runtime verification pending |
| Overlay | Transcript and caption modes, light/dark/system themes, source visibility and text scale |
| Diagnostics | Capture, STT and connection diagnostics written to local platform log files |
| OpenRouter | One key for clip transcription and streamed translation. Synthetic English and Mandarin WAVs transcribed and translated successfully. |
| Tests | 50 unit tests and 7 integration tests passed on December 26, including loopback sockets. |

The latest overlay, packaging, diagnostics, and website changes are local working-tree
changes. Build artifacts and local plans are ignored. The old overlay image has been
replaced with high-resolution screenshots of the actual renderer using example events.

## Desktop build notes

- Windows release archives exist in the ignored `dist/` directory. Keep any credential-bearing
  archive local.
- The macOS overlay uses native caption resizing and persisted appearance settings.
- When earlier live capture connected but delivered no transcripts, the application was
  packaged with the system audio usage description and stable bundle identifier in
  `overlay/Info.plist`. The owner confirmed the packaged app transcribed successfully.
  The exact cause of the earlier silence was not independently isolated.
- `./package-macos.sh --offline` generates a locally signed macOS ZIP in `dist/` with
  the current icon and example configuration. Diagnostic paths are documented in the README.

## OpenRouter engine

December 26: Xuan has three engine modes. Full OpenRouter uses Qwen3 ASR clip uploads with OpenRouter translation. Hybrid uses ElevenLabs realtime speech and the same OpenRouter translators. Original uses ElevenLabs with the direct configured translator list. OpenRouter translation defaults to Groq-hosted Llama 3.3 70B, with Cerebras-hosted Qwen 3.8 27B fallback, both pinned with upstream fallback disabled. Regular DeepSeek V4.1 Flash is an additional final fallback to recover from provider security-block errors on the pinned routes. Errors now report status without raw upstream response bodies, and previews can use an available alternate OpenRouter route. Drafts prefer Groq. Explicit OPENROUTER_MODEL_NAME still overrides the default route. A remote connectivity test returned an ElevenLabs transcript and an opaque browser network error from direct Cerebras. Hybrid passed a live local WAV run (682 ms first translation token), original passed (406 ms), full OpenRouter received an in-flight speech budget 402 with a 120-second Retry-After. The regression test verifies separate ElevenLabs/OpenRouter credentials and pinned translator failover.

See [the comparison and setup guide](OPENROUTER.md). `Config::for_engine` isolates credentials. `Controller` shares the event bus across configured apps and allows changes only while idle. `src/openrouter.rs` submits bounded 16 kHz WAVs to the transcription API. Its provisional and committed transcripts reuse the same draft, context and streamed translation code as the original path. OpenRouter does not poll ElevenLabs for credits. Speech 402 errors are classified by limit source. See the guide for preview and retry behavior. Live WAV benchmarks reproduced an in-flight budget 402 with Retry-After set to 120 seconds. A local fake server verifies automatic recovery during live capture.

## Original engine decisions

**Speech to text: ElevenLabs `scribe_v3_live`.** `scribe_v2_realtime` was ~150 ms faster
but wrote 哈喽 as "Hello" and rejects `diarize=true` (closes with `invalid_request`).
Speaker labels matter for two-person dialogue, so v3 won.

**Translation: Cerebras primary, Groq fallback, both on `qwen-3.8-27b` / `qwen/qwen3.8-27b`.**
The owner chose Cerebras as primary. Measured on the same 12 lines, one at a time:

| Provider · model | First word p50 | Notes |
|---|---|---|
| Groq · qwen3.8-27b | ~155 ms | Free tier: **7,000 input tokens/min**, hit after ~9 lines, then 5–7 s waits |
| Cerebras · qwen-3.8-27b | ~384 ms | Never rate-limited (450 req/min, 150k tok/min on the trial credit) |
| Cerebras · gpt-oss-120b | ~430 ms, then 13 s | Hit its own trial limit after 5 lines; unusable |
| Groq · gpt-oss-120b (reasoning low) | 300–680 ms | Stiffer translations than Qwen |

Cerebras is slower almost certainly because of the round trip from India to US servers,
not the model. Groq paid tier was unavailable ("upgrades temporarily unavailable"), which
is why Cerebras came in.

**Why the router fails over instead of retrying.** Every provider but the last gets one
attempt; a 429 moves the line to the next provider immediately. The last one retries up to
5 times. Failover only happens **before any text streamed**, so words are never duplicated.
A 401/402/403 switches a provider off for the session. A 429's `retry-after` sets its
cooldown (hours for a daily cap), and it's skipped until then.

**Drafts go to the draft provider only, one attempt, short prompt.** They're sent several
times per sentence, so the short `*_DRAFT` prompt (~115 tokens vs ~780) matters for both
rate limits and cost. They're skipped while that provider is cooling down, so finals always
have budget.

**Context is not reset per turn.** A reply only makes sense next to the question it answers.
Each final gets the last 4 lines with `[speaker_N]` tags and `(pause)` markers; context
resets after 30 s of silence.

**No token cap by default.** The owner asked for no hardcoded limits. Qwen on Groq rejects
`max_completion_tokens > 16384`, so the field is omitted unless `<PROVIDER>_MAX_TOKENS` is set.

**Audio channel is unbounded** so a network hiccup never drops audio; chunks are fixed
`[i16; 800]` arrays (no allocation on the Core Audio thread).

**Resampler uses integer phase.** A float step lost one sample per second at 44.1 kHz.

## Gotchas (each one bit us)

- **Cerebras rejects `include_reasoning`** (400 `wrong_api_format`). It's Groq-only, set per
  provider in `LlmConfig::from_env`. Any new provider needs the same check.
- **`reasoning_effort`:** gpt-oss accepts `low|medium|high` only (no "none");
  Qwen accepts `none`.
- **cpal loopback:** opening an *input* stream on an *output-only* device makes cpal create a
  Core Audio process tap (macOS 14.6+). It captures what the Mac plays, never the mic. The
  device is chosen at Record time; switching headphones needs Stop → Record.
- **Overlay can open on the wrong screen.** `place_top_right` uses `current_monitor()`; with an
  external monitor it once opened on the MacBook's built-in screen and the owner couldn't find
  it. Fix not done: prefer the display with the menu bar.
- **Serde rename on `Credits`.** ElevenLabs sends `character_count`/`character_limit`; the UI
  reads `used`/`limit`. A plain `rename` sent the ElevenLabs names to the UI and showed
  "NaN credits". It's now `rename(deserialize = ...)`; there's a test for it.
- **The GitHub repo is SHA-256.** It was created with SHA-256 object format, so the local repo
  was rebuilt with `--object-format=sha256`. Some tools and older git versions can't read it.
- **Push with the personal SSH alias.** The default key is Dhruv's work account
  (`dhruv-sproutsai`). The remote is `git@github-personal:x34-dzt/xuan.git`, which uses
  `~/.ssh/id_ed25519_personal`. Commits use the global identity `x34-dzt <shruvparmar@gmail.com>`.
- **macOS `sed` has no `\b`.** A bulk rename with it half-applied and turned `api.groq.com`
  into `api.llm.com`. Use Python or `rg`-guided edits for renames.
- **Cancelled tool calls may still have run.** Twice an edit the owner interrupted had
  already been written. Check the file before redoing an edit.

## Measured numbers

- **ElevenLabs:** ~2,000 credits per hour of recording (~33/min), billed while Record is on,
  silence included. Balance via `GET /v1/user/subscription` (needs `user_read` on the key).
  Owner is on Starter (30k/month; ~39k at the time incl. carry-over).
- **Translation tokens, dense dialogue with drafts:** ~14k input + ~800 output per minute.
  Cerebras Qwen ($0.99 in / $1.49 out per M) ≈ $0.90/hour; gpt-oss ($0.35/$0.75) ≈ $0.35/hour.
- **End-to-end:** English starts ~0.8 s after speech stops (0.4 s VAD pause + ~0.1 s Scribe
  commit + ~0.36 s Cerebras). Drafts appear while speaking (~90 ms on Groq, ~300 ms on Cerebras).
- **Overlay stress test:** 5,000 sentences (155k events) in ~1.7 s, DOM capped at 400 lines,
  ~3 MB heap, auto-scroll correct.

## Translation quality, as observed

Good: natural English, tone kept, uncensored (他妈的 → "fucking"). Known weak spots:

- Qwen sometimes **adds** words or swearing not in the source ("relieved **to be done with
  this place**", 受够了 → "so **fucking** done"). A rule "never add words or swearing that
  aren't in the source" was proposed, not added.
- Most errors are **mishearings** by Scribe, worse with background music: 马上 → 买,
  没事 → 没车, 说好了 → 收好了 (consistent across runs, may be real), and 你过来一点 once
  wrapped in 《》 and translated as a show title.
- **Split sentences repeat.** When a sentence is cut mid-way, the next part's translation can
  restate the start ("Also, one of my favorite things about Taiwan is—" then "What I love
  most about Taiwan is that…"). The model only sees the previous *Chinese*, not the English
  already on screen.

## Open work, in rough priority

1. **Windows runtime verification**: test system audio capture, English-to-Chinese
   transcription and translation, and the overlay controls on a Windows machine.
   The x86-64 release is already built. See the README for build instructions.
2. **Continuation fix:** when a segment continues the previous one, send the English already
   shown and ask the model to finish it.
3. **Split a line when the speaker changes mid-sentence** (diarization gives `speaker_id` on
   partial words; force a commit when it changes).
4. **Prompt rule against additions**, and one for asides spoken to someone off-camera.
5. **Overlay on the main display**; auto-switch when the output device changes.
6. Optional: `filter_background_audio=true` for videos with music (latency and cost unmeasured),
   keyterms, `enable_logging=false` for privacy, global hotkeys, remembered window position.

## Working rules for this repo

- Commit style: `type(scope): Human-readable title` plus bullet points, split by area
  (see `git log`). No co-author lines.
- Never commit `.env`. When adding a setting, add it to `.env.example` too.
- Tests needing the network use the fake servers in `tests/pipeline.rs`; don't spend real
  credits in tests. For real checks, `bench_llm` and `--file <clip.wav>` are cheap.
- Test clips can be generated with macOS voices:
  `say -v Tingting -o a.wav --data-format=LEI16@16000 "…"` (Reed for a second speaker).

## Discord microphone bridge

Use `./run-discord.sh` for English-to-Simplified-Chinese microphone translation using Hybrid. Successful final translations are sent in order to the configured Discord bot destination. A configured DISCORD_CHANNEL_ID selects a server channel, including voice-channel chat; otherwise DISCORD_RECIPIENT_ID selects a bot DM. The bot identity and recipient DM were verified without sending messages. The vendored CPAL patch captures all macOS output including Discord voice-processing audio; see vendor/cpal/XUAN-PATCH.md. The microphone path is independent of system loopback. Keep Discord tokens and private ZIPs local.
