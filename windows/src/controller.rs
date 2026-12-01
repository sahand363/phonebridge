//! Connect / disconnect flow, run off the UI thread.
//!
//! Connect: find phone -> (install app) -> start phone app -> adb forward ->
//! check the phone proxy answers -> Wintun + routes -> look up public IP.
//! While connected, a watchdog drops the tunnel as soon as the phone or its
//! app goes away, so the PC never sits on a dead default route.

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
    Error(String),
}

pub struct State {
    pub phase: Phase,
    pub phone: Option<String>,
    pub public_ip: Option<(String, String)>,
}

pub struct Controller {
    pub state: Arc<Mutex<State>>,
    tunnel: Arc<Mutex<Option<Tunnel>>>,
    generation: Arc<Mutex<u64>>,
}

impl Controller {
    pub fn new() -> Self {
        Controller {
            state: Arc::new(Mutex::new(State { phase: Phase::Idle, phone: None, public_ip: None })),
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
            let result = connect_flow(&state, &tunnel);
            let current = *generation.lock().unwrap() == gen;
            match result {
                Ok(serial) if current => {
                    set(&state, Phase::Connected);
                    let st = state.clone();
                    std::thread::spawn(move || {
                        let ip = crate::ipinfo::lookup();
                        st.lock().unwrap().public_ip = ip;
                    });
                    watchdog(serial, state, tunnel, generation, gen);
                }
                Ok(_) => {}
                Err(e) => {
                    if let Some(mut t) = tunnel.lock().unwrap().take() {
                        t.stop();
                    }
                    adb::remove_forward(PHONE_PORT);
                    if current {
                        set(&state, Phase::Error(e));
                    }
                }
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
        DeviceState::None => {
            return Err("No phone found. Plug it in with USB and turn on USB debugging (Developer options).".into())
        }
    };
    let model = adb::model(&serial);
    state.lock().unwrap().phone = Some(model.clone());

    if !adb::is_installed(&serial) {
        let Some(apk) = adb::bundled_apk() else {
            return Err("Install the PhoneBridge app on your phone first.".into());
        };
        set(state, Phase::Working(format!("Installing PhoneBridge on {model}…")));
        adb::install(&serial, &apk).map_err(|e| format!("Could not install the phone app: {e}"))?;
    }

    set(state, Phase::Working(format!("Linking to {model}…")));
    adb::forward(&serial, PHONE_PORT).map_err(|e| format!("adb forward failed: {e}"))?;

    if !phone_proxy_ok() {
        set(state, Phase::Working("Starting PhoneBridge on your phone…".into()));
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
            return Err("The phone app did not start. Open PhoneBridge on the phone and tap Start.".into());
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

fn watchdog(
    serial: String,
    state: Arc<Mutex<State>>,
    tunnel: Arc<Mutex<Option<Tunnel>>>,
    generation: Arc<Mutex<u64>>,
    gen: u64,
) {
    let mut misses = 0;
    loop {
        std::thread::sleep(Duration::from_secs(2));
        if *generation.lock().unwrap() != gen {
            return; // user disconnected or reconnected
        }
        let exited = tunnel.lock().unwrap().as_ref().and_then(|t| t.exited());
        let problem = if let Some(reason) = exited {
            Some(format!("Connection stopped: {reason}"))
        } else if !adb::is_present(&serial) {
            Some("Phone disconnected.".to_string())
        } else if !phone_proxy_ok() {
            misses += 1;
            (misses >= 3).then(|| "The phone app stopped. Open PhoneBridge on the phone.".to_string())
        } else {
            misses = 0;
            None
        };
        if let Some(msg) = problem {
            if *generation.lock().unwrap() != gen {
                return;
            }
            if let Some(mut t) = tunnel.lock().unwrap().take() {
                t.stop();
            }
            adb::remove_forward(PHONE_PORT);
            let mut s = state.lock().unwrap();
            s.phase = Phase::Error(msg);
            s.public_ip = None;
            return;
        }
    }
}
