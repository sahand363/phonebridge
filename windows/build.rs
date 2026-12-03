// Embeds the requireAdministrator manifest on Windows hosts: creating the
// Wintun adapter and its routes needs admin rights.
fn main() {
    // Same version string as the phone app: CI sets PB_VERSION for both builds.
    let v = std::env::var("PB_VERSION").map(|v| v.trim_start_matches('v').to_string()).unwrap_or_else(|_| format!("{}-dev", std::env::var("CARGO_PKG_VERSION").unwrap()));
    println!("cargo:rustc-env=PB_VERSION={v}");
    println!("cargo:rerun-if-env-changed=PB_VERSION");
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        res.set_manifest_file("PhoneBridge.exe.manifest");
        if std::path::Path::new("icon.ico").exists() {
            res.set_icon("icon.ico");
        }
        res.compile().expect("failed to embed Windows resources");
    }
}
