//! Local web page: Start/Stop and live subtitles over a WebSocket.

use xuan::event::Event;
use xuan::session::Controller;
use axum::{
    Router,
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    response::{Html, IntoResponse},
    routing::get,
};
use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

const PAGE: &str = include_str!("../static/index.html");

pub async fn serve(controller: Arc<Controller>, port: u16) -> anyhow::Result<()> {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let router = Router::new()
        .route("/", get(|| async { Html(PAGE) }))
        .route("/ws", get(ws_upgrade))
        .with_state(controller);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("open http://{addr}");
    axum::serve(listener, router).await?;
    Ok(())
}

async fn ws_upgrade(ws: WebSocketUpgrade, State(controller): State<Arc<Controller>>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| client(socket, controller))
}

async fn client(socket: WebSocket, controller: Arc<Controller>) {
    let (mut tx, mut rx) = socket.split();
    let mut events = controller.events.subscribe();
    if send(&mut tx, &controller.engine()).await.is_err() {
        return;
    }
    let running = controller.is_running();
    let hello = Event::Status { running, detail: if running { "listening" } else { "idle" }.into() };
    if send(&mut tx, &hello).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(event) => if send(&mut tx, &event).await.is_err() { return },
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            },
            msg = rx.next() => match msg {
                Some(Ok(Message::Text(cmd))) => match cmd.as_str() {
                    "start" => controller.start(),
                    "stop" => controller.stop(),
                    "openrouter" | "hybrid" | "elevenlabs" => {
                        use xuan::config::Engine;
                        let engine = match cmd.as_str() { "openrouter" => Engine::OpenRouter, "hybrid" => Engine::Hybrid, _ => Engine::ElevenLabs };
                        if let Err(error) = controller.select(engine) {
                            let _ = send(&mut tx, &controller.engine()).await;
                            let _ = send(&mut tx, &Event::Error { message: error.to_string().into() }).await;
                        }
                    }
                    _ => {}
                },
                Some(Ok(_)) => {}
                _ => return,
            },
        }
    }
}

async fn send(
    tx: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    event: &Event,
) -> Result<(), axum::Error> {
    let json = serde_json::to_string(event).expect("events always serialize");
    tx.send(Message::Text(json.into())).await
}
