#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod adb;
mod controller;
mod ipinfo;
mod tunnel;
mod ui;

/// TCP port the phone app listens on (127.0.0.1 on the phone), forwarded
/// over USB with `adb forward`.
pub const PHONE_PORT: u16 = 18181;
/// Magic udpgw destination: a SOCKS CONNECT to 127.0.0.1:7300 is handled by
/// the phone app itself as a UDP gateway (UDP carried over the TCP link).
pub const UDPGW_PORT: u16 = 7300;
/// Name of the Wintun adapter.
pub const ADAPTER: &str = "PhoneBridge";

fn main() -> eframe::Result<()> {
    // wintun.dll and adb\ live next to the exe; an elevated start can begin
    // in System32, so anchor the working directory first.
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        let _ = std::env::set_current_dir(dir);
    }
    // Leftovers from a run that was killed (End task / crash) would otherwise
    // keep sending all traffic into a dead adapter.
    tunnel::remove_routes();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("PhoneBridge")
            .with_inner_size([360.0, 540.0])
            .with_min_inner_size([320.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native("PhoneBridge", options, Box::new(|cc| Ok(Box::new(ui::App::new(cc)))))
}
