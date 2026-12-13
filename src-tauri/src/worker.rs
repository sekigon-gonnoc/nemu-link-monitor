use crate::{
    battery_history::BatteryPoint,
    cdc::Target,
    device::{discover, Battery, Dongle, ReadError, Report, ReportError, UsbStatus},
    manager::DeviceManager,
    model::{now_ms, Monitor, Sample},
    preferences::Preferences,
    rssi::{DiagnosticStatus, RssiSource},
    Shared, WINDOW,
};
use hidapi::HidApi;
use std::{
    ffi::CString,
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt as _;

const HID_INTERVAL: Duration = Duration::from_secs(5);
const SEARCH_INTERVAL: Duration = Duration::from_secs(8);
const RSSI_BACKGROUND: Duration = Duration::from_secs(15);

#[derive(PartialEq)]
enum Identity {
    Serial(String),
    Path(CString),
}

struct Connection {
    api: Option<HidApi>,
    active: Option<Dongle>,
    identity: Option<Identity>,
    next_rssi: Instant,
    battery: [Battery; 2],
    battery_ready: [bool; 2],
    next_battery: Instant,
    battery_sum: [u32; 2],
    battery_samples: [u8; 2],
    last_history: Option<[Battery; 2]>,
    last_history_at: Instant,
    last_persist_at: Option<Instant>,
}

impl Connection {
    fn new() -> Self {
        Self {
            api: None,
            active: None,
            identity: None,
            next_rssi: Instant::now(),
            battery: [Battery::default(); 2],
            battery_ready: [false; 2],
            next_battery: Instant::now() + Duration::from_secs(60),
            battery_sum: [0; 2],
            battery_samples: [0; 2],
            last_history: None,
            last_history_at: Instant::now(),
            last_persist_at: None,
        }
    }

    fn update(
        &mut self,
        app: &AppHandle,
        shared: &Shared,
        preferences: &Preferences,
    ) -> (Option<Sample>, Duration) {
        let report = match self.active.as_ref() {
            Some(dongle) => dongle.read().map_err(|error| match error {
                ReadError::Io => UsbStatus::Disconnected,
                ReadError::Protocol(ReportError::Version) => UsbStatus::Unsupported,
                ReadError::Protocol(_) => UsbStatus::Unavailable,
            }),
            None => self.search(shared),
        };
        let report = match report {
            Ok(report) => report,
            Err(status) => {
                if self.last_history.is_some_and(|previous| {
                    previous.iter().any(|side| side.connected == Some(true))
                }) {
                    let point = BatteryPoint {
                        at: now_ms(),
                        left: None,
                        right: None,
                    };
                    if shared.battery_history.record(point, false) {
                        let _ = app.emit_to(WINDOW, "battery-history-update", vec![point]);
                        self.last_history = Some([Battery::default(); 2]);
                        self.last_history_at = Instant::now();
                    }
                }
                self.active = None;
                app.state::<DeviceManager>().select(None);
                self.next_rssi = Instant::now();
                return (
                    shared.monitor.lock().unwrap().disconnected(status),
                    SEARCH_INTERVAL,
                );
            }
        };

        let instant = Instant::now();
        // Accumulate fresh HID values every five seconds and publish their one-minute mean.
        let link_changed = self
            .battery
            .iter()
            .zip(report.sides)
            .any(|(previous, current)| {
                previous.connected != current.connected
                    || previous.configured != current.configured
                    || previous.percent.is_some() != current.percent.is_some()
            });
        for (index, side) in report.sides.iter().enumerate() {
            if link_changed && self.battery[index].connected != side.connected {
                self.battery_sum[index] = 0;
                self.battery_samples[index] = 0;
                self.battery_ready[index] = false;
            }
            if side.connected == Some(true) {
                if let Some(percent) = side.percent {
                    self.battery_sum[index] += u32::from(percent);
                    self.battery_samples[index] = self.battery_samples[index].saturating_add(1);
                    if !self.battery_ready[index] {
                        // Show the live value while the first minute average is being collected.
                        // It is excluded from history until a complete average is available.
                        self.battery[index].percent = Some(percent);
                    }
                }
            } else {
                self.battery_sum[index] = 0;
                self.battery_samples[index] = 0;
                self.battery_ready[index] = false;
            }
        }
        if instant >= self.next_battery {
            for (index, side) in report.sides.iter().enumerate() {
                self.battery[index] = Battery {
                    configured: side.configured,
                    connected: side.connected,
                    percent: if self.battery_samples[index] > 0 {
                        self.battery_ready[index] = true;
                        Some(
                            ((self.battery_sum[index] + u32::from(self.battery_samples[index]) / 2)
                                / u32::from(self.battery_samples[index]))
                                as u8,
                        )
                    } else {
                        side.percent
                    },
                };
                self.battery_sum[index] = 0;
                self.battery_samples[index] = 0;
            }
            self.next_battery = instant + Duration::from_secs(60);
        } else if link_changed {
            for (index, side) in report.sides.iter().enumerate() {
                self.battery[index].configured = side.configured;
                self.battery[index].connected = side.connected;
                if side.connected != Some(true) {
                    self.battery[index].percent = None;
                }
            }
        }
        shared.monitor.lock().unwrap().report(Report {
            sides: self.battery,
            ..report
        });
        let current_history = std::array::from_fn(|index| Battery {
            percent: (self.battery[index].connected == Some(true) && self.battery_ready[index])
                .then_some(self.battery[index].percent)
                .flatten(),
            ..self.battery[index]
        });
        let history_changed = self.last_history.is_some_and(|previous| {
            previous
                .iter()
                .zip(current_history)
                .any(|(old, new)| old.connected != new.connected || old.percent != new.percent)
        });
        let has_fresh_value = current_history
            .iter()
            .any(|side| side.connected == Some(true) && side.percent.is_some());
        let periodic_history = instant.duration_since(self.last_history_at)
            >= Duration::from_secs(60)
            && has_fresh_value;
        let first_history = self.last_history.is_none() && has_fresh_value;
        if history_changed || periodic_history || first_history {
            let point = BatteryPoint {
                at: now_ms(),
                left: current_history[0].percent.map(f64::from),
                right: current_history[1].percent.map(f64::from),
            };
            let persist = self
                .last_persist_at
                .is_none_or(|last| instant.duration_since(last) >= Duration::from_secs(5 * 60));
            if shared.battery_history.record(point, persist) {
                let _ = app.emit_to(WINDOW, "battery-history-update", vec![point]);
                self.last_history = Some(current_history);
                self.last_history_at = instant;
                if persist {
                    self.last_persist_at = Some(instant);
                }
            }
        }

        let dongle = self
            .active
            .as_ref()
            .expect("successful reading requires a dongle");
        let mut manager = app.state::<DeviceManager>().inner().clone();
        let selected = manager.select(dongle.serial.as_ref().map(|serial| Target {
            serial: serial.clone(),
            port: (!preferences.studio_port.is_empty()).then(|| preferences.studio_port.clone()),
        }));

        if !preferences.studio_rssi {
            self.next_rssi = instant;
            let point = shared.monitor.lock().unwrap().rssi(
                DiagnosticStatus::Disabled,
                [None; 2],
                now_ms(),
            );
            return (point, HID_INTERVAL);
        }
        let has_window = app.get_webview_window(WINDOW).is_some();
        if instant >= self.next_rssi
            || (has_window && self.next_rssi.saturating_duration_since(instant) >= HID_INTERVAL)
        {
            self.next_rssi = instant
                + if has_window {
                    HID_INTERVAL
                } else {
                    RSSI_BACKGROUND
                };
            let reading = if selected {
                manager.read(dongle, &report)
            } else {
                Err(DiagnosticStatus::Deferred)
            };
            let mut monitor = shared.monitor.lock().unwrap();
            let point = match reading {
                Ok(observation) => {
                    monitor.rssi(DiagnosticStatus::Available, observation.sides, now_ms())
                }
                Err(DiagnosticStatus::Deferred) => {
                    self.next_rssi = instant + HID_INTERVAL;
                    None
                }
                Err(status) => monitor.rssi(status, [None; 2], now_ms()),
            };
            return (point, HID_INTERVAL);
        }
        let point = if report
            .sides
            .iter()
            .all(|side| side.connected == Some(false) || side.configured == Some(false))
        {
            let mut monitor = shared.monitor.lock().unwrap();
            let diagnostics = monitor.status.diagnostics;
            monitor.rssi(diagnostics, [None; 2], now_ms())
        } else {
            None
        };
        (point, HID_INTERVAL)
    }

    fn search(&mut self, shared: &Shared) -> Result<Report, UsbStatus> {
        if self.api.is_none() {
            self.api = Some(HidApi::new().map_err(|_| UsbStatus::Unavailable)?);
        }
        let (dongle, report) = discover(self.api.as_mut().unwrap())?;
        let identity = dongle
            .serial
            .clone()
            .map_or_else(|| Identity::Path(dongle.path.clone()), Identity::Serial);
        if self.identity.as_ref() != Some(&identity) {
            shared.monitor.lock().unwrap().reset();
            self.identity = Some(identity);
        }
        self.battery = [Battery::default(); 2];
        self.battery_ready = [false; 2];
        self.next_battery = Instant::now() + Duration::from_secs(60);
        self.battery_sum = [0; 2];
        self.battery_samples = [0; 2];
        self.last_history = None;
        self.last_history_at = Instant::now();
        self.last_persist_at = None;
        self.active = Some(dongle);
        Ok(report)
    }
}

pub fn run(app: AppHandle, stop: Receiver<()>, mock: bool, mock_single: bool) {
    if !mock {
        HidApi::disable_device_discovery();
    }
    let shared = app.state::<Shared>();
    let mut connection = Connection::new();
    let mut step = 0;
    loop {
        let preferences = shared.preferences.lock().unwrap().clone();
        let previous = shared.monitor.lock().unwrap().status;
        let (point, delay) = if mock {
            let mut monitor = shared.monitor.lock().unwrap();
            let point = mock_tick(&mut monitor, step, preferences.studio_rssi, mock_single);
            step = (step + 1) % 40;
            (point, Duration::from_secs(2))
        } else {
            connection.update(&app, &shared, &preferences)
        };
        let (update, status, alerts) = {
            let mut monitor = shared.monitor.lock().unwrap();
            let alerts = monitor.low_battery(
                preferences.notifications,
                preferences.low_threshold,
                if mock {
                    [true; 2]
                } else {
                    connection.battery_ready
                },
            );
            let update =
                (previous != monitor.status || point.is_some()).then(|| monitor.advance(point));
            (update, monitor.status, alerts)
        };
        crate::desktop::refresh(&app, status, &preferences);
        if let Some(update) = update {
            if app.get_webview_window(WINDOW).is_some() {
                let _ = app.emit_to(WINDOW, "monitor-update", update);
            }
        }
        for (index, alert) in alerts.into_iter().enumerate() {
            if let Some(level) = alert {
                let language = preferences.language;
                let display_index = if preferences.swap_sides {
                    1 - index
                } else {
                    index
                };
                let side = if display_index == 0 {
                    language.text("左", "Left")
                } else {
                    language.text("右", "Right")
                };
                let title = language.text("キーボードのバッテリー残量低下", "Keyboard battery low");
                if let Err(error) = app
                    .notification()
                    .builder()
                    .title(title)
                    .body(format!("{side} · {level}%"))
                    .show()
                {
                    eprintln!("notification: {error}");
                }
            }
        }
        if !matches!(
            stop.recv_timeout(delay),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ) {
            break;
        }
    }
}

fn mock_tick(monitor: &mut Monitor, step: i16, rssi_enabled: bool, single: bool) -> Option<Sample> {
    if !single && (30..34).contains(&step) {
        return monitor.disconnected(UsbStatus::Disconnected);
    }
    if single {
        monitor.report(Report {
            sides: [
                Battery {
                    configured: Some(true),
                    connected: Some(true),
                    percent: Some(74 + (step.rem_euclid(7) as u8)),
                },
                Battery {
                    configured: Some(false),
                    ..Battery::default()
                },
            ],
            battery_supported: true,
        });
        return if rssi_enabled {
            monitor.rssi(DiagnosticStatus::Available, [Some(-52), None], now_ms())
        } else {
            monitor.rssi(DiagnosticStatus::Disabled, [None; 2], now_ms())
        };
    }
    let left_connected = !(9..14).contains(&step);
    let right_connected = !(3..8).contains(&step);
    monitor.report(Report {
        sides: [
            Battery {
                configured: Some(true),
                connected: Some(left_connected),
                percent: Some(76),
            },
            Battery {
                configured: Some(true),
                connected: Some(right_connected),
                percent: Some(if (15..35).contains(&step) { 17 } else { 61 }),
            },
        ],
        battery_supported: true,
    });
    if rssi_enabled {
        monitor.rssi(
            DiagnosticStatus::Available,
            [Some(-48 - (step * 7 % 13)), Some(-60 - (step * 9 % 18))],
            now_ms(),
        )
    } else {
        monitor.rssi(DiagnosticStatus::Disabled, [None; 2], now_ms())
    }
}
