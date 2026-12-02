//! Thin wrapper around the bundled adb.exe (adb\adb.exe next to the app,
//! falling back to adb on PATH). Every call runs without a console window.

use std::path::PathBuf;
use std::process::Command;

pub const PACKAGE: &str = "com.sahfar.phonebridge";

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn adb_path() -> PathBuf {
    let bundled = exe_dir().join("adb").join(if cfg!(windows) { "adb.exe" } else { "adb" });
    if bundled.exists() {
        bundled
    } else {
        PathBuf::from("adb")
    }
}

/// Path of the phone APK shipped next to the exe, if any.
pub fn bundled_apk() -> Option<PathBuf> {
    let p = exe_dir().join("PhoneBridge.apk");
    p.exists().then_some(p)
}

fn run(args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new(adb_path());
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("Could not run adb ({e}). Keep the adb folder next to PhoneBridge.exe."))?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        Err(format!("{}{}", stdout.trim(), stderr.trim()))
    }
}

fn run_on(serial: &str, args: &[&str]) -> Result<String, String> {
    let mut all = vec!["-s", serial];
    all.extend_from_slice(args);
    run(&all)
}

pub enum DeviceState {
    Ready(String),
    Unauthorized,
    None,
}

/// First connected phone. `unauthorized` means the "Allow USB debugging?"
/// prompt on the phone has not been accepted yet.
pub fn find_device() -> Result<DeviceState, String> {
    let _ = run(&["start-server"]);
    let out = run(&["devices"])?;
    let mut unauthorized = false;
    for line in out.lines().skip(1) {
        let mut parts = line.split_whitespace();
        let (Some(serial), Some(state)) = (parts.next(), parts.next()) else { continue };
        match state {
            "device" => return Ok(DeviceState::Ready(serial.to_string())),
            "unauthorized" => unauthorized = true,
            _ => {}
        }
    }
    Ok(if unauthorized { DeviceState::Unauthorized } else { DeviceState::None })
}

pub fn is_present(serial: &str) -> bool {
    run(&["devices"])
        .map(|o| o.lines().any(|l| l.starts_with(serial) && l.contains("\tdevice")))
        .unwrap_or(false)
}

pub fn model(serial: &str) -> String {
    run_on(serial, &["shell", "getprop", "ro.product.model"])
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Android phone".into())
}

pub fn is_installed(serial: &str) -> bool {
    run_on(serial, &["shell", "pm", "path", PACKAGE])
        .map(|s| s.contains("package:"))
        .unwrap_or(false)
}

pub fn install(serial: &str, apk: &std::path::Path) -> Result<(), String> {
    let apk = apk.to_string_lossy().to_string();
    run_on(serial, &["install", "-r", &apk]).map(|_| ())
}

/// Opens the phone app with autostart, which starts its proxy service.
/// Starts the phone's proxy service directly (works with the screen locked),
/// then also opens the app, which starts it on phones where that is refused.
pub fn start_app(serial: &str) -> Result<(), String> {
    let service = format!("{PACKAGE}/.BridgeService");
    let svc = run_on(serial, &["shell", "am", "start-foreground-service", "-n", &service])
        .or_else(|_| run_on(serial, &["shell", "am", "startservice", "-n", &service]));
    let component = format!("{PACKAGE}/.MainActivity");
    let act = run_on(serial, &["shell", "am", "start", "-n", &component, "--ez", "autostart", "true"]);
    match (svc, act) {
        (Err(_), Err(e)) => Err(e),
        _ => Ok(()),
    }
}

/// Asks Android (through adb's shell privileges) not to put the phone app to
/// sleep or kill it in the background: battery-optimisation whitelist,
/// background-run app-op, and the "active" standby bucket. Best effort: some
/// commands don't exist on older Android versions or OEM builds.
pub fn keep_alive(serial: &str) {
    let _ = run_on(serial, &["shell", "dumpsys", "deviceidle", "whitelist", &format!("+{PACKAGE}")]);
    let _ = run_on(serial, &["shell", "cmd", "appops", "set", PACKAGE, "RUN_ANY_IN_BACKGROUND", "allow"]);
    let _ = run_on(serial, &["shell", "cmd", "appops", "set", PACKAGE, "RUN_IN_BACKGROUND", "allow"]);
    let _ = run_on(serial, &["shell", "am", "set-standby-bucket", PACKAGE, "active"]);
}

/// Turns the phone screen on (like pressing the power button). Waking the
/// phone often brings a stalled VPN / network back.
pub fn wake(serial: &str) {
    let _ = run_on(serial, &["shell", "input", "keyevent", "KEYCODE_WAKEUP"]);
}

pub fn forward(serial: &str, port: u16) -> Result<(), String> {
    let spec = format!("tcp:{port}");
    run_on(serial, &["forward", &spec, &spec]).map(|_| ())
}

pub fn remove_forward(port: u16) {
    let spec = format!("tcp:{port}");
    let _ = run(&["forward", "--remove", &spec]);
}
