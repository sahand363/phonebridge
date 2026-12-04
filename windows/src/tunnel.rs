//! The Windows side of the bridge: a Wintun adapter whose packets tun2proxy
//! turns into SOCKS5 connections to 127.0.0.1:PHONE_PORT (adb-forwarded to the
//! phone app). The routes and DNS are set here, not by tun2proxy's `setup`,
//! because the PC may have no other network at all (no default gateway).
//!
//! Safety net: the routes are bound to the Wintun adapter and are not
//! persistent, so when the adapter goes away (Disconnect, app closed or
//! crashed) Windows removes them and the PC's own network is untouched.

use std::net::SocketAddr;
use std::os::raw::c_void;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use tun2proxy::{ArgDns, Args, CancellationToken, ProxyParameters};

/// Gateway of tun2proxy's adapter (tproxy-config TUN_GATEWAY). It is also the
/// adapter's DNS server: tun2proxy rewrites DNS sent to a private address to
/// DNS_SERVER and carries it as DNS-over-TCP through the phone, so names
/// resolve to REAL addresses on the phone's VPN (no 198.18.x fake IPs, which
/// broke apps such as X1 that resolve and pin a server address first).
const TUN_GATEWAY: &str = "10.0.0.1";
const DNS_SERVER: [u8; 4] = [1, 1, 1, 1];

/// Interface metric of our adapter. One real 0.0.0.0/0 route (not the 0/1 +
/// 128/1 split) at a low metric: it beats Wi-Fi/Ethernet (metric 5+), while a
/// VPN client on top of us (X1/Xray TUN, metric 0) still wins, and Xray's
/// "autoOutboundsInterface: auto", which only looks at /0 routes, can find us.
const IF_METRIC: &str = "metric=2";

pub static TX: AtomicU64 = AtomicU64::new(0);
pub static RX: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn traffic_cb(status: *const tun2proxy::TrafficStatus, _ctx: *mut c_void) {
    if let Some(s) = unsafe { status.as_ref() } {
        TX.store(s.tx, Ordering::Relaxed);
        RX.store(s.rx, Ordering::Relaxed);
    }
}

pub struct Tunnel {
    token: CancellationToken,
    thread: Option<JoinHandle<()>>,
    exited: mpsc::Receiver<String>,
}

impl Tunnel {
    pub fn start(port: u16, udpgw_port: u16) -> Result<Tunnel, String> {
        let proxy = ProxyParameters::try_from(format!("socks5://127.0.0.1:{port}").as_str())
            .map_err(|e| format!("bad proxy address: {e}"))?;
        let mut args = Args::default();
        args.proxy(proxy);
        args.tun(crate::ADAPTER.to_string());
        args.dns(ArgDns::OverTcp);
        args.dns_addr(std::net::IpAddr::from(DNS_SERVER));
        args.setup(false);
        args.udpgw_server(SocketAddr::from(([127, 0, 0, 1], udpgw_port)));
        args.max_sessions = 4000;
        args.verbosity(log::LevelFilter::Warn);

        unsafe { tun2proxy::tun2proxy_set_traffic_status_callback(1, Some(traffic_cb), std::ptr::null_mut()) };

        let token = CancellationToken::new();
        let (tx, exited) = mpsc::channel::<String>();
        let tok = token.clone();
        let thread = std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = tx.send(format!("runtime: {e}"));
                    return;
                }
            };
            let res = rt.block_on(tun2proxy::general_run_async(args, tun2proxy::DEFAULT_MTU, false, tok));
            let _ = tx.send(match res {
                Ok(_) => "stopped".into(),
                Err(e) => e.to_string(),
            });
        });

        let mut tunnel = Tunnel { token, thread: Some(thread), exited };

        // Wait for the adapter to appear, then route everything into it.
        let mut ready = false;
        for _ in 0..60 {
            if let Ok(msg) = tunnel.exited.try_recv() {
                tunnel.stop();
                return Err(format!("Could not create the network adapter: {msg}. Is wintun.dll next to PolNet.exe?"));
            }
            if netsh(&["interface", "ipv4", "set", "interface", crate::ADAPTER, IF_METRIC, "forwarding=disabled"]).is_ok() {
                ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if !ready {
            tunnel.stop();
            return Err("The network adapter did not come up.".into());
        }
        // A previous run that was killed (End task, crash) can leave the adapter
        // and its routes behind; adding them again fails with "The object
        // already exists". Clear them first, and treat "exists" as success.
        remove_routes();
        let steps: [&[&str]; 2] = [
            &["interface", "ipv4", "add", "route", "0.0.0.0/0", crate::ADAPTER, TUN_GATEWAY, "metric=1", "store=active"],
            &["interface", "ipv4", "set", "dnsservers", crate::ADAPTER, "static", TUN_GATEWAY, "register=none", "validate=no"],
        ];
        for step in steps {
            // The adapter's address can land a moment after the adapter.
            let mut last = Ok(());
            for _ in 0..12 {
                last = netsh(step);
                if let Err(e) = &last {
                    let l = e.to_lowercase();
                    if l.contains("already exists") || l.contains("object exists") {
                        last = Ok(());
                    }
                }
                if last.is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            if let Err(e) = last {
                tunnel.stop();
                return Err(format!("Routing setup failed: {e}"));
            }
        }
        let _ = hidden("ipconfig", &["/flushdns"]);
        Ok(tunnel)
    }

    /// Some(reason) once the tunnel has stopped on its own.
    pub fn exited(&self) -> Option<String> {
        self.exited.try_recv().ok()
    }

    pub fn stop(&mut self) {
        remove_routes();
        self.token.cancel();
        if let Some(t) = self.thread.take() {
            // tun2proxy force-exits within ~2 s; don't hang the UI longer.
            let deadline = std::time::Instant::now() + Duration::from_secs(4);
            while !t.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let _ = hidden("ipconfig", &["/flushdns"]);
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Removes our default route, and the 0/1 + 128/1 split routes of older
/// versions, if they exist (errors ignored).
pub fn remove_routes() {
    for prefix in ["0.0.0.0/0", "0.0.0.0/1", "128.0.0.0/1"] {
        let _ = netsh(&["interface", "ipv4", "delete", "route", prefix, crate::ADAPTER, TUN_GATEWAY]);
        let _ = netsh(&["interface", "ipv4", "delete", "route", prefix, crate::ADAPTER]);
    }
}

fn netsh(args: &[&str]) -> Result<(), String> {
    hidden("netsh", args)
}

fn hidden(program: &str, args: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{} {}",
            String::from_utf8_lossy(&out.stdout).trim(),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}
