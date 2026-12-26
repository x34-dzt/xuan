# OpenRouter subtitles

With one key, Xuan sends speech to [Qwen3 ASR 1.7B](https://openrouter.ai/qwen/qwen3-asr-1.7b) and translates the resulting text with Groq-hosted Llama 3.3 70B, falling back to Cerebras-hosted Qwen 3.8 27B and then regular DeepSeek V4.1 Flash. Groq and Cerebras are pinned to their respective providers. All three use OpenRouter with reasoning off or absent. Hybrid mode (`XUAN_ENGINE=hybrid`) uses ElevenLabs realtime speech with those same translation routes. Both speech and text leave your device. OpenRouter routes requests to upstream providers. Xuan keeps audio in memory and never switches engines on its own.

## Start a call

Put a private `.env` beside the app or in the Cargo workspace. An English speaker's listener can use this configuration.

```dotenv
XUAN_ENGINE=openrouter
OPENROUTER_API_KEY=replace-with-your-key
LANGUAGE_PAIR=en-zh
```

For Chinese speech with English subtitles, choose `zh-en`. Restart after changing the file. For a quick check, press **Record**, play a spoken sentence through the selected system output and pause. Check both the original text and translation. The desktop app captures playback, so your own microphone usually won't be heard.

To keep the direct ElevenLabs path available, also fill in its keys and translation settings in [the example](../.env.example). Stop recording, then select **⋯ → Engine** or use the local web page's engine selector. The choice lasts until the app exits. A disabled alternative means its settings are incomplete or invalid. The CLI uses the startup setting.

## Live behavior and limits

- OpenRouter's [transcription API](https://openrouter.ai/docs/guides/overview/multimodal/stt) takes complete clips. Xuan sends short WAVs using a local volume threshold. It finishes a phrase after 250 ms of quiet by default, looks for shorter pauses after four seconds and splits at six seconds at the latest.
- Xuan can submit one preview around 900 ms after speech begins. It defers previews until 600 ms after the previous final transcription and skips them when a final clip is waiting. The overlay keeps draft text visible until the final translation starts. Set `VAD_SILENCE_SECS=0.4` if short pauses split your sentences too often. Only finalized text enters history. Set `LIVE_DRAFTS=false` to skip preview speech and translation requests.
- Quiet voices can be missed. Background music may trigger uploads. Long speech can be cut mid-word. Use ElevenLabs for speaker labels or more frequent partials. The latency badge measures translation after transcription.
- For speech **402**, check the [account balance](https://openrouter.ai/settings/credits) and the key's spending limit before adding funds. [OpenRouter's credit limits](https://openrouter.ai/docs/api_reference/limits) can also apply while recent requests settle. Xuan logs only the recognized limit category and whether the request was a preview or will retry. An unknown category means the response didn't identify a recognized limit.
- A speech **402** disables previews until the next session. A final clip with a temporary or unknown **402** can retry once after a short wait of up to three seconds. For an explicit in-flight spending limit with a 4–120 second wait, live recording displays a pause, skips the declined clip and pending audio, and resumes on fresh speech after the wait. File playback stops and reports the wait time so you can retry the whole file. Explicit credit or key limits stop the session with an error.
- For **401** check the key, for **403** check model access from the actual call network, and for **429** wait before restarting. A working catalog page doesn't verify speech access.
- After funding, run `LANGUAGE_PAIR=en-zh cargo run -- --file speech.wav` on a 16-bit PCM speech sample you have permission to share. Repeat with Mandarin and `zh-en`. Avoid sensitive recordings.

## Subtitle timing

In a December 25 check, the same five synthetic Mandarin sentences played at normal speed through Xuan with Qwen3 ASR and DeepSeek. In the first complete run before and after tuning, the median time from speech onset to the first translated text (draft or final) went from 2.82 to 2.71 seconds. The median from the last voiced frame to the first final translation token was essentially unchanged at 2.05 and 2.06 seconds. These timings measure pipeline events before screen rendering. A second run with the new settings hit a 120-second in-flight budget limit on the third sentence. The earlier preview helps some lines, but these measurements do not establish a consistent speedup.

## Translation comparison

24 December 2026, one run from the development network. We used six short examples per direction, including two unfinished drafts across the set, a self-correction, speaker context and a continuation. Requests streamed with temperature 0, a 96-token limit and reasoning disabled. Times are medians for the first nonblank text and the complete translation. Cost is the sum of the API's reported USD charges for those 12 requests. Different routes, languages and inputs can change all three measures.

| OpenRouter model | First text | Complete | Cost per set | Observation |
|---|---:|---:|---:|---|
| `z-ai/glm-4.7-flash` | 497 ms | 610 ms | $0.000570 | Fastest. Awkward double negative and dinner invitation. |
| `qwen/qwen3.7-flash` | 504 ms | 747 ms | $0.000261 | Cheapest. Reversed who would receive a call. |
| `qwen/qwen4-35b-a3b` | 681 ms | 752 ms | $0.000414 | Good tone. Added stray formatting to a subtitle. |
| `deepseek/deepseek-v4.1-flash-1214` | 740 ms | 877 ms | $0.000713 | Preserved who called whom, tone and unfinished phrases. Repeated context in the continuation example. |
| `qwen/qwen3.8-27b` | 742 ms | 960 ms | $0.001242 | Handled continuation well. Omitted the original time in a correction. |
| `tencent/hy-mt2-7b` | 744 ms | 860 ms | $0.000670 | Added profanity and missed sarcasm. |
| `tencent/hy4.1-flash` | 1207 ms | 1425 ms | $0.000417 | Good idioms, high latency variation. |
| `z-ai/glm-5.3-flash` | — | — | — | Rejected the first two requests because reasoning is mandatory. |

DeepSeek was the earlier default for conversational fidelity and cost. The three-mode update uses the Groq, Cerebras and DeepSeek routes by default. The prior comparison below remains useful for optional model overrides. For faster responses, set `OPENROUTER_MODEL_NAME=z-ai/glm-4.7-flash` and restart. These observations are a small text-only sample. Speech accuracy, total subtitle delay and performance in mainland China still need live testing.

## Budget

At the catalog rates checked on 24 December, 840k input and 48k output tokens per hour of dense dialogue would cost $0.0216 for DeepSeek at $0.02/$0.10 per million. Qwen3 ASR at $0.0000075 per submitted second adds $0.027 per hour of submitted audio. This is an illustrative calculation. The [actual provider rates](https://openrouter.ai/deepseek/deepseek-v4.1-flash-1214) can be higher, and previews upload part of the same phrase again. Check [activity](https://openrouter.ai/activity) after a real call before extrapolating a monthly budget.
