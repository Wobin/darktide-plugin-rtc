//! Localhost-only monitor dashboard: a static HTML page, a JSON snapshot endpoint,
//! and a WebSocket that pushes live events + periodic snapshots.

use crate::monitor::{Monitor, Push};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    response::{Html, IntoResponse},
    routing::get,
    Json, Router,
};
use std::net::SocketAddr;
use tokio::sync::broadcast::error::RecvError;
use tracing::info;

pub async fn serve(addr: SocketAddr, monitor: Monitor) -> std::io::Result<()> {
    let app = Router::new()
        .route("/", get(index))
        .route("/api/state", get(state_handler))
        .route("/api/live", get(live_handler))
        .with_state(monitor);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    info!("Monitor dashboard listening on http://{addr}");
    axum::serve(listener, app).await
}

async fn index() -> Html<&'static str> {
    Html(include_str!("dashboard.html"))
}

async fn state_handler(State(monitor): State<Monitor>) -> impl IntoResponse {
    Json(monitor.snapshot())
}

async fn live_handler(ws: WebSocketUpgrade, State(monitor): State<Monitor>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, monitor))
}

async fn handle_socket(mut socket: WebSocket, monitor: Monitor) {
    // Send a full snapshot immediately so the page paints without waiting.
    let initial = Push::Snapshot(monitor.snapshot());
    if let Ok(txt) = serde_json::to_string(&initial) {
        if socket.send(Message::Text(txt)).await.is_err() {
            return;
        }
    }

    let mut rx = monitor.subscribe();
    loop {
        tokio::select! {
            push = rx.recv() => match push {
                Ok(push) => {
                    if let Ok(txt) = serde_json::to_string(&push) {
                        if socket.send(Message::Text(txt)).await.is_err() {
                            break;
                        }
                    }
                }
                Err(RecvError::Lagged(_)) => continue, // skipped some; keep going
                Err(RecvError::Closed) => break,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(_)) => {} // ignore client frames / pings
                _ => break,       // client closed or errored
            }
        }
    }
}
