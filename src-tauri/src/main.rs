#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod battery_history;
mod bridge;
mod cdc;
mod desktop;
mod device;
mod manager;
mod model;
mod preferences;
mod rssi;
mod studio;
mod worker;

use manager::DeviceManager;
use model::{Monitor, Snapshot};
use preferences::Preferences;
use std::sync::{mpsc, Mutex};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};
use tauri_plugin_updater::UpdaterExt as _;

const WINDOW: &str = "monitor";

struct Shared {
    monitor: Mutex<Monitor>,
    preferences: Mutex<Preferences>,
    battery_history: battery_history::BatteryHistory,
    stop: mpsc::Sender<()>,
}

#[tauri::command]
fn snapshot(state: State<'_, Shared>) -> Snapshot {
    state.monitor.lock().unwrap().snapshot()
}

#[tauri::command]
async fn battery_history(
    state: State<'_, Shared>,
    from: u64,
    to: u64,
) -> Result<Vec<battery_history::BatteryPoint>, String> {
    let history = state.battery_history.clone();
    tauri::async_runtime::spawn_blocking(move || history.load(from, to))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn clear_battery_history(app: AppHandle, state: State<'_, Shared>) -> Result<(), String> {
    let history = state.battery_history.clone();
    tauri::async_runtime::spawn_blocking(move || history.clear())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    let _ = app.emit_to(
        WINDOW,
        "battery-history-update",
        Vec::<battery_history::BatteryPoint>::new(),
    );
    Ok(())
}

#[tauri::command]
fn preferences(state: State<'_, Shared>) -> Preferences {
    state.preferences.lock().unwrap().clone()
}

#[tauri::command]
fn app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

#[tauri::command]
fn save_preferences(
    app: AppHandle,
    state: State<'_, Shared>,
    mut settings: Preferences,
) -> Result<Preferences, String> {
    {
        let mut current = state.preferences.lock().unwrap();
        settings.save(&app, &current)?;
        *current = settings.clone();
    }
    let status = state.monitor.lock().unwrap().status;
    desktop::refresh(&app, status, &settings);
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.set_theme(settings.theme.native());
    }
    Ok(settings)
}

#[derive(serde::Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
enum UpdateCheck {
    Unconfigured,
    Current,
    Available { version: String },
}

#[tauri::command]
async fn check_update(app: AppHandle) -> Result<UpdateCheck, String> {
    let Some(config) = app.config().plugins.0.get("updater") else {
        return Ok(UpdateCheck::Unconfigured);
    };
    if config
        .get("pubkey")
        .and_then(|value| value.as_str())
        .is_none_or(str::is_empty)
        || config
            .get("endpoints")
            .and_then(|value| value.as_array())
            .is_none_or(Vec::is_empty)
    {
        return Ok(UpdateCheck::Unconfigured);
    }
    let update = app
        .updater_builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|error| error.to_string())?
        .check()
        .await
        .map_err(|error| error.to_string())?;
    Ok(match update {
        Some(update) => UpdateCheck::Available {
            version: update.version,
        },
        None => UpdateCheck::Current,
    })
}

#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    let update = app
        .updater_builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|error| error.to_string())?
        .check()
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "No update is available".to_owned())?;
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|error| error.to_string())?;
    app.request_restart();
    Ok(())
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let mock_single = args.iter().any(|arg| arg == "--mock-single");
    let mock = mock_single
        || args.iter().any(|arg| arg == "--mock")
        || std::env::var_os("NEMU_LINK_MOCK").is_some();
    let show = args.iter().any(|arg| arg == "--show");
    let show_studio = args
        .iter()
        .any(|arg| arg == "--studio" || arg == "--studio-devtools");
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if !args.iter().any(|arg| arg == "--background") {
                desktop::open(app, "details");
            }
        }))
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .arg("--background")
                .build(),
        )
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            snapshot,
            battery_history,
            clear_battery_history,
            preferences,
            app_version,
            save_preferences,
            check_update,
            install_update,
            bridge::open_studio,
            bridge::studio_connect,
            bridge::studio_send,
            bridge::studio_disconnect
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let preferences = Preferences::load(&handle);
            let history_dir = handle.path().app_data_dir()?.join("battery-history");
            let battery_history = battery_history::BatteryHistory::start(history_dir)?;
            app.manage(DeviceManager::start()?);
            let monitor = Monitor::new(mock);
            app.manage(desktop::Tray::new(&handle, monitor.status, &preferences)?);
            let (stop, receiver) = mpsc::channel();
            app.manage(Shared {
                monitor: Mutex::new(monitor),
                preferences: Mutex::new(preferences),
                battery_history,
                stop,
            });
            std::thread::Builder::new()
                .name("nemu-monitor".into())
                .spawn(move || worker::run(handle, receiver, mock, mock_single))?;
            if show {
                desktop::open(app.handle(), "details");
            }
            if show_studio {
                bridge::open(app.handle());
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("initialize nemu-link Monitor");

    app.run(|app, event| match event {
        RunEvent::ExitRequested {
            code: None, api, ..
        } if cfg!(target_os = "macos") || app.webview_windows().is_empty() => {
            api.prevent_exit();
        }
        RunEvent::Exit => {
            app.state::<Shared>().battery_history.shutdown();
            let _ = app.state::<Shared>().stop.send(());
            app.state::<DeviceManager>().stop();
        }
        _ => {}
    });
}
