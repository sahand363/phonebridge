//! Connect / disconnect flow, run off the UI thread.
//!
//! Connect: find phone -> (install app) -> start phone app -> adb forward ->
//! check the phone proxy answers -> Wintun + routes -> look up public IP.
//! While connected, a watchdog first tries to heal (re-forward, restart the
//! phone app); if that fails it drops the tunnel so the PC never sits on a dead
//! default route, and the controller keeps retrying until the user taps Stop.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::adb::{self, DeviceState};
use crate::tunnel::Tunnel;
use crate::{PHONE_PORT, UDPGW_PORT};

#[derive(Clone, PartialEq)]
pub enum Phase {
    Idle,
    Working(String),
    Connected,
    #[allow(dead_code)]
    Error(String),
    /// Lost or failed; trying again automatically until the user stops it.
    Retrying(String),
}

/// Seconds to wait before retry number n (1-based): quick at first, then
/// once a minute.
fn retry_delay(n: u32) -> u64 {
    match n {
        1 => 5,
        2 => 15,
        3 => 30,
        _ => 60,
    }
}

pub struct State {
    pub phase: Phase,
    pub phone: Option<String>,
    pub public_ip: Option<(String, String)>,
    /// Version of the app on the phone, once seen.
    pub phone_version: Option<String>,
}

pub struct Controller {
    pub state: Arc<Mutex<State>>,
    tunnel: Arc<Mutex<Option<Tunnel>>>,
    generation: Arc<Mutex<u64>>,
}

impl Controller {
    pub fn new() -> Self {
        Controller {
            state: Arc::new(Mutex::new(State { phase: Phase::Idle, phone: None, public_ip: None, phone_version: None })),
            tunnel: Arc::new(Mutex::new(None)),
            generation: Arc::new(Mutex::new(0)),
        }
    }

    pub fn phase(&self) -> Phase {
        self.state.lock().unwrap().phase.clone()
    }

    pub fn connect(&self) {
        let gen = {
            let mut g = self.generation.lock().unwrap();
            *g += 1;
            *g
        };
        let state = self.state.clone();
        let tunnel = self.tunnel.clone();
        let generation = self.generation.clone();
        set(&state, Phase::Working("Looking for your phone…".into()));
        std::thread::spawn(move || {
            let alive = |generation: &Arc<Mutex<u64>>| *generation.lock().unwrap() == gen;
            let mut attempt: u32 = 0;
            loop {
                let reason = match connect_flow(&state, &tunnel) {
                    Ok(serial) => {
                        if !alive(&generation) {
                            return;
                        }
                        attempt = 0;
                        set(&state, Phase::Connected);
                        let st = state.clone();
                        std::thread::spawn(move || {
                            let ip = crate::ipinfo::lookup();
                            st.lock().unwrap().public_ip = ip;
                        });
                        match watchdog(&serial, &state, &tunnel, &generation, gen) {
                            Some(r) => r,
                            None => return, // user disconnected or reconnected
                        }
                    }
                    Err(e) => e,
                };
                if let Some(mut t) = tunnel.lock().unwrap().take() {
                    t.stop();
                }
                adb::remove_forward(PHONE_PORT);
                if !alive(&generation) {
                    return;
                }
                state.lock().unwrap().public_ip = None;

                attempt += 1;
                // Second failure in a row: kick the USB link / adb server, the
                // software version of re-plugging the cable.
                if attempt % 2 == 0 {
                    set(&state, Phase::Working("Resetting the USB link…".into()));
                    adb::reset();
                }
                let mut left = retry_delay(attempt);
                while left > 0 {
                    if !alive(&generation) {
                        return;
                    }
                    set(&state, Phase::Retrying(format!("{reason}\nRetrying in {left}s…")));
                    std::thread::sleep(Duration::from_secs(1));
                    left -= 1;
                }
                if !alive(&generation) {
                    return;
                }
                set(&state, Phase::Working("Reconnecting…".into()));
            }
        });
    }

    pub fn disconnect(&self) {
        *self.generation.lock().unwrap() += 1;
        set(&self.state, Phase::Working("Disconnecting…".into()));
        let state = self.state.clone();
        let tunnel = self.tunnel.clone();
        std::thread::spawn(move || {
            if let Some(mut t) = tunnel.lock().unwrap().take() {
                t.stop();
            }
            adb::remove_forward(PHONE_PORT);
            let mut s = state.lock().unwrap();
            s.phase = Phase::Idle;
            s.public_ip = None;
        });
    }

    /// Called when the window closes.
    pub fn shutdown(&self) {
        *self.generation.lock().unwrap() += 1;
        if let Some(mut t) = self.tunnel.lock().unwrap().take() {
            t.stop();
        }
        adb::remove_forward(PHONE_PORT);
    }
}

fn set(state: &Arc<Mutex<State>>, phase: Phase) {
    state.lock().unwrap().phase = phase;
}

fn connect_flow(state: &Arc<Mutex<State>>, tunnel: &Arc<Mutex<Option<Tunnel>>>) -> Result<String, String> {
    let serial = match adb::find_device()? {
        DeviceState::Ready(s) => s,
        DeviceState::Unauthorized => {
            return Err("Tap \"Allow\" on the USB debugging prompt on your phone, then connect again.".into())
        }
        DeviceState::Offline => {
            adb::reset();
            return Err("The USB link to the phone was stuck. Reset it, trying again.".into());
        }
        DeviceState::None => {
            return Err("No phone found. Plug it in with USB and turn on USB debugging (Developer options).".into())
        }
    };
    let model = adb::model(&serial);
    state.lock().unwrap().phone = Some(model.clone());

    adb::remove_old_app(&serial);
    let installed = adb::installed_version(&serial);
    let outdated = installed.as_deref() != Some(crate::VERSION);
    if outdated {
        match adb::bundled_apk() {
            Some(apk) => {
                let what = if installed.is_some() { "Updating" } else { "Installing" };
                set(state, Phase::Working(format!("{what} PolNet on {model}…")));
                adb::install(&serial, &apk).map_err(|e| format!("Could not install the phone app: {e}"))?;
            }
            None if installed.is_none() => return Err("Install the PolNet app on your phone first.".into()),
            None => {}
        }
    }
    state.lock().unwrap().phone_version = adb::installed_version(&serial);

    adb::keep_alive(&serial);

    set(state, Phase::Working(format!("Linking to {model}…")));
    adb::forward(&serial, PHONE_PORT).map_err(|e| format!("adb forward failed: {e}"))?;

    if !phone_proxy_ok() {
        set(state, Phase::Working("Starting PolNet on your phone…".into()));
        adb::start_app(&serial).map_err(|e| format!("Could not open the phone app: {e}"))?;
        let mut ok = false;
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(250));
            if phone_proxy_ok() {
                ok = true;
                break;
            }
        }
        if !ok {
            return Err("The phone app did not start. Open PolNet on the phone and tap Start.".into());
        }
    }

    set(state, Phase::Working("Bringing up the connection…".into()));
    let t = Tunnel::start(PHONE_PORT, UDPGW_PORT)?;
    *tunnel.lock().unwrap() = Some(t);
    Ok(serial)
}

/// SOCKS5 greeting through the forwarded port: proves adb forward works and
/// the phone app is listening.
fn phone_proxy_ok() -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], PHONE_PORT));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_millis(800)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_millis(1500)));
    if s.write_all(&[5, 1, 0]).is_err() {
        return false;
    }
    let mut buf = [0u8; 2];
    s.read_exact(&mut buf).is_ok() && buf == [5, 0]
}

/// End-to-end check: through the phone proxy (and so the phone's VPN), fetch
/// Google's connectivity-check page and expect "204". Catches the case where
/// the phone app answers but nothing actually gets through.
fn internet_ok() -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], PHONE_PORT));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    let host = b"connectivitycheck.gstatic.com";
    let mut req = vec![5, 1, 0, 5, 1, 0, 3, host.len() as u8];
    req.extend_from_slice(host);
    req.extend_from_slice(&80u16.to_be_bytes());
    if s.write_all(&req).is_err() {
        return false;
    }
    let mut greet = [0u8; 2];
    let mut rep = [0u8; 10];
    if s.read_exact(&mut greet).is_err() || greet != [5, 0] {
        return false;
    }
    if s.read_exact(&mut rep).is_err() || rep[1] != 0 {
        return false;
    }
    let http = b"GET /generate_204 HTTP/1.1\r\nHost: connectivitycheck.gstatic.com\r\nConnection: close\r\n\r\n";
    if s.write_all(http).is_err() {
        return false;
    }
    let mut buf = [0u8; 64];
    let mut got = 0;
    while got < 12 {
        match s.read(&mut buf[got..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => got += n,
        }
    }
    String::from_utf8_lossy(&buf[..got]).contains(" 204")
}

/// Watches a live connection. Returns None when the user disconnected or
/// reconnected, or Some(reason) when the connection is lost for good.
fn watchdog(
    serial: &str,
    state: &Arc<Mutex<State>>,
    tunnel: &Arc<Mutex<Option<Tunnel>>>,
    generation: &Arc<Mutex<u64>>,
    gen: u64,
) -> Option<String> {
    let mut misses = 0;
    let mut tick: u32 = 0;
    let mut net_fails = 0;
    loop {
        std::thread::sleep(Duration::from_secs(2));
        tick += 1;
        if *generation.lock().unwrap() != gen {
            return None;
        }
        let exited = tunnel.lock().unwrap().as_ref().and_then(|t| t.exited());
        if let Some(reason) = exited {
            return Some(format!("Connection stopped: {reason}"));
        }
        if !adb::is_present(serial) {
            return Some("Phone disconnected.".to_string());
        }
        if phone_proxy_ok() {
            if misses > 0 {
                set(state, Phase::Connected);
            }
            misses = 0;
            // Every ~20s (every ~6s while failing) check that traffic really
            // gets through. The phone app can answer while its network or the
            // VPN behind it has silently stalled (often after the phone sleeps).
            let every = if net_fails > 0 { 3 } else { 10 };
            if tick % every == 0 {
                if internet_ok() {
                    if net_fails > 0 {
                        set(state, Phase::Connected);
                    }
                    net_fails = 0;
                } else {
                    net_fails += 1;
                    if net_fails == 2 {
                        set(state, Phase::Working("No internet through the phone, waking it…".into()));
                        adb::wake(serial);
                        adb::keep_alive(serial);
                    }
                    if net_fails >= 5 {
                        // Same as the manual fix: drop everything and connect again.
                        adb::wake(serial);
                        return Some("No internet through the phone. Reconnecting.".to_string());
                    }
                }
            }
            if *generation.lock().unwrap() != gen {
                return None;
            }
            continue;
        }
        misses += 1;
        // The phone (or its battery saver) killed the app: keep the tunnel,
        // re-link and reopen the app, and give it a few seconds to come back.
        if misses == 2 || misses == 5 {
            set(state, Phase::Working("Phone app stopped, restarting it…".into()));
            let _ = adb::forward(serial, PHONE_PORT);
            adb::keep_alive(serial);
            let _ = adb::start_app(serial);
        }
        if misses >= 8 {
            return Some("The phone app stopped and could not be restarted.".to_string());
        }
    }
}
