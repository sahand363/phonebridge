// Embeds the requireAdministrator manifest on Windows hosts: creating the
// Wintun adapter and its routes needs admin rights.
fn main() {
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
