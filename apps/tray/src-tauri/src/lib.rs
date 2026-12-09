//! The print agent's tray app. It never prints and never holds the API key:
//! it asks the Windows service over the control pipe (`docchain-ipc`) for
//! status, the log and the settings, and shows them.
//!
//! Two kinds of process run this binary:
//! - the tray itself, as the signed-in user (one per session): the tray icon
//!   and the main window (status, printers, log, the settings read-only);
//! - the settings window (`--settings`), started as administrator through
//!   UAC, because the service accepts changes only from administrators.

mod commands;
mod tray;

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

/// Starts the process as the settings window only.
pub const SETTINGS_ARG: &str = "--settings";
/// Starts the tray without showing its window (sign-in autostart).
pub const HIDDEN_ARG: &str = "--hidden";

pub const MAIN: &str = "main";
pub const SETTINGS: &str = "settings";

/// Shows the main window, making it if it was never opened.
pub fn show_main(app: &AppHandle) {
    let window = match app.get_webview_window(MAIN) {
        Some(window) => window,
        None => match main_window(app, true) {
            Ok(window) => window,
            Err(e) => {
                eprintln!("Could not open the window: {e}");
                return;
            }
        },
    };
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

fn main_window(app: &AppHandle, visible: bool) -> tauri::Result<tauri::WebviewWindow> {
    WebviewWindowBuilder::new(app, MAIN, WebviewUrl::App("index.html".into()))
        .title("Doc Chain print agent")
        .inner_size(880.0, 640.0)
        .min_inner_size(640.0, 480.0)
        .visible(visible)
        .build()
}

/// Opens the settings window in this process (which must be elevated).
pub fn settings_window(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window(SETTINGS) {
        let _ = window.set_focus();
        return Ok(());
    }
    WebviewWindowBuilder::new(app, SETTINGS, WebviewUrl::App("index.html".into()))
        .title("Doc Chain print agent settings")
        .inner_size(820.0, 760.0)
        .min_inner_size(600.0, 520.0)
        .build()
        .map(drop)
}

/// Whether this process runs as administrator past UAC.
pub fn elevated() -> bool {
    #[cfg(windows)]
    {
        docchain_winsys::is_elevated()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    let settings_only = args.iter().any(|a| a == SETTINGS_ARG);
    let hidden = args.iter().any(|a| a == HIDDEN_ARG);

    let mut builder = tauri::Builder::default();
    #[cfg(windows)]
    if !settings_only {
        // A second start (the Start menu, autostart) shows the running tray's window.
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
            show_main(app);
        }));
    }
    builder
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::status,
            commands::log,
            commands::settings,
            commands::queues,
            commands::save_settings,
            commands::test_connection,
            commands::probe,
            commands::open_settings,
            commands::discover_printers,
            commands::test_print,
            commands::autostart,
            commands::set_autostart,
        ])
        .setup(move |app| {
            let handle = app.handle();
            if settings_only {
                settings_window(handle)?;
            } else {
                tray::create(handle)?;
                main_window(handle, !hidden)?;
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // The main window hides to the tray; the tray's Quit ends the app.
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.label() == MAIN
            {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("the tray app failed to start");
}
