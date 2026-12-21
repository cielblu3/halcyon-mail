//! Clean-up for the browser code fill feature (0.27.x), which was removed in 0.28.0:
//! takes away the browsers' native messaging registration and the files it left behind.

use std::path::PathBuf;

#[cfg_attr(not(windows), allow(dead_code))]
const HOST_NAME: &str = "net.cielblue.halcyonmail";
const IDENTIFIER: &str = "net.cielblue.halcyonmail";

fn local_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join(IDENTIFIER))
}

/// True when a browser still starts us as its native messaging host (the old extension is
/// still installed): we then just exit.
pub fn started_by_browser() -> bool {
    std::env::args().skip(1).any(|a| a.starts_with("chrome-extension://"))
}

/// Removes everything the feature set up. Safe to run on every start: it does nothing when
/// there's nothing left.
pub fn remove_leftovers() {
    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        for base in [
            "Software\\Google\\Chrome\\NativeMessagingHosts",
            "Software\\Microsoft\\Edge\\NativeMessagingHosts",
            "Software\\BraveSoftware\\Brave-Browser\\NativeMessagingHosts",
            "Software\\Chromium\\NativeMessagingHosts",
        ] {
            let _ = hkcu.delete_subkey_all(format!("{base}\\{HOST_NAME}"));
        }
    }
    if let Some(d) = local_dir() {
        let _ = std::fs::remove_file(d.join("browser-host.json"));
        let _ = std::fs::remove_file(d.join("browser-code.json"));
        let _ = std::fs::remove_dir_all(d.join("browser-extension"));
    }
}
