use crate::{
    battery_history::{encode_id, BatteryHistory, BatteryPoint},
    device::{discover, Battery, Dongle, ReadError, Report, ReportError, UsbStatus},
    model::{now_ms, Monitor, Sample},
    preferences::Preferences,
    rssi::DiagnosticStatus,
    Shared, WINDOW,
};
use hidapi::HidApi;
use std::{
    collections::BTreeMap,
    sync::mpsc::{Receiver, RecvTimeoutError, Sender},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt as _;

const HID_INTERVAL: Duration = Duration::from_secs(5);
const RSSI_BACKGROUND: Duration = Duration::from_secs(15);

struct Connection {
    monitor: Monitor,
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
    fn new(mock: bool) -> Self {
        Self {
            monitor: Monitor::new(mock),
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
        id: &str,
        history: Option<&BatteryHistory>,
        report: Report,
    ) {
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
                let percent = if side.configured == Some(false) {
                    None
                } else if self.battery_samples[index] > 0 {
                    self.battery_ready[index] = true;
                    Some(
                        ((self.battery_sum[index] + u32::from(self.battery_samples[index]) / 2)
                            / u32::from(self.battery_samples[index])) as u8,
                    )
                } else {
                    side.percent.or(self.battery[index].percent)
                };
                self.battery[index] = Battery {
                    configured: side.configured,
                    connected: side.connected,
                    percent,
                };
                self.battery_sum[index] = 0;
                self.battery_samples[index] = 0;
            }
            self.next_battery = instant + Duration::from_secs(60);
        } else if link_changed {
            for (index, side) in report.sides.iter().enumerate() {
                self.battery[index].configured = side.configured;
                self.battery[index].connected = side.connected;
                if side.configured == Some(false) {
                    self.battery[index].percent = None;
                }
            }
        }
        self.monitor.report(Report {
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
            if history.is_some_and(|history| history.record(point, persist)) {
                let _ = app.emit_to(WINDOW, "battery-history-update", (id, vec![point]));
                self.last_history = Some(current_history);
                self.last_history_at = instant;
                if persist {
                    self.last_persist_at = Some(instant);
                }
            }
        }
    }

    fn request_rssi(&mut self, report: &Report, has_window: bool, enabled: bool) -> bool {
        let instant = Instant::now();
        if !enabled {
            self.next_rssi = instant;
            self.monitor
                .rssi(DiagnosticStatus::Disabled, [None; 2], now_ms());
            return false;
        }
        if instant >= self.next_rssi
            || (has_window && self.next_rssi.saturating_duration_since(instant) >= HID_INTERVAL)
        {
            self.next_rssi = instant
                + if has_window {
                    HID_INTERVAL
                } else {
                    RSSI_BACKGROUND
                };
            return true;
        }
        if report
            .sides
            .iter()
            .all(|side| side.connected == Some(false) || side.configured == Some(false))
        {
            self.monitor
                .rssi(self.monitor.status.diagnostics, [None; 2], now_ms());
        }
        false
    }
}

impl Shared {
    fn ensure_history(&self, id: &str) -> std::io::Result<BatteryHistory> {
        let mut histories = self.histories.lock().unwrap();
        if let Some(history) = histories.get(id) {
            return Ok(history.clone());
        }
        let history = BatteryHistory::start(self.history_dir.join(encode_id(id)))?;
        histories.insert(id.to_owned(), history.clone());
        Ok(history)
    }
}

pub enum Command {
    Exit,
    Delete {
        id: String,
        reply: Sender<Result<Preferences, String>>,
    },
}

// Only the HID worker can remove a device. It has just enumerated HID again and
// cannot concurrently recreate the history worker or write another sample.
fn delete_dongle(
    app: &AppHandle,
    shared: &Shared,
    id: &str,
    first: &mut Option<String>,
) -> Result<Preferences, String> {
    let mut current = shared.preferences.lock().unwrap();
    let mut histories = shared.histories.lock().unwrap();
    if id.is_empty()
        || id == "auto"
        || (!histories.contains_key(id)
            && !current.profiles.contains_key(id)
            && current.primary != id)
    {
        return Err("Unknown dongle".into());
    }
    let mut next = current.clone();
    next.forget(id);
    let is_first = first.as_deref() == Some(id);
    if let Some(history) = histories.remove(id) {
        history.shutdown();
    }
    let directory = shared.history_dir.join(encode_id(id));
    let result = crate::battery_history::remove_device(&shared.history_dir, id, is_first, || {
        next.save(app, &current)
    });
    if let Err(e) = result {
        if directory.is_dir() {
            histories.insert(
                id.into(),
                BatteryHistory::start(directory).map_err(|e| e.to_string())?,
            );
        }
        return Err(e);
    }
    if is_first {
        *first = None;
    }
    *current = next.clone();
    Ok(next)
}

pub fn run(
    app: AppHandle,
    commands: Receiver<Command>,
    mock: bool,
    mock_single: bool,
    multi: bool,
) {
    if !mock {
        HidApi::disable_device_discovery();
    }
    let shared = app.state::<Shared>();
    let mut api = None;
    let mut active = BTreeMap::<String, Dongle>::new();
    let mut connections = BTreeMap::<String, Connection>::new();
    let mut step = 0;
    let mut first = None;
    let mut deletion: Option<(String, Sender<Result<Preferences, String>>)> = None;
    let mut snapshot = shared.snapshot.lock().unwrap().clone();
    loop {
        let started = Instant::now();

        let mut reports = BTreeMap::new();
        let mut status = UsbStatus::Disconnected;
        if mock {
            connections
                .entry("Mock-A".into())
                .or_insert_with(|| Connection::new(true));
            if multi {
                connections
                    .entry("Mock-B".into())
                    .or_insert_with(|| Connection::new(true));
            }
        } else {
            if api.is_none() {
                api = HidApi::new().ok()
            }
            let mut order = Vec::new();
            status = api.as_mut().map_or(UsbStatus::Unavailable, |api| {
                discover(api, &mut active, &mut order)
            });
            let scanned = status != UsbStatus::Unavailable;
            active.retain(|id, dongle| match dongle.read() {
                Ok(report) => {
                    reports.insert(id.clone(), report);
                    true
                }
                Err(error) => {
                    match error {
                        ReadError::Protocol(ReportError::OtherRole) => {}
                        ReadError::Protocol(ReportError::Version) => {
                            status = UsbStatus::Unsupported
                        }
                        _ => status = UsbStatus::Unavailable,
                    }
                    false
                }
            });
            connections.retain(|id, _| {
                if active.contains_key(id) {
                    return true;
                }
                let point = BatteryPoint {
                    at: now_ms(),
                    left: None,
                    right: None,
                };
                if let Ok(history) = shared.history(id) {
                    history.record(point, true);
                    let _ = app.emit_to(WINDOW, "battery-history-update", (id, vec![point]));
                }
                false
            });
            if let Some((id, reply)) = deletion.take() {
                let result = if !scanned || order.contains(&id) || active.contains_key(&id) {
                    Err("Dongle connected or USB scan unavailable".into())
                } else if first.as_ref() == Some(&id) && snapshot.first.is_none() {
                    Err("History migration has not completed".into())
                } else {
                    delete_dongle(&app, &shared, &id, &mut first)
                };
                if result.is_ok() {
                    if snapshot.first.as_ref() == Some(&id) {
                        snapshot.first = None;
                    }
                    let _ = app.emit_to(
                        WINDOW,
                        "battery-history-update",
                        (&id, Vec::<BatteryPoint>::new()),
                    );
                }
                let _ = reply.send(result);
            }
            if snapshot.first.is_none() {
                if first.is_none() {
                    let detected = order.iter().find(|id| reports.contains_key(*id));
                    match crate::battery_history::first_device(
                        &shared.history_dir,
                        detected.map(String::as_str),
                    ) {
                        Ok(id) => first = id,
                        Err(e) => eprintln!("first dongle: {e}"),
                    }
                }
                if let Some(id) = &first {
                    match shared
                        .ensure_history(id)
                        .and_then(|history| history.import_legacy())
                    {
                        Ok(()) => {
                            let mut current = shared.preferences.lock().unwrap();
                            let mut next = current.clone();
                            if !next.bind_first(id) {
                                snapshot.first = Some(id.clone());
                            } else {
                                match next.save(&app, &current) {
                                    Ok(()) => {
                                        *current = next;
                                        snapshot.first = Some(id.clone());
                                    }
                                    Err(e) => eprintln!("first dongle settings: {e}"),
                                }
                            }
                        }
                        Err(e) => eprintln!("legacy history {id}: {e}"),
                    }
                }
            }
            for id in active.keys() {
                connections
                    .entry(id.clone())
                    .or_insert_with(|| Connection::new(false));
                if let Err(e) = shared.ensure_history(id) {
                    eprintln!("history {id}: {e}")
                }
            }
        }
        snapshot.fallback.usb = status;
        let has_window = app.get_webview_window(WINDOW).is_some();
        let mut pending = Vec::new();
        let settings = {
            let settings = shared.preferences.lock().unwrap();
            let mut ports = shared.ports.lock().unwrap();
            ports.serials = active
                .iter()
                .map(|(id, d)| (id.clone(), d.serial.clone()))
                .collect();
            ports.route(&settings);
            for (id, report) in &reports {
                let connection = connections.get_mut(id).unwrap();
                if connection.request_rssi(report, has_window, settings.studio_rssi) {
                    if let Some(manager) = ports.managers.get(id) {
                        pending.push((
                            id.clone(),
                            manager.observe(report.sides.map(|side| side.configured)),
                        ));
                    }
                }
            }
            settings.clone()
        };
        for (id, connection) in &mut connections {
            if mock {
                mock_tick(
                    &mut connection.monitor,
                    step,
                    settings.studio_rssi,
                    mock_single || id == "Mock-B",
                );
            } else {
                let history = shared.history(id).ok();
                connection.update(&app, id, history.as_ref(), reports[id]);
            }
            let monitor = &mut connection.monitor;
            let alerts = monitor.low_battery(
                settings.notifications,
                settings.low_threshold,
                if mock {
                    [true; 2]
                } else {
                    connection.battery_ready
                },
            );
            for (index, alert) in alerts.into_iter().enumerate() {
                if let Some(level) = alert {
                    let language = settings.language;
                    let display_index = if settings.for_device(id).swap_sides
                        && monitor.status.sides[1].configured != Some(false)
                    {
                        1 - index
                    } else {
                        index
                    };
                    let side = if display_index == 0 {
                        language.text("左", "Left")
                    } else {
                        language.text("右", "Right")
                    };
                    let title =
                        language.text("キーボードのバッテリー残量低下", "Keyboard battery low");
                    if let Err(error) = app
                        .notification()
                        .builder()
                        .title(title)
                        .body(format!("nemu-link Dongle ({id}) · {side} · {level}%"))
                        .show()
                    {
                        eprintln!("notification: {error}");
                    }
                }
            }
        }
        for (id, receive) in pending {
            let monitor = &mut connections.get_mut(&id).unwrap().monitor;
            match receive() {
                Ok(observation) => {
                    monitor.rssi(DiagnosticStatus::Available, observation.sides, now_ms())
                }
                Err(DiagnosticStatus::Deferred) => None,
                Err(status) => monitor.rssi(status, [None; 2], now_ms()),
            };
        }
        snapshot.devices = connections
            .iter()
            .map(|(id, c)| (id.clone(), c.monitor.status))
            .collect();
        step = (step + 1) % 40;
        snapshot.histories = shared.histories.lock().unwrap().keys().cloned().collect();
        if shared
            .tray
            .send(crate::desktop::TrayEvent::Monitor(snapshot.clone()))
            .is_err()
        {
            break;
        }
        let delay = if mock {
            Duration::from_secs(2)
        } else {
            HID_INTERVAL
        }
        .saturating_sub(started.elapsed());
        match commands.recv_timeout(delay) {
            Ok(Command::Delete { id, reply }) => {
                if mock {
                    let _ = reply.send(Err("Cannot delete devices in mock mode".into()));
                } else {
                    deletion = Some((id, reply));
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            _ => break,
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
