//! In-memory, thread-safe registry of signaling-layer activity, plus a broadcast
//! channel the dashboard subscribes to for live push. Everything here is
//! observation only - it never touches the signaling wire.

use matchbox_protocol::PeerId;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;

/// How many recent events to retain in the ring buffer (and replay to a new
/// dashboard connection).
const EVENT_RING_CAP: usize = 500;

fn epoch_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone, Serialize)]
pub struct PeerInfo {
    pub id: String,
    pub room: String,
    pub origin: String,
    /// Self-reported display label from the connect URL's ?n= query param (e.g. the
    /// player's character name). Empty if the client did not tag itself.
    pub label: String,
    /// Wall-clock connect time (epoch millis), for "connected for N" display.
    pub connected_at_ms: u64,
}

#[derive(Clone, Serialize)]
pub struct Event {
    pub ts_ms: u64,
    /// connect | disconnect | signal | keepalive
    pub kind: String,
    pub peer: Option<String>,
    pub room: Option<String>,
    pub detail: Option<String>,
}

#[derive(Clone, Default, Serialize)]
pub struct Counters {
    pub lifetime_connections: u64,
    pub signals_forwarded: u64,
    pub keepalives: u64,
    pub events_total: u64,
}

#[derive(Clone, Default, Serialize)]
pub struct Health {
    pub uptime_s: u64,
    pub cpu_percent: f32,
    pub mem_rss_bytes: u64,
    pub threads: u64,
}

#[derive(Clone, Serialize)]
pub struct RoomView {
    pub room: String,
    pub peers: Vec<PeerInfo>,
}

#[derive(Clone, Serialize)]
pub struct Snapshot {
    pub rooms: Vec<RoomView>,
    pub counters: Counters,
    pub health: Health,
    pub recent_events: Vec<Event>,
    pub peer_total: usize,
    pub room_total: usize,
}

/// What gets pushed over the dashboard WebSocket.
#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Push {
    Event(Event),
    Snapshot(Snapshot),
}

struct PendingConn {
    room: String,
    label: String,
}

struct Inner {
    start: Instant,
    pending: HashMap<SocketAddr, PendingConn>,
    peers: HashMap<String, PeerInfo>, // keyed by peer id string
    events: VecDeque<Event>,
    counters: Counters,
    health: Health,
}

#[derive(Clone)]
pub struct Monitor {
    inner: Arc<Mutex<Inner>>,
    tx: broadcast::Sender<Push>,
}

impl std::fmt::Debug for Monitor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Monitor")
    }
}

impl Default for Monitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Monitor {
    pub fn new() -> Self {
        let (tx, _rx) = broadcast::channel(1024);
        Self {
            inner: Arc::new(Mutex::new(Inner {
                start: Instant::now(),
                pending: HashMap::new(),
                peers: HashMap::new(),
                events: VecDeque::with_capacity(EVENT_RING_CAP),
                counters: Counters::default(),
                health: Health::default(),
            })),
            tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Push> {
        self.tx.subscribe()
    }

    /// Record + ring-buffer an event, then broadcast it. Caller must NOT hold the
    /// lock; this takes it briefly and drops it before broadcasting.
    fn emit(&self, ev: Event) {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.counters.events_total += 1;
            if inner.events.len() == EVENT_RING_CAP {
                inner.events.pop_front();
            }
            inner.events.push_back(ev.clone());
        }
        let _ = self.tx.send(Push::Event(ev));
    }

    /// A websocket upgrade was requested; remember which room (and self-tag label)
    /// this origin asked for.
    pub fn note_request(&self, origin: SocketAddr, room: String, label: String) {
        let mut inner = self.inner.lock().unwrap();
        inner.pending.insert(origin, PendingConn { room, label });
    }

    /// The origin was assigned a peer id - it is now a connected signaling peer.
    pub fn assign(&self, origin: SocketAddr, peer_id: PeerId) {
        let (room, label, id) = {
            let mut inner = self.inner.lock().unwrap();
            let pending = inner.pending.remove(&origin);
            let room = pending.as_ref().map(|p| p.room.clone()).unwrap_or_default();
            let label = pending.map(|p| p.label).unwrap_or_default();
            let id = peer_id.to_string();
            inner.counters.lifetime_connections += 1;
            inner.peers.insert(
                id.clone(),
                PeerInfo {
                    id: id.clone(),
                    room: room.clone(),
                    origin: origin.to_string(),
                    label: label.clone(),
                    connected_at_ms: epoch_millis(),
                },
            );
            (room, label, id)
        };
        self.emit(Event {
            ts_ms: epoch_millis(),
            kind: "connect".into(),
            peer: Some(id),
            room: Some(room),
            detail: Some(if label.is_empty() {
                origin.to_string()
            } else {
                format!("{label} @ {origin}")
            }),
        });
    }

    pub fn disconnect(&self, peer_id: PeerId) {
        let id = peer_id.to_string();
        let room = {
            let mut inner = self.inner.lock().unwrap();
            inner.peers.remove(&id).map(|p| p.room)
        };
        self.emit(Event {
            ts_ms: epoch_millis(),
            kind: "disconnect".into(),
            peer: Some(id),
            room,
            detail: None,
        });
    }

    pub fn signal(&self, from: PeerId, to: PeerId) {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.counters.signals_forwarded += 1;
        }
        self.emit(Event {
            ts_ms: epoch_millis(),
            kind: "signal".into(),
            peer: Some(from.to_string()),
            room: None,
            detail: Some(format!("-> {}", to)),
        });
    }

    pub fn keepalive(&self, _from: PeerId) {
        // KeepAlives are frequent and low-signal; count them but don't ring-buffer.
        let mut inner = self.inner.lock().unwrap();
        inner.counters.keepalives += 1;
    }

    pub fn set_health(&self, health: Health) {
        let mut inner = self.inner.lock().unwrap();
        inner.health = health;
    }

    pub fn snapshot(&self) -> Snapshot {
        let inner = self.inner.lock().unwrap();
        let mut by_room: HashMap<String, Vec<PeerInfo>> = HashMap::new();
        for p in inner.peers.values() {
            by_room.entry(p.room.clone()).or_default().push(p.clone());
        }
        let mut rooms: Vec<RoomView> = by_room
            .into_iter()
            .map(|(room, mut peers)| {
                peers.sort_by(|a, b| a.connected_at_ms.cmp(&b.connected_at_ms));
                RoomView { room, peers }
            })
            .collect();
        rooms.sort_by(|a, b| a.room.cmp(&b.room));

        let mut uptime_health = inner.health.clone();
        uptime_health.uptime_s = inner.start.elapsed().as_secs();

        Snapshot {
            peer_total: inner.peers.len(),
            room_total: rooms.len(),
            rooms,
            counters: inner.counters.clone(),
            health: uptime_health,
            recent_events: inner.events.iter().cloned().collect(),
        }
    }

    /// Push a fresh snapshot to all dashboard subscribers (called by the health
    /// sampler on a timer so the room table / health refresh without polling).
    pub fn broadcast_snapshot(&self) {
        let snap = self.snapshot();
        let _ = self.tx.send(Push::Snapshot(snap));
    }
}

// ── process health sampling (Linux /proc; graceful zero on other targets) ──────

/// Read VmRSS (bytes) and Threads from /proc/self/status.
#[cfg(target_os = "linux")]
fn read_status() -> (u64, u64) {
    let mut rss = 0u64;
    let mut threads = 0u64;
    if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
        for line in s.lines() {
            if let Some(v) = line.strip_prefix("VmRSS:") {
                rss = v.trim().split_whitespace().next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0) * 1024;
            } else if let Some(v) = line.strip_prefix("Threads:") {
                threads = v.trim().parse::<u64>().unwrap_or(0);
            }
        }
    }
    (rss, threads)
}

/// Sum of utime+stime (clock ticks) from /proc/self/stat.
#[cfg(target_os = "linux")]
fn read_cpu_ticks() -> u64 {
    if let Ok(s) = std::fs::read_to_string("/proc/self/stat") {
        // Fields after the (comm) parenthesised name; utime=14, stime=15 (1-based).
        if let Some(close) = s.rfind(')') {
            let rest: Vec<&str> = s[close + 1..].split_whitespace().collect();
            // rest[0] is field 3 (state); utime is field 14 => rest[11], stime => rest[12].
            let utime = rest.get(11).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let stime = rest.get(12).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            return utime + stime;
        }
    }
    0
}

#[cfg(not(target_os = "linux"))]
fn read_status() -> (u64, u64) {
    (0, 0)
}

#[cfg(not(target_os = "linux"))]
fn read_cpu_ticks() -> u64 {
    0
}

/// Spawn a background task that samples process health every 2s and pushes a
/// fresh snapshot to dashboard subscribers.
pub fn spawn_health_sampler(monitor: Monitor) {
    tokio::spawn(async move {
        // USER_HZ is 100 on essentially all Linux x86_64 configs.
        const USER_HZ: f64 = 100.0;
        let interval = std::time::Duration::from_secs(2);
        let mut prev_ticks = read_cpu_ticks();
        let mut ticker = tokio::time::interval(interval);
        loop {
            ticker.tick().await;
            let (rss, threads) = read_status();
            let now_ticks = read_cpu_ticks();
            let delta = now_ticks.saturating_sub(prev_ticks);
            prev_ticks = now_ticks;
            let cpu = (delta as f64 / (USER_HZ * interval.as_secs_f64()) * 100.0) as f32;
            monitor.set_health(Health {
                uptime_s: 0, // filled in by snapshot() from the monotonic start
                cpu_percent: cpu,
                mem_rss_bytes: rss,
                threads,
            });
            monitor.broadcast_snapshot();
        }
    });
}
