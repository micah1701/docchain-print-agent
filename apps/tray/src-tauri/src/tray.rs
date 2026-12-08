//! The tray icon: its menu, and its picture and tooltip following the
//! service's state.

use std::time::Duration;

use docchain_ipc::{AgentState, Request, Response};
use tauri::AppHandle;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

use crate::commands::{CommandError, answer};

const TRAY: &str = "tray";
const POLL: Duration = Duration::from_secs(5);

const ONLINE: &[u8] = include_bytes!("../icons/tray-online.png");
const TROUBLE: &[u8] = include_bytes!("../icons/tray-trouble.png");
const STOPPED: &[u8] = include_bytes!("../icons/tray-stopped.png");
const IDLE: &[u8] = include_bytes!("../icons/tray-idle.png");

/// The tray's picture and tooltip for what the service last said.
pub fn look(state: Result<(AgentState, Option<String>), &CommandError>) -> (&'static [u8], String) {
    let title = "Doc Chain print agent";
    match state {
        Ok((AgentState::Online, _)) => (ONLINE, format!("{title}: online")),
        Ok((AgentState::Starting, _)) => (IDLE, format!("{title}: starting")),
        Ok((AgentState::NotSetUp, _)) => (TROUBLE, format!("{title}: not set up")),
        Ok((AgentState::Trouble, problem)) => (
            TROUBLE,
            // Windows cuts tooltips at 127 characters.
            truncate(
                &format!("{title}: {}", problem.as_deref().unwrap_or("trouble")),
                120,
            ),
        ),
        Ok((AgentState::Stopped, _)) => (STOPPED, format!("{title}: stopped")),
        Err(e) if e.code == "notRunning" => (STOPPED, format!("{title}: service not running")),
        Err(_) => (STOPPED, format!("{title}: no answer from the service")),
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max - 1).collect();
    cut.push('…');
    cut
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "Change settings…", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Close the tray icon", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &open,
            &settings,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    TrayIconBuilder::with_id(TRAY)
        .icon(Image::from_bytes(IDLE)?)
        .tooltip("Doc Chain print agent")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => crate::show_main(app),
            "settings" => {
                if let Err(e) = open_settings(app) {
                    eprintln!("{}", e.message);
                }
            }
            // The service keeps printing: only this app ends.
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                crate::show_main(tray.app_handle());
            }
        })
        .build(app)?;

    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut shown: Option<&'static [u8]> = None;
        loop {
            let state = ask_state().await;
            let (icon, tooltip) = look(state.as_ref().cloned());
            if let Some(tray) = app.tray_by_id(TRAY) {
                if shown != Some(icon)
                    && let Ok(image) = Image::from_bytes(icon)
                {
                    let _ = tray.set_icon(Some(image));
                    shown = Some(icon);
                }
                let _ = tray.set_tooltip(Some(tooltip));
            }
            tokio::time::sleep(POLL).await;
        }
    });
    Ok(())
}

#[cfg(windows)]
async fn ask_state() -> Result<(AgentState, Option<String>), CommandError> {
    match answer(docchain_ipc::request(docchain_ipc::PIPE_NAME, &Request::Status).await)? {
        Response::Status(status) => Ok((status.state, status.problem)),
        _ => Err(CommandError {
            code: "failed",
            message: "unexpected answer".into(),
        }),
    }
}

#[cfg(not(windows))]
async fn ask_state() -> Result<(AgentState, Option<String>), CommandError> {
    let _ = (answer, Request::Status, Response::Saved);
    Err(CommandError {
        code: "failed",
        message: "Windows only".into(),
    })
}

/// The settings window: in this process if it is elevated, else in a new
/// one through the UAC prompt.
pub fn open_settings(app: &AppHandle) -> Result<(), CommandError> {
    if crate::elevated() {
        return crate::settings_window(app).map_err(|e| CommandError {
            code: "failed",
            message: e.to_string(),
        });
    }
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().map_err(|e| CommandError {
            code: "failed",
            message: e.to_string(),
        })?;
        match docchain_winsys::run_elevated(&exe, crate::SETTINGS_ARG) {
            Ok(true) => Ok(()),
            Ok(false) => Err(CommandError {
                code: "cancelled",
                message: "Changing settings needs an administrator".into(),
            }),
            Err(e) => Err(CommandError {
                code: "failed",
                message: format!("Could not start the settings window: {e}"),
            }),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = app;
        Err(CommandError {
            code: "failed",
            message: "Windows only".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_follow_the_state() {
        assert_eq!(look(Ok((AgentState::Online, None))).0, ONLINE);
        let (icon, tip) = look(Ok((AgentState::Trouble, Some("x".repeat(300)))));
        assert_eq!(icon, TROUBLE);
        assert!(tip.chars().count() <= 120, "{tip}");
        let down = CommandError {
            code: "notRunning",
            message: String::new(),
        };
        assert_eq!(
            look(Err(&down)).1,
            "Doc Chain print agent: service not running"
        );
    }
}
