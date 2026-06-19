// Drop-in replacement for matchbox_server, used by Darktide's RTC plugin, with a
// built-in localhost monitor dashboard. The signaling half is vendored verbatim
// from matchbox_server 0.11.0 (MIT OR Apache-2.0) so client pairing is unchanged;
// the monitor half only observes.

mod args;
mod dashboard;
mod monitor;
mod state;
mod topology;

use crate::{
    monitor::Monitor,
    state::{RequestedRoom, RoomId, ServerState},
    topology::MatchmakingDemoTopology,
};
use args::Args;
use axum::{http::StatusCode, response::IntoResponse, routing::get};
use clap::Parser;
use matchbox_signaling::SignalingServerBuilder;
use tracing::info;
use tracing_subscriber::prelude::*;

fn setup_logging() {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "rtc_monitor_server=info,tower_http=debug".into()),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .compact()
                .with_file(false)
                .with_target(false),
        )
        .init();
}

#[tokio::main]
async fn main() {
    setup_logging();
    let args = Args::parse();

    let monitor = Monitor::new();
    monitor::spawn_health_sampler(monitor.clone());

    // Dashboard runs on its own (localhost) listener, sharing the monitor.
    {
        let monitor = monitor.clone();
        let dash_addr = args.dashboard;
        tokio::spawn(async move {
            if let Err(e) = dashboard::serve(dash_addr, monitor).await {
                tracing::error!("dashboard server stopped: {e}");
            }
        });
    }

    info!("Signaling server: {}", args.host);
    info!("Monitor dashboard: http://{} (localhost only - SSH-tunnel to view)", args.dashboard);

    let state = ServerState::with_monitor(monitor);
    let server = SignalingServerBuilder::new(args.host, MatchmakingDemoTopology, state.clone())
        .on_connection_request({
            let mut state = state.clone();
            move |connection| {
                let room_id = RoomId(connection.path.clone().unwrap_or_default());
                let next = connection
                    .query_params
                    .get("next")
                    .and_then(|next| next.parse::<usize>().ok());
                // Optional self-tag for the dashboard (already URL-decoded by axum's
                // Query extractor). Does not affect the room / pairing.
                let label = connection
                    .query_params
                    .get("n")
                    .cloned()
                    .unwrap_or_default();
                state
                    .monitor
                    .note_request(connection.origin, room_id.0.clone(), label);
                let room = RequestedRoom { id: room_id, next };
                state.add_waiting_client(connection.origin, room);
                Ok(true) // allow all clients
            }
        })
        .on_id_assignment({
            let mut state = state.clone();
            move |(origin, peer_id)| {
                info!("Client connected {origin:?}: {peer_id:?}");
                state.monitor.assign(origin, peer_id);
                state.assign_id_to_waiting_client(origin, peer_id);
            }
        })
        .cors()
        .trace()
        .mutate_router(|router| router.route("/health", get(health_handler)))
        .build();
    server
        .serve()
        .await
        .expect("Unable to run signaling server, is it already running?")
}

pub async fn health_handler() -> impl IntoResponse {
    StatusCode::OK
}
