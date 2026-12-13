# Overlay: implementation plan

A small floating subtitle box, top-right of the screen, styled like Cluely: dark frosted
glass, rounded, always on top, draggable, resizable, auto-scrolling, with a Record button.
It runs the same pipeline as the CLI (system audio → Scribe → Groq), no browser needed.

## What the user gets

- Opens in the top-right corner, below the menu bar, about 380 × 280.
- Stays above every app and follows you across desktops/fullscreen spaces.
- Frosted dark glass (native macOS blur), rounded corners, thin light border.
- Header (drag handle): status dot, title, Record button with timer, Chinese on/off, clear, hide.
- Body: one row per sentence: speaker chip, English (big), Chinese (small, optional).
  The sentence being spoken shows live at the bottom; English streams in as Groq writes it.
- Auto-scroll to the newest line; if you scroll up to read, it stops following and shows
  a "↓ New" pill to jump back.
- Drag anywhere on the header. Resize from any edge, plus a visible corner grip.
- Errors (quota, rate limit) show inline as a red row, never a popup.

## Architecture

```
xuan/                     workspace root (existing crate)
  src/lib.rs              NEW: the pipeline as a library (audio, stt, translate, session, ...)
  src/main.rs             CLI + web UI, now a thin binary on top of the library
  overlay/                NEW: Tauri 2 desktop app (workspace member)
    src/main.rs           window setup, commands, event bridge
    ui/index.html         the overlay (plain HTML/CSS/JS, no build step)
    tauri.conf.json       transparent, frameless, always-on-top window
    capabilities/         permissions the UI may use (drag, resize, hide)
```

- `session::Controller` (NEW, shared): owns "is a session running" and start/stop.
  Both the web server and the overlay use it, so the logic exists once.
- `App::from_env()` (NEW, shared): reads `.env`, builds the Groq client, events bus.
- Overlay bridge: every pipeline `Event` is forwarded to the webview as a Tauri event
  (`xuan://event`), the same JSON the web UI already gets. Commands: `start`, `stop`, `status`.
- Window: Tauri config for `transparent`, `decorations: false`, `alwaysOnTop`,
  `visibleOnAllWorkspaces`, `skipTaskbar`, native `hudWindow` blur effect. Positioned
  top-right of the current monitor's work area at startup.

## Steps

1. Split the crate into library + CLI binary; add `Controller` and `App::from_env`. Tests stay green.
2. Scaffold `overlay/` (Tauri 2.13, `tauri-build`, icon, config, capabilities).
3. Rust side: window placement, `start`/`stop`/`status` commands, event bridge.
4. UI: glass panel, header + Record, line list, live line, auto-scroll + "New" pill,
   resize grip, Chinese toggle, clear, hide.
5. Verify: `cargo build`, launch, screenshot the overlay, check drag/resize/record
   against a real clip, run unit tests + clippy.

## Later (not in this pass)

- Global hotkeys (record, show/hide) via `tauri-plugin-global-shortcut`.
- Live draft translations while someone is still speaking.
- Continuation fix: send the English already on screen when a sentence was cut.
- Remember window position/size between launches.
- Click-through mode (overlay ignores the mouse while you watch).
