use crate::manager::{DeviceManager, Event, SessionInfo};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    sync::{Mutex, OnceLock},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{
    ipc::Channel,
    webview::{NewWindowResponse, PageLoadEvent},
    AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

const PREFIX: &str = "studio-dongle-";
const ORIGIN: &str = "https://nemu-link-studio.pages.dev";
const VERSION: u16 = 1;
const DISALLOWED: &str = "Studio Bridge is only available in the official Studio window.";
const MAX_STARTUP_LOG_BYTES: u64 = 1024 * 1024;
const STARTUP_LOG_OPTION: &str = "--studio-startup-log";
static STARTUP_LOG_LOCK: Mutex<()> = Mutex::new(());
static STARTUP_LOG_ENABLED: OnceLock<bool> = OnceLock::new();

fn has_startup_log_option(args: impl IntoIterator<Item = std::ffi::OsString>) -> bool {
    args.into_iter()
        .any(|argument| argument.as_os_str() == std::ffi::OsStr::new(STARTUP_LOG_OPTION))
}

fn startup_logging_enabled() -> bool {
    *STARTUP_LOG_ENABLED.get_or_init(|| has_startup_log_option(std::env::args_os()))
}

fn log_startup(app: &AppHandle, event: &str) {
    if !startup_logging_enabled() {
        return;
    }
    let _guard = match STARTUP_LOG_LOCK.lock() {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("Studio startup log lock: {error}");
            return;
        }
    };
    let directory = match app.path().app_data_dir() {
        Ok(directory) => directory,
        Err(error) => {
            eprintln!("Studio startup log directory: {error}");
            return;
        }
    };
    if let Err(error) = fs::create_dir_all(&directory) {
        eprintln!("Studio startup log directory: {error}");
        return;
    }
    let path = directory.join("studio-startup.log");
    let mut file = match OpenOptions::new().create(true).append(true).open(path) {
        Ok(file) => file,
        Err(error) => {
            eprintln!("Studio startup log file: {error}");
            return;
        }
    };
    match file.metadata() {
        Ok(metadata) if metadata.len() > MAX_STARTUP_LOG_BYTES => {
            if let Err(error) = file.set_len(0) {
                eprintln!("Studio startup log truncate: {error}");
                return;
            }
        }
        Ok(_) => {}
        Err(error) => {
            eprintln!("Studio startup log metadata: {error}");
            return;
        }
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    if let Err(error) = writeln!(file, "{timestamp} {event}") {
        eprintln!("Studio startup log write: {error}");
    }
}

#[tauri::command]
pub fn open_studio(app: AppHandle, id: Option<String>) -> Result<(), String> {
    if let Some(id) = &id {
        let shared = app.state::<crate::Shared>();
        let mock = shared
            .snapshot
            .lock()
            .unwrap()
            .devices
            .get(id)
            .is_some_and(|status| status.mock);
        if !mock && !shared.ports.lock().unwrap().managers.contains_key(id) {
            return Err("Dongle unavailable".into());
        }
    }
    open_target(&app, id);
    Ok(())
}

fn official(url: &Url) -> bool {
    url.origin().ascii_serialization() == ORIGIN
        && url.username().is_empty()
        && url.password().is_none()
}

fn check(window: &WebviewWindow) -> Result<DeviceManager, String> {
    if !window.label().starts_with(PREFIX) || !window.url().is_ok_and(|url| official(&url)) {
        return Err(DISALLOWED.into());
    }
    // Resolve the native window binding. Studio cannot choose another device via IPC.
    window
        .state::<crate::Shared>()
        .ports
        .lock()
        .unwrap()
        .studio_manager(window.label())
        .ok_or_else(|| "No matching nemu-link Studio port is connected.".into())
}

fn detach(app: &AppHandle, label: &str, destroyed: bool) {
    let shared = app.state::<crate::Shared>();
    let mut ports = shared.ports.lock().unwrap();
    if let Some(manager) = ports.studio_manager(label) {
        manager.detach(None);
    }
    if destroyed {
        ports.windows.remove(label);
    }
}

#[tauri::command]
pub async fn studio_connect(
    app: AppHandle,
    window: WebviewWindow,
    version: u16,
    events: Channel<Event>,
) -> Result<SessionInfo, String> {
    let manager = check(&window)?;
    if version != VERSION {
        return Err(format!(
            "Studio Bridge version {version} is unsupported. This app provides version {VERSION}."
        ));
    }
    let started = Instant::now();
    log_startup(&app, "studio_connect started");
    let result = tauri::async_runtime::spawn_blocking(move || manager.attach(events))
        .await
        .map_err(|error| error.to_string())?;
    let outcome = if result.is_ok() {
        "succeeded"
    } else {
        "failed"
    };
    log_startup(
        &app,
        &format!(
            "studio_connect {outcome} after {}ms",
            started.elapsed().as_millis()
        ),
    );
    result
}

#[tauri::command]
pub async fn studio_send(
    window: WebviewWindow,
    session: u64,
    bytes: Vec<u8>,
) -> Result<(), String> {
    let manager = check(&window)?;
    tauri::async_runtime::spawn_blocking(move || manager.send(session, bytes))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn studio_disconnect(window: WebviewWindow, session: u64) -> Result<(), String> {
    let manager = check(&window)?;
    manager.detach(Some(session));
    Ok(())
}

fn external(url: &Url) {
    if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() {
        if let Err(error) = open::that_detached(url.as_str()) {
            eprintln!("open external URL: {error}");
        }
    }
}

pub fn open(app: &AppHandle) {
    let id = app
        .state::<crate::Shared>()
        .snapshot
        .lock()
        .unwrap()
        .tray
        .clone();
    open_target(app, (!id.is_empty()).then_some(id));
}

fn open_target(app: &AppHandle, id: Option<String>) {
    log_startup(app, "Studio open requested");
    #[cfg(debug_assertions)]
    let show_devtools = std::env::args().any(|argument| argument == "--studio-devtools");
    let handle = app.clone();
    let dispatch_log = app.clone();
    let _task = tauri::async_runtime::spawn_blocking(move || {
        let callback_handle = handle.clone();
        // run_on_main_thread runs inline when called from the main thread.
        // Dispatch from a worker so WebView2 creation happens after the IPC callback returns.
        let dispatch = handle.run_on_main_thread(move || {
            let handle = callback_handle;
            log_startup(&handle, "main-thread callback entered");
            let shared = handle.state::<crate::Shared>();
            let (id, label) = {
                let settings = shared.preferences.lock().unwrap();
                let mut ports = shared.ports.lock().unwrap();
                let id = id.unwrap_or_else(|| settings.primary_id(ports.serials.keys().next()));
                let label = ports
                    .windows
                    .iter()
                    .find(|(_, target)| **target == id)
                    .map(|(name, _)| name.clone())
                    .unwrap_or_else(|| {
                        static NEXT: std::sync::atomic::AtomicUsize =
                            std::sync::atomic::AtomicUsize::new(1);
                        format!(
                            "{PREFIX}{}",
                            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                        )
                    });
                ports.windows.insert(label.clone(), id.clone());
                (id, label)
            };
            if let Some(window) = handle.get_webview_window(&label) {
                let _ = window.unminimize();
                let _ = window.set_focus();
                return;
            }
            let title = if id.is_empty() {
                "nemu-link Studio".to_string()
            } else {
                format!("nemu-link Studio ({id})")
            };
            let reload_label = label.clone();
            let url = Url::parse(ORIGIN).expect("valid Studio origin");
            let initialization = format!(
                "if (window.top === window && location.origin === {origin:?}) \
               Object.defineProperty(window, '__NEMU_LINK_STUDIO_BRIDGE__', {{value: {VERSION}}});",
                origin = ORIGIN,
            );

            let page_log = handle.clone();
            let build_started = Instant::now();
            log_startup(&handle, "Studio WebView build started");
            let window = WebviewWindowBuilder::new(&handle, &label, WebviewUrl::External(url))
                .title(title)
                .inner_size(1160.0, 850.0)
                .min_inner_size(560.0, 540.0)
                .devtools(cfg!(debug_assertions))
                .initialization_script(initialization)
                .on_page_load(move |_, payload| {
                    log_startup(
                        &page_log,
                        &format!("Studio WebView page load: {:?}", payload.event()),
                    );
                    if cfg!(debug_assertions) && startup_logging_enabled() {
                        eprintln!("Studio WebView {:?}: {}", payload.event(), payload.url());
                    }
                    if payload.event() == PageLoadEvent::Started {
                        detach(&page_log, &reload_label, false);
                    }
                })
                .on_navigation(|url| {
                    if official(url) {
                        true
                    } else {
                        external(url);
                        false
                    }
                })
                .on_new_window(|url, _| {
                    external(&url);
                    NewWindowResponse::Deny
                })
                .build();

            match window {
                Ok(window) => {
                    log_startup(
                        &handle,
                        &format!(
                            "Studio WebView build completed after {}ms",
                            build_started.elapsed().as_millis()
                        ),
                    );
                    #[cfg(debug_assertions)]
                    if show_devtools {
                        window.open_devtools();
                    }
                    let closed = handle.clone();
                    window.on_window_event(move |event| {
                        if matches!(event, WindowEvent::Destroyed) {
                            detach(&closed, &label, true);
                        }
                    })
                }
                Err(error) => {
                    detach(&handle, &label, true);
                    log_startup(
                        &handle,
                        &format!(
                            "Studio WebView build failed after {}ms: {error}",
                            build_started.elapsed().as_millis()
                        ),
                    );
                    eprintln!("Studio window: {error}");
                }
            }
        });
        if let Err(error) = dispatch {
            log_startup(
                &dispatch_log,
                &format!("main-thread dispatch failed: {error}"),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_logging_requires_explicit_command_line_option() {
        let without_option = ["nemu-link-monitor", "--show"].map(std::ffi::OsString::from);
        let with_option = ["nemu-link-monitor", STARTUP_LOG_OPTION].map(std::ffi::OsString::from);

        assert!(!has_startup_log_option(without_option));
        assert!(has_startup_log_option(with_option));
    }

    #[test]
    fn pinned_studio_origin_rejects_subdomains_other_ports_and_userinfo() {
        for url in [
            "http://nemu-link-studio.pages.dev/",
            "https://nemu-link-studio.pages.dev:1234/",
            "https://nemu-link-studio.pages.dev.example.org/",
            "https://nemu-link-studio.pages.dev@example.org/",
            "https://user@nemu-link-studio.pages.dev/",
            "https://example.org/?url=https://nemu-link-studio.pages.dev",
        ] {
            assert!(!official(&Url::parse(url).unwrap()), "{url}");
        }
        assert!(official(
            &Url::parse("https://nemu-link-studio.pages.dev/docs").unwrap()
        ));
    }
}
