# rtc-monitor-server

A drop-in replacement for the stock `matchbox_server` that Darktide's RTC plugin
signals through, with a built-in **live connection monitor dashboard**.

The signaling half is vendored verbatim from `matchbox_server` 0.11.0
(MIT OR Apache-2.0, Johan Helsing) — room-keyed full-mesh matchmaking — so the
Darktide RTC client (`matchbox_socket` 0.11) pairs **exactly** as before. The
monitor half only observes; it never touches the signaling wire.

## What you can see

Signaling-layer facts only:

- **Rooms & peers** — active rooms (the `rtc_<host_peer_id>` channels), the peers
  in each, their peer ids, origin IP:port, and how long they've been connected.
- **Event log** — live connect / disconnect / signal events, timestamped.
- **Throughput** — lifetime connections, signaling messages forwarded, keep-alives,
  and a signals/interval sparkline.
- **Process health** — uptime, CPU %, RSS memory, thread count (read from `/proc`).

> What you **cannot** see: the actual messages party members exchange (havoc orders).
> Once peers pair, that traffic is peer-to-peer WebRTC and never reaches the server.
> Use the `Havoc Auspex Trace` client mod for payload-level visibility.

## Build (on the Linux server)

```sh
cargo build --release
# binary: target/release/rtc-monitor-server
```

## Run

```sh
# signaling on the same addr your old matchbox_server used (default 0.0.0.0:3536),
# dashboard on localhost only.
./rtc-monitor-server --host 0.0.0.0:3536 --dashboard 127.0.0.1:8787
```

Both can also be set via env (`HOST`, `DASHBOARD`) and `RUST_LOG` controls log level.

## View the dashboard

It binds localhost and has **no authentication** — reach it over an SSH tunnel:

```sh
ssh -L 8787:127.0.0.1:8787 you@your-server
# then open http://localhost:8787 in your browser
```

## Finding what the old server bound

To make this a true drop-in, point `--host` at whatever `matchbox_server` currently
binds (so your TLS reverse proxy keeps forwarding to it). On the server:

```sh
# what's listening, and which process
sudo ss -tlnp | grep -i -E '3536|matchbox'
# if it's a systemd service, inspect the unit's ExecStart for the bind arg
systemctl cat matchbox 2>/dev/null || systemctl list-units | grep -i matchbox
# reverse proxy upstream (nginx/caddy) - confirms the internal port
sudo grep -RniE 'darktide|dpdns|3536|proxy_pass|reverse_proxy' /etc/nginx /etc/caddy 2>/dev/null
```

If it's the matchbox default, `0.0.0.0:3536` already matches and no change is needed.

## Deploy

Swap the binary in for the old `matchbox_server` (e.g. update the systemd unit's
`ExecStart` to this binary + flags, or replace the file and restart the service).
The wire protocol is identical, so connected clients reconnect seamlessly.
