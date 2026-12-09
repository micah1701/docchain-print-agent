//! The Doc Chain print agent, as a library: the binary in `main.rs`, the
//! Windows service and the tests drive it.

pub mod agent;
pub mod client;
pub mod config;
#[cfg(windows)]
pub mod control;
pub mod discovery;
pub mod host;
pub mod logbuf;
pub mod printing;
#[cfg(windows)]
pub mod service;
pub mod state;
pub mod status;
pub mod store;
pub mod testpage;
pub mod time;
pub mod update;

use std::path::PathBuf;

/// Where pdfium.dll is: the configured directory, else beside the executable,
/// else `pdfium/` under the current directory (a development checkout).
pub fn pdfium_dir(configured: Option<PathBuf>) -> PathBuf {
    if let Some(dir) = configured {
        return dir;
    }
    let beside_exe = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from));
    if let Some(dir) = beside_exe.filter(|d| d.join("pdfium.dll").exists()) {
        return dir;
    }
    PathBuf::from("pdfium")
}
