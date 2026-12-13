//! Floating subtitle overlay: a small always-on-top window that runs the xuan pipeline.

// No console window behind the overlay on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{path::Path, sync::Arc};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, State, WebviewWindow};
use tokio::sync::broadcast::error::RecvError;
use xuan::config::Config;
use xuan::session::{App, Controller, Source};

/// Gap between the overlay and the screen edges, in logical pixels.
const MARGIN: f64 = 16.0;
const EVENT: &str = "xuan://event";

#[tauri::command]
async fn start(controller: State<'_, Arc<Controller>>) -> Result<(), ()> {
    controller.start();
    Ok(())
}

#[tauri::command]
async fn stop(controller: State<'_, Arc<Controller>>) -> Result<(), ()> {
    controller.stop();
    Ok(())
}

#[tauri::command]
fn is_running(controller: State<'_, Arc<Controller>>) -> bool {
    controller.is_running()
}

fn main() -> anyhow::Result<()> {
    load_env();
    let app = Arc::new(App::new(Config::from_env()?)?);
    let controller = Controller::new(app.clone(), Source::SystemAudio);

    tauri::Builder::default()
        .manage(controller)
        .invoke_handler(tauri::generate_handler![start, stop, is_running])
        .setup(move |tauri_app| {
            let window = tauri_app.get_webview_window("main").expect("main window is in tauri.conf.json");
            place_top_right(&window)?;
            window.show()?;
            forward_events(tauri_app.handle().clone(), &app);
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                app.llm.warm_up().await;
                // Fill the status bar before the first recording.
                xuan::health::report_once(&app).await;
            });
            Ok(())
        })
        .run(tauri::generate_context!())?;
    Ok(())
}

/// Settings come from a `.env` next to the app (how it's shipped to others), else the
/// workspace's `.env` (development), else the current directory.
fn load_env() {
    let beside_exe = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join(".env")));
    let candidates = beside_exe.into_iter().chain([Path::new(env!("CARGO_MANIFEST_DIR")).join("../.env")]);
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
                    let _ = handle.emit(EVENT, &event);
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            }
        }
    });
}
