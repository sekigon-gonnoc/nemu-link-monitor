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

use battery_history::BatteryHistory;
use manager::DeviceManager;
use model::{Monitor, Status};
use preferences::Preferences;
use std::collections::BTreeMap;
use std::sync::{mpsc, Mutex};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};
use tauri_plugin_updater::UpdaterExt as _;

const WINDOW: &str = "monitor";

#[derive(Clone, PartialEq, serde::Serialize)]
struct Snapshot {
    revision: u64,
    tray: String,
    devices: BTreeMap<String, Status>,
    fallback: Status,
    histories: Vec<String>,
    first: Option<String>,
}

struct Shared {
    snapshot: Mutex<Snapshot>,
    preferences: Mutex<Preferences>,
    histories: Mutex<BTreeMap<String, BatteryHistory>>,
    ports: Mutex<Ports>,
    history_dir: std::path::PathBuf,
    commands: mpsc::Sender<worker::Command>,
    tray: mpsc::Sender<desktop::TrayEvent>,
}

#[derive(Default)]
struct Ports {
    serials: BTreeMap<String, Option<String>>,
    managers: BTreeMap<String, DeviceManager>,
    windows: BTreeMap<String, String>,
    released: bool,
}

impl Ports {
    fn route(&mut self, settings: &Preferences) {
        self.managers.retain(|id, manager| {
            let keep = self.serials.get(id).is_some_and(Option::is_some);
            if !keep {
                manager.stop();
            }
            keep
        });
        for (id, serial) in &self.serials {
            let Some(serial) = serial else { continue };
            if !self.managers.contains_key(id) {
                let Ok(manager) = DeviceManager::start() else {
                    continue;
                };
                if self.released {
                    manager.set_release(true);
                }
                self.managers.insert(id.clone(), manager);
            }
            let port = settings.for_device(id).studio_port;
            self.managers[id].select(Some(cdc::Target {
                serial: serial.clone(),
                port: (!port.is_empty()).then_some(port),
            }));
        }
        // --studio can open before the first HID scan. Bind that window only once.
        let default = settings.primary_id(self.serials.keys());
        for id in self.windows.values_mut().filter(|id| id.is_empty()) {
            id.clone_from(&default);
        }
    }

    fn studio_manager(&self, label: &str) -> Option<DeviceManager> {
        self.windows
            .get(label)
            .and_then(|id| self.managers.get(id))
            .cloned()
    }
}

impl Shared {
    fn history(&self, id: &str) -> Result<BatteryHistory, String> {
        self.histories
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| "Unknown dongle".into())
    }
}

#[tauri::command]
fn snapshot(state: State<'_, Shared>) -> Snapshot {
    state.snapshot.lock().unwrap().clone()
}

#[tauri::command]
async fn battery_history(
    state: State<'_, Shared>,
    id: String,
    from: u64,
    to: u64,
) -> Result<Vec<battery_history::BatteryPoint>, String> {
    let history = state.history(&id)?;
    tauri::async_runtime::spawn_blocking(move || history.load(from, to))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn clear_battery_history(
    id: String,
    app: AppHandle,
    state: State<'_, Shared>,
) -> Result<(), String> {
    let history = state.history(&id)?;
    tauri::async_runtime::spawn_blocking(move || history.clear())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    let _ = app.emit_to(
        WINDOW,
        "battery-history-update",
        (id, Vec::<battery_history::BatteryPoint>::new()),
    );
    Ok(())
}

#[tauri::command]
async fn delete_dongle(state: State<'_, Shared>, id: String) -> Result<Preferences, String> {
    let (reply, rx) = mpsc::channel();
    state
        .commands
        .send(worker::Command::Delete { id, reply })
        .map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || rx.recv().map_err(|e| e.to_string())?)
        .await
        .map_err(|e| e.to_string())?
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
        // An older form may still be open when the first HID scan completes.
        if current.pending_first_profile.is_none()
            && !current.profiles.is_empty()
            && settings.pending_first_profile.take().is_some()
        {
            for (id, profile) in &current.profiles {
                settings
                    .profiles
                    .entry(id.clone())
                    .or_insert_with(|| profile.clone());
            }
        }
        settings.save(&app, &current)?;
        state.ports.lock().unwrap().route(&settings);
        *current = settings.clone();
    }
    let _ = state.tray.send(desktop::TrayEvent::Refresh);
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
    let multi = args.iter().any(|a| a == "--mock-multi");
    let mock = multi
        || mock_single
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
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            snapshot,
            battery_history,
            clear_battery_history,
            delete_dongle,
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
            let preferences = Preferences::load(&handle)?;
            let history_dir = handle.path().app_data_dir()?.join("battery-history");
            let mut histories = BTreeMap::new();
            if !mock {
                for entry in std::fs::read_dir(&history_dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                {
                    if entry.file_type()?.is_dir() {
                        if let Some(id) =
                            battery_history::decode_id(&entry.file_name().to_string_lossy())
                        {
                            histories.insert(id, BatteryHistory::start(entry.path())?);
                        }
                    }
                }
            }
            let monitor = Monitor::new(mock);
            app.manage(desktop::Tray::new(&handle, monitor.status, &preferences)?);
            let (commands, receiver) = mpsc::channel();
            let (tray, events) = mpsc::channel();
            app.manage(Shared {
                snapshot: Mutex::new(Snapshot {
                    revision: 0,
                    tray: String::new(),
                    first: None,
                    devices: BTreeMap::new(),
                    fallback: monitor.status,
                    histories: histories.keys().cloned().collect(),
                }),
                preferences: Mutex::new(preferences),
                histories: Mutex::new(histories),
                history_dir,
                ports: Mutex::default(),
                commands,
                tray,
            });
            let tray_handle = handle.clone();
            std::thread::Builder::new()
                .name("nemu-tray".into())
                .spawn(move || desktop::run_tray(tray_handle, events))?;
            std::thread::Builder::new()
                .name("nemu-monitor".into())
                .spawn(move || worker::run(handle, receiver, mock, mock_single, multi))?;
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
            let shared = app.state::<Shared>();
            let _ = shared.commands.send(worker::Command::Exit);
            let _ = shared.tray.send(desktop::TrayEvent::Exit);
            for manager in shared.ports.lock().unwrap().managers.values() {
                manager.stop();
            }
            for history in shared.histories.lock().unwrap().values() {
                history.shutdown()
            }
        }
        _ => {}
    });
}
