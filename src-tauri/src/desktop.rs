use crate::{
    device::UsbStatus,
    model::Status,
    preferences::{Language, Preferences, Theme},
    Shared, WINDOW,
};
use std::{
    sync::{
        mpsc::{Receiver, RecvTimeoutError},
        Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder,
};
use tiny_skia::{Paint, PathBuilder, Pixmap, Rect, Transform};

const APP_NAME: &str = "nemu-link Monitor";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Meter {
    Missing,
    Disconnected,
    Fill { steps: u8, low: bool },
    LowDongle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Icon {
    meters: [Meter; 2],
    theme: Theme,
}

impl Icon {
    fn new(status: Status, preferences: &Preferences, swap_sides: bool) -> Self {
        let mut meters = status.sides.map(|side| {
            if status.usb != UsbStatus::Connected {
                return Meter::LowDongle;
            }
            if side.connected == Some(false) {
                return Meter::Disconnected;
            }
            match side.battery {
                Some(percent) => Meter::Fill {
                    steps: if percent == 0 {
                        0
                    } else {
                        percent.div_ceil(20)
                    },
                    low: percent <= preferences.low_threshold,
                },
                None => Meter::Missing,
            }
        });
        if swap_sides && status.sides[1].configured != Some(false) {
            meters.swap(0, 1);
        }
        Self {
            meters,
            theme: preferences.theme,
        }
    }

    fn image(self) -> Image<'static> {
        let size = if cfg!(target_os = "windows") {
            32
        } else if cfg!(target_os = "macos") {
            44
        } else {
            48
        };
        let mut pixmap = Pixmap::new(size, size).expect("small icon");
        let scale = size as f32 / 24.0;
        let transform = Transform::from_scale(scale, scale);
        let mut rect = |x, y, w, h, color: [u8; 4]| {
            let mut paint = Paint::default();
            paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
            pixmap.fill_rect(
                Rect::from_xywh(x, y, w, h).unwrap(),
                &paint,
                transform,
                None,
            );
        };
        let light = [245, 249, 251, 255];
        let dark = [16, 30, 40, 255];
        let (outline, rail) = match self.theme {
            Theme::Light => (dark, light),
            Theme::Dark | Theme::System => (light, dark),
        };
        for (index, meter) in self.meters.into_iter().enumerate() {
            let x = 2.0 + 11.0 * index as f32;
            rect(x + 2.0, 2.0, 5.0, 3.0, rail);
            rect(x, 4.0, 9.0, 17.0, rail);
            rect(x + 1.0, 5.0, 7.0, 15.0, outline);
            rect(x + 2.0, 6.0, 5.0, 13.0, dark);
            match meter {
                Meter::Fill { steps, low } => {
                    let height = if steps == 0 {
                        1.0
                    } else {
                        f32::from(steps) * 2.4
                    };
                    let color = if low {
                        [255, 173, 82, 255]
                    } else if index == 0 {
                        [105, 224, 186, 255]
                    } else {
                        [114, 185, 255, 255]
                    };
                    rect(x + 2.0, 19.0 - height, 5.0, height, color);
                }
                Meter::Disconnected => rect(x + 3.0, 12.0, 3.0, 2.0, [155, 168, 180, 255]),
                Meter::Missing | Meter::LowDongle => {}
            }
        }
        if self.meters[0] == Meter::LowDongle {
            let mut slash = PathBuilder::new();
            slash.move_to(3.0, 19.0);
            slash.line_to(20.5, 3.0);
            slash.line_to(22.0, 4.5);
            slash.line_to(4.5, 20.5);
            slash.close();
            let mut paint = Paint::default();
            paint.set_color_rgba8(247, 121, 129, 255);
            pixmap.fill_path(
                &slash.finish().unwrap(),
                &paint,
                tiny_skia::FillRule::Winding,
                transform,
                None,
            );
        }
        let rgba = pixmap
            .pixels()
            .iter()
            .flat_map(|pixel| {
                let color = pixel.demultiply();
                [color.red(), color.green(), color.blue(), color.alpha()]
            })
            .collect();
        Image::new_owned(rgba, size, size)
    }
}

#[derive(PartialEq)]
struct Presentation {
    icon: Icon,
    lines: [String; 3],
    language: Language,
    tooltip: String,
}

impl Presentation {
    fn new(status: Status, settings: &Preferences, swap_sides: bool) -> Self {
        let l = settings.language;
        let usb = match status.usb {
            UsbStatus::Connected => l.text("ドングル接続済み", "Dongle connected"),
            UsbStatus::Disconnected => l.text("ドングル未接続", "Dongle disconnected"),
            UsbStatus::Unavailable => l.text("ドングルを読み取れません", "Dongle unavailable"),
            UsbStatus::Unsupported => l.text("未対応のHIDバージョン", "Unsupported HID version"),
        };
        let side_line = |index: usize| {
            let label = if index == 0 {
                l.text("左", "Left")
            } else {
                l.text("右", "Right")
            };
            let source = if swap_sides && status.sides[1].configured != Some(false) {
                1 - index
            } else {
                index
            };
            let side = status.sides[source];
            let battery = side
                .battery
                .map_or_else(|| "—".to_owned(), |value| format!("{value}%"));
            let rssi = side
                .rssi
                .map_or_else(|| "—".to_owned(), |value| format!("{value} dBm"));
            let connected = match side.connected {
                Some(true) => l.text("接続中", "Connected"),
                Some(false) => l.text("未接続", "Offline"),
                None => l.text("状態不明", "Unknown"),
            };
            format!("{label}  {battery}   {rssi}   {connected}")
        };
        let tooltip_line = |index: usize| {
            let label = if index == 0 {
                l.text("左", "Left")
            } else {
                l.text("右", "Right")
            };
            let source = if swap_sides && status.sides[1].configured != Some(false) {
                1 - index
            } else {
                index
            };
            let side = status.sides[source];
            let battery = side
                .battery
                .map_or_else(|| "—".to_owned(), |value| format!("{value}%"));
            format!(
                "{label}  {battery}  {} {}",
                l.text("電波", "Signal"),
                rssi_bars(side.rssi)
            )
        };
        Self {
            icon: Icon::new(status, settings, swap_sides),
            lines: [usb.into(), side_line(0), side_line(1)],
            language: l,
            tooltip: format!("{APP_NAME}\n{}\n{}", tooltip_line(0), tooltip_line(1)),
        }
    }
}

fn rssi_bars(rssi: Option<i16>) -> &'static str {
    match rssi {
        Some(value) if value >= -50 => "■■■",
        Some(value) if value >= -60 => "■■□",
        Some(value) if value >= -70 => "■□□",
        Some(_) => "□□□",
        None => "—",
    }
}

pub struct Tray {
    tray: TrayIcon,
    lines: [MenuItem<tauri::Wry>; 3],
    actions: [MenuItem<tauri::Wry>; 5],
    released: Mutex<bool>,
    last: Mutex<Presentation>,
}

impl Tray {
    pub fn new(app: &AppHandle, status: Status, settings: &Preferences) -> tauri::Result<Self> {
        let initial = Presentation::new(status, settings, false);
        let line = |index: usize| MenuItem::new(app, &initial.lines[index], false, None::<&str>);
        let lines = [line(0)?, line(1)?, line(2)?];
        let l = settings.language;
        let actions = [
            MenuItem::with_id(
                app,
                "details",
                l.text("詳細を開く", "Open details"),
                true,
                None::<&str>,
            )?,
            MenuItem::with_id(
                app,
                "settings",
                l.text("設定", "Settings"),
                true,
                None::<&str>,
            )?,
            MenuItem::with_id(
                app,
                "studio",
                l.text("Studioを開く", "Open Studio"),
                true,
                None::<&str>,
            )?,
            MenuItem::with_id(
                app,
                "release-cdc",
                release_label(l, false),
                true,
                None::<&str>,
            )?,
            MenuItem::with_id(app, "quit", l.text("終了", "Quit"), true, None::<&str>)?,
        ];
        let separator = PredefinedMenuItem::separator(app)?;
        let menu = Menu::with_items(
            app,
            &[
                &lines[0],
                &lines[1],
                &lines[2],
                &separator,
                &actions[0],
                &actions[1],
                &actions[2],
                &actions[3],
                &actions[4],
            ],
        )?;
        let tray = TrayIconBuilder::new()
            .icon(initial.icon.image())
            .tooltip(&initial.tooltip)
            .menu(&menu)
            .show_menu_on_left_click(cfg!(target_os = "macos"))
            .on_menu_event(|app, event| match event.id().as_ref() {
                "details" => open(app, "details"),
                "settings" => open(app, "settings"),
                "studio" => crate::bridge::open(app),
                "release-cdc" => {
                    let managers = app.state::<crate::Shared>();
                    let mut ports = managers.ports.lock().unwrap();
                    ports.released = !ports.released;
                    let _ = managers.tray.send(TrayEvent::Refresh);
                    for manager in ports.managers.values() {
                        manager.set_release(ports.released)
                    }
                }
                "quit" => app.exit(0),
                _ => {}
            })
            .on_tray_icon_event(|tray, event| {
                if cfg!(any(target_os = "windows", target_os = "linux"))
                    && matches!(
                        event,
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        }
                    )
                {
                    toggle_details(tray.app_handle());
                }
            })
            .build(app)?;
        Ok(Self {
            tray,
            lines,
            actions,
            released: Mutex::new(false),
            last: Mutex::new(initial),
        })
    }

    fn refresh(&self, next: Presentation, released: bool) {
        let language = next.language;
        let release_changed = {
            let mut previous = self.released.lock().unwrap();
            std::mem::replace(&mut *previous, released) != released
        };
        if release_changed {
            let _ = self.actions[3].set_text(release_label(language, released));
        }
        // Check and replace outside native calls, which can dispatch to the UI thread.
        let (icon, lines, tooltip, language) = {
            let mut last = self.last.lock().unwrap();
            if *last == next {
                return;
            }
            let icon = (last.icon != next.icon).then_some(next.icon);
            let lines = std::array::from_fn::<_, 3, _>(|i| {
                (last.lines[i] != next.lines[i]).then(|| next.lines[i].clone())
            });
            let tooltip = (last.tooltip != next.tooltip).then(|| next.tooltip.clone());
            let language = (last.language != next.language).then_some(next.language);
            *last = next;
            (icon, lines, tooltip, language)
        };
        if let Some(icon) = icon {
            let _ = self.tray.set_icon(Some(icon.image()));
        }
        if let Some(tooltip) = tooltip {
            if let Err(error) = self.tray.set_tooltip(Some(tooltip)) {
                eprintln!("tray tooltip: {error}");
            }
        }
        for (item, text) in self.lines.iter().zip(lines) {
            if let Some(text) = text {
                let _ = item.set_text(text);
            }
        }
        if let Some(l) = language {
            let _ = self.actions[0].set_text(l.text("詳細を開く", "Open details"));
            let _ = self.actions[1].set_text(l.text("設定", "Settings"));
            let _ = self.actions[2].set_text(l.text("Studioを開く", "Open Studio"));
            let _ = self.actions[3].set_text(release_label(l, released));
            let _ = self.actions[4].set_text(l.text("終了", "Quit"));
        }
    }
}

fn release_label(language: Language, released: bool) -> &'static str {
    if released {
        language.text("USB CDC監視を再開", "Resume USB CDC")
    } else {
        language.text("USB CDCをブラウザに解放", "Release USB CDC to browser")
    }
}

pub enum TrayEvent {
    Monitor(crate::Snapshot),
    Refresh,
    Exit,
}

const ROTATION_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Rotation {
    id: String,
    deadline: Option<Instant>,
}

impl Rotation {
    fn update(&mut self, settings: &Preferences, connected: &[&String], now: Instant) {
        if settings.primary == "auto"
            || connected.iter().any(|id| **id == settings.primary)
            || connected.len() < 2
        {
            self.id = settings.primary_id(connected.iter().copied());
            self.deadline = None;
            return;
        }
        let index = connected.iter().position(|id| **id == self.id);
        if let (Some(i), Some(deadline)) = (index, self.deadline) {
            if now < deadline {
                return;
            }
            self.id = connected[(i + 1) % connected.len()].clone();
        } else {
            self.id = connected[0].clone();
        }
        self.deadline = Some(now + ROTATION_INTERVAL);
    }
}

// One publisher keeps the native tray, Studio target and Monitor badge in sync.
// A separate deadline lets rotation continue during USB reads and with no WebView.
pub fn run_tray(app: AppHandle, events: Receiver<TrayEvent>) {
    let shared = app.state::<Shared>();
    let mut snapshot = shared.snapshot.lock().unwrap().clone();
    let mut rotation = Rotation::default();
    loop {
        let event = match rotation.deadline {
            Some(deadline) => {
                events.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            }
            None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match event {
            Ok(TrayEvent::Monitor(next)) => snapshot = next,
            Ok(TrayEvent::Refresh) | Err(RecvTimeoutError::Timeout) => {}
            Ok(TrayEvent::Exit) | Err(RecvTimeoutError::Disconnected) => break,
        }
        let settings = shared.preferences.lock().unwrap().clone();
        let connected: Vec<_> = snapshot
            .devices
            .iter()
            .filter_map(|(id, s)| (s.usb == UsbStatus::Connected).then_some(id))
            .collect();
        rotation.update(&settings, &connected, Instant::now());
        snapshot.tray.clone_from(&rotation.id);
        let changed = {
            let mut previous = shared.snapshot.lock().unwrap();
            snapshot.revision = previous.revision;
            if *previous == snapshot {
                false
            } else {
                snapshot.revision += 1;
                *previous = snapshot.clone();
                true
            }
        };
        refresh(&app, &snapshot, &settings);
        if changed && app.get_webview_window(WINDOW).is_some() {
            let _ = app.emit_to(WINDOW, "monitor-update", &snapshot);
        }
    }
}

fn refresh(app: &AppHandle, snapshot: &crate::Snapshot, settings: &Preferences) {
    let id = &snapshot.tray;
    let status = snapshot
        .devices
        .get(id)
        .copied()
        .unwrap_or(snapshot.fallback);
    let mut presentation = Presentation::new(status, settings, settings.for_device(id).swap_sides);
    if !id.is_empty() {
        presentation.lines[0] = format!("nemu-link Dongle ({id}) · {}", presentation.lines[0]);
        presentation.tooltip = format!("nemu-link Dongle ({id})\n{}", presentation.tooltip);
    }

    if let Some(tray) = app.try_state::<Tray>() {
        let released = app.state::<Shared>().ports.lock().unwrap().released;
        tray.refresh(presentation, released);
    }
}

pub fn open(app: &AppHandle, page: &'static str) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window(WINDOW) {
            let _ = handle.emit_to(WINDOW, "monitor-page", page);
            let _ = window.unminimize();
            let _ = window.set_always_on_top(false);
            let _ = window.set_focus();
            return;
        }
        let theme = handle
            .state::<Shared>()
            .preferences
            .lock()
            .unwrap()
            .theme
            .native();
        let url = WebviewUrl::App(format!("index.html#{page}").into());
        match WebviewWindowBuilder::new(&handle, WINDOW, url)
            .title(APP_NAME)
            .inner_size(940.0, 780.0)
            .min_inner_size(440.0, 580.0)
            .theme(theme)
            .build()
        {
            Ok(window) => {
                let _ = window.set_focus();
            }
            Err(error) => eprintln!("webview: {error}"),
        }
    });
}

pub fn toggle_details(app: &AppHandle) {
    let Some(window) = app.get_webview_window(WINDOW) else {
        open(app, "details");
        return;
    };
    if let Err(error) = app.run_on_main_thread(move || {
        if let Err(error) = window.close() {
            eprintln!("webview close: {error}");
        }
    }) {
        eprintln!("webview toggle: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_rotation_respects_deadline_disconnects_and_fixed_targets() {
        let mut settings = Preferences::default();
        let mut rotation = Rotation::default();
        let [a, b, c] = ["USB-A", "USB-B", "USB-C"].map(String::from);
        let start = Instant::now();
        let all = [&a, &b, &c];
        for (second, expected) in [(0, &a), (9, &a), (10, &b), (19, &b), (20, &c), (30, &a)] {
            rotation.update(&settings, &all, start + Duration::from_secs(second));
            assert_eq!(&rotation.id, expected);
        }
        rotation.update(&settings, &[&b, &c], start + Duration::from_secs(31));
        assert_eq!(rotation.id, b);
        rotation.update(&settings, &[&c], start + Duration::from_secs(32));
        assert_eq!(rotation.id, c);
        assert!(rotation.deadline.is_none());
        rotation.update(&settings, &[], start + Duration::from_secs(33));
        assert!(rotation.id.is_empty());
        settings.primary = b.clone();
        rotation.update(&settings, &[&a, &c], start + Duration::from_secs(34));
        assert_eq!(rotation.id, a);
        rotation.update(&settings, &[&a, &c], start + Duration::from_secs(44));
        assert_eq!(rotation.id, c);
        assert_eq!(settings.primary, b);
        rotation.update(&settings, &all, start + Duration::from_secs(45));
        assert_eq!(rotation.id, b);
        assert!(rotation.deadline.is_none());
        settings.primary = "auto".into();
        rotation.update(&settings, &all, start + Duration::from_secs(46));
        assert_eq!(rotation.id, a);
        assert!(rotation.deadline.is_none());
    }

    #[test]
    fn rssi_tooltip_uses_three_strength_levels() {
        assert_eq!(rssi_bars(Some(-50)), "■■■");
        assert_eq!(rssi_bars(Some(-51)), "■■□");
        assert_eq!(rssi_bars(Some(-60)), "■■□");
        assert_eq!(rssi_bars(Some(-61)), "■□□");
        assert_eq!(rssi_bars(Some(-70)), "■□□");
        assert_eq!(rssi_bars(Some(-71)), "□□□");
        assert_eq!(rssi_bars(None), "—");
    }
}
