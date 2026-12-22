use crate::{json_store, mirror_stream};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewWindow};

const TRAY: &str = "droiddock";
const OPEN: &str = "open";
const QUIT: &str = "quit";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct BackgroundPreferences {
    keep_running: bool,
}

impl Default for BackgroundPreferences {
    fn default() -> Self {
        Self { keep_running: true }
    }
}

struct Store {
    path: PathBuf,
    current: Mutex<BackgroundPreferences>,
}

static STORE: OnceLock<Store> = OnceLock::new();

pub(crate) fn load(path: PathBuf) {
    let current = Mutex::new(json_store::load(&path));
    let _ = STORE.set(Store { path, current });
}

fn preferences() -> BackgroundPreferences {
    STORE
        .get()
        .map(|store| *store.current.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
        .unwrap_or_default()
}

fn menu(app: &AppHandle, open: &str, quit: &str) -> tauri::Result<Menu<tauri::Wry>> {
    let open = MenuItem::with_id(app, OPEN, open, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT, quit, true, None::<&str>)?;
    Menu::with_items(app, &[&open, &quit])
}

pub(crate) fn install_tray(app: &AppHandle) -> tauri::Result<()> {
    let mut tray = TrayIconBuilder::with_id(TRAY)
        .menu(&menu(app, "Abrir o DroidDock", "Sair")?)
        .show_menu_on_left_click(false)
        .tooltip("DroidDock")
        .on_menu_event(|app, event| match event.id().as_ref() {
            OPEN => reveal(app),
            QUIT => crate::quit_app(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                reveal(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app).map(|_| ())
}

pub(crate) fn reveal(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else { return };
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
    mirror_stream::set_presented("main", true);
}

pub(crate) fn close_main(window: &WebviewWindow) {
    let app = window.app_handle();
    let reachable = app.tray_by_id(TRAY).is_some();
    if preferences().keep_running && reachable && window.hide().is_ok() {
        mirror_stream::set_presented("main", false);
    } else {
        crate::quit_app(app);
    }
}

#[tauri::command]
pub(crate) fn background_preferences() -> BackgroundPreferences {
    preferences()
}

#[tauri::command]
pub(crate) fn set_background_preferences(preferences: BackgroundPreferences) -> Result<(), String> {
    let store = STORE.get().ok_or("as preferencias ainda nao foram carregadas")?;
    json_store::save(&store.path, &preferences).map_err(|e| e.to_string())?;
    *store.current.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = preferences;
    Ok(())
}

#[tauri::command]
pub(crate) fn set_tray_labels(app: AppHandle, open: String, quit: String) -> Result<(), String> {
    let Some(tray) = app.tray_by_id(TRAY) else { return Ok(()) };
    let menu = menu(&app, &open, &quit).map_err(|e| e.to_string())?;
    tray.set_menu(Some(menu)).map_err(|e| e.to_string())
}
