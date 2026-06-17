use clap::Parser;
use std::net::SocketAddr;

#[derive(Parser, Debug)]
#[clap(name = "rtc-monitor-server", rename_all = "kebab-case", rename_all_env = "screaming-snake")]
pub struct Args {
    /// Address the signaling server binds. Must match what the old matchbox_server
    /// bound (and what your TLS reverse proxy forwards to). matchbox default is
    /// 0.0.0.0:3536.
    #[clap(long, default_value = "0.0.0.0:3536", env)]
    pub host: SocketAddr,

    /// Address the monitor dashboard binds. Keep this on localhost and reach it
    /// over an SSH tunnel - it exposes connection details and has no auth.
    #[clap(long, default_value = "127.0.0.1:8787", env)]
    pub dashboard: SocketAddr,
}
