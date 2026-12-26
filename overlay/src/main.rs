//! Floating subtitle overlay: a small always-on-top window that runs the xuan pipeline.

// No console window behind the overlay on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{path::Path, sync::{Arc, Mutex}};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, State, WebviewWindow};
use tokio::sync::broadcast::error::RecvError;
use xuan::config::{Config, Engine, LanguagePair};
use xuan::session::{App, Controller, Source};

/// Gap between the overlay and the screen edges, in logical pixels.
const MARGIN: f64 = 16.0;
const EVENT: &str = "xuan://event";

#[tauri::command]
async fn start(controller: State<'_, Arc<Controller>>) -> Result<(), ()> {
    xuan::diagnostics::log(format_args!("[xuan] Record requested"));
    controller.start();
    Ok(())
}

#[tauri::command]
async fn stop(controller: State<'_, Arc<Controller>>) -> Result<(), ()> {
    xuan::diagnostics::log(format_args!("[xuan] Stop requested"));
    controller.stop();
    Ok(())
}

#[tauri::command]
fn is_running(controller: State<'_, Arc<Controller>>) -> bool {
    controller.is_running()
}

#[tauri::command]
async fn engine(controller: State<'_, Arc<Controller>>) -> Result<xuan::event::Event, ()> {
    // The webview requests its initial state after subscribing to pipeline events.
    controller.prepare();
    Ok(controller.engine())
}

#[tauri::command]
async fn select_engine(controller: State<'_, Arc<Controller>>, engine: Engine) -> Result<(), String> {
    controller.select(engine).map_err(|e| e.to_string())
}

struct OverlaySettings {
    reverse: bool,
    transcript_size: Mutex<Option<LogicalSize<f64>>>,
}

#[tauri::command]
fn is_reversed(settings: State<'_, OverlaySettings>) -> bool {
    settings.reverse
}

/// Resize the same window, retaining the active session and the previous transcript size.
#[tauri::command]
fn set_overlay_mode(
    window: WebviewWindow,
    settings: State<'_, OverlaySettings>,
    caption: bool,
    caption_height: f64,
) -> Result<(), String> {
    let mut saved = settings.transcript_size.lock().map_err(|e| e.to_string())?;
    if !caption && saved.is_none() {
        return Ok(());
    }
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let old_size = window.inner_size().map_err(|e| e.to_string())?;
    let old_position = window.outer_position().map_err(|e| e.to_string())?;
    let monitor = window.current_monitor().map_err(|e| e.to_string())?;
    let minimum_height = if caption { 100.0 } else { 140.0 };
    let mut size = if caption {
        LogicalSize::new(580.0, caption_height.clamp(100.0, 240.0))
    } else {
        saved.expect("transcript size is present")
    };
    if let Some(monitor) = &monitor {
        let area = monitor.work_area().size.to_logical::<f64>(scale);
        size.width = size.width.min(area.width);
        size.height = size.height.min(area.height);
    }
    window.set_min_size(Some(LogicalSize::new(280.0, minimum_height))).map_err(|e| e.to_string())?;
    if let Err(error) = window.set_size(size) {
        let previous_minimum = if saved.is_some() { 100.0 } else { 140.0 };
        let _ = window.set_min_size(Some(LogicalSize::new(280.0, previous_minimum)));
        return Err(error.to_string());
    }
    if caption {
        saved.get_or_insert(old_size.to_logical(scale));
    } else {
        saved.take();
    }

    // Preserve the right edge and keep the resized window within the monitor work area.
    if let Some(monitor) = monitor {
        let area = monitor.work_area();
        let physical = size.to_physical::<u32>(scale);
        let right = area.position.x + area.size.width.saturating_sub(physical.width) as i32;
        let bottom = area.position.y + area.size.height.saturating_sub(physical.height) as i32;
        let x = (old_position.x + old_size.width as i32 - physical.width as i32)
            .clamp(area.position.x, right);
        let y = old_position.y.clamp(area.position.y, bottom);
        let _ = window.set_position(PhysicalPosition::new(x, y));
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    let log_path = std::env::var_os("HOME")
        .map(|home| std::path::PathBuf::from(home).join("Library/Logs/Xuan/xuan.log"));
    #[cfg(target_os = "windows")]
    let log_path = std::env::var_os("LOCALAPPDATA")
        .map(|directory| std::path::PathBuf::from(directory).join("Xuan/logs/xuan.log"));
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if let Some(path) = log_path {
        if let Err(error) = xuan::diagnostics::enable_file(&path) {
            eprintln!("[xuan] Could not open diagnostic log: {error}");
        } else {
            xuan::diagnostics::log(format_args!("[xuan] Launching Xuan {}", env!("CARGO_PKG_VERSION")));
        }
    }
    load_env();
    let config = Config::from_env()?;
    let settings = OverlaySettings {
        reverse: config.pair == LanguagePair::EnZh,
        transcript_size: Mutex::new(None),
    };
    let app = Arc::new(App::new(config)?);
    let controller = Controller::new(app.clone(), Source::SystemAudio);

    tauri::Builder::default()
        .manage(controller)
        .manage(settings)
        .invoke_handler(tauri::generate_handler![start, stop, is_running, is_reversed, engine, select_engine, set_overlay_mode])
        .setup(move |tauri_app| {
            let window = tauri_app.get_webview_window("main").expect("main window is in tauri.conf.json");
            place_top_right(&window)?;
            window.show()?;
            forward_events(tauri_app.handle().clone(), &app);
            Ok(())
        })
        .run(tauri::generate_context!())?;
    Ok(())
}

/// Settings come from a `.env` next to the app (how it's shipped to others), else the
/// workspace's `.env` (development), else the current directory.
fn load_env() {
    let exe = std::env::current_exe().ok();
    let beside_exe = exe.as_ref().and_then(|exe| Some(exe.parent()?.join(".env")));
    // A macOS package can keep its settings beside Xuan.app for easy updates.
    let beside_app = exe.as_ref().and_then(|exe| {
        let bundle = exe.parent()?.parent()?.parent()?;
        if bundle.extension()? != "app" {
            return None;
        }
        Some(bundle.parent()?.join(".env"))
    });
    let candidates = beside_exe.into_iter().chain(beside_app).chain([Path::new(env!("CARGO_MANIFEST_DIR")).join("../.env")]);
    for path in candidates {
        if dotenvy::from_path(&path).is_ok() {
            return;
        }
    }
    dotenvy::dotenv().ok();
}

/// Top-right corner of the screen the window is on, below the menu bar.
fn place_top_right(window: &WebviewWindow) -> tauri::Result<()> {
    let Some(monitor) = window.current_monitor()?.or(window.primary_monitor()?) else {
        return Ok(());
    };
    let area = monitor.work_area();
    let margin = (MARGIN * monitor.scale_factor()) as i32;
    let size = window.outer_size()?;
    let x = area.position.x + area.size.width as i32 - size.width as i32 - margin;
    let y = area.position.y + margin;
    window.set_position(PhysicalPosition::new(x, y))
}

/// Every pipeline event goes to the page as-is: the same JSON the web UI gets.
fn forward_events(handle: AppHandle, app: &App) {
    let mut events = app.events.subscribe();
    tauri::async_runtime::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    match &event {
                        xuan::event::Event::Status { detail, .. } => xuan::diagnostics::log(format_args!("[xuan] {detail}")),
                        xuan::event::Event::Error { message } => xuan::diagnostics::log(format_args!("[xuan] Error: {message}")),
                        _ => {}
                    }
                    let _ = handle.emit(EVENT, &event);
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            }
        }
    });
}
