use crate::{
    device::{Battery, Report, UsbStatus},
    rssi::DiagnosticStatus,
};
use serde::Serialize;
use std::{
    collections::VecDeque,
    time::{SystemTime, UNIX_EPOCH},
};

pub const HISTORY_CAPACITY: usize = 360;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Side {
    pub configured: Option<bool>,
    pub connected: Option<bool>,
    pub battery: Option<u8>,
    pub rssi: Option<i16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub usb: UsbStatus,
    pub battery_supported: bool,
    pub diagnostics: DiagnosticStatus,
    pub sides: [Side; 2],
    pub mock: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Sample {
    pub at: u64,
    pub rssi: [Option<i16>; 2],
}

#[derive(Clone, Debug, Serialize)]
pub struct Update {
    pub revision: u64,
    pub generation: u64,
    pub status: Status,
    pub point: Option<Sample>,
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
    #[serde(flatten)]
    pub update: Update,
    pub history: Vec<Sample>,
    pub capacity: usize,
}

pub struct Monitor {
    pub status: Status,
    history: VecDeque<Sample>,
    low_notified: [bool; 2],
    revision: u64,
    generation: u64,
}

impl Monitor {
    pub fn new(mock: bool) -> Self {
        Self {
            status: Status {
                usb: UsbStatus::Disconnected,
                battery_supported: false,
                diagnostics: DiagnosticStatus::Waiting,
                sides: [Side::default(); 2],
                mock,
            },
            history: VecDeque::with_capacity(HISTORY_CAPACITY),
            low_notified: [false; 2],
            revision: 0,
            generation: 0,
        }
    }

    pub fn reset(&mut self) {
        let (revision, generation) = (self.revision, self.generation + 1);
        *self = Self::new(self.status.mock);
        self.revision = revision;
        self.generation = generation;
    }

    pub fn report(&mut self, report: Report) {
        self.status.usb = UsbStatus::Connected;
        self.status.battery_supported = report.battery_supported;
        for (
            side,
            Battery {
                configured,
                connected,
                percent,
            },
        ) in self.status.sides.iter_mut().zip(report.sides)
        {
            side.configured = configured;
            side.connected = connected;
            side.battery = percent;
            if configured == Some(false) {
                *side = Side {
                    configured,
                    ..Side::default()
                };
            }
        }
    }

    pub fn disconnected(&mut self, status: UsbStatus) -> Option<Sample> {
        self.status.usb = status;
        for side in &mut self.status.sides {
            side.connected = None;
        }
        self.rssi(DiagnosticStatus::Waiting, [None; 2], now_ms())
    }

    pub fn rssi(
        &mut self,
        status: DiagnosticStatus,
        values: [Option<i16>; 2],
        at: u64,
    ) -> Option<Sample> {
        self.status.diagnostics = status;
        let mut plotted = values;
        for (index, side) in self.status.sides.iter_mut().enumerate() {
            if let Some(value) = values[index] {
                side.rssi = Some(value);
            }
            // A dongle can return a cached value while the keyboard is asleep.
            if side.connected == Some(false) || side.configured == Some(false) {
                plotted[index] = None;
            }
        }
        if plotted == [None; 2]
            && self
                .history
                .back()
                .is_none_or(|last| last.rssi == [None; 2])
        {
            return None;
        }
        let at = self.history.back().map_or(at, |last| at.max(last.at + 1));
        let sample = Sample { at, rssi: plotted };
        if self.history.len() == HISTORY_CAPACITY {
            self.history.pop_front();
        }
        self.history.push_back(sample);
        Some(sample)
    }

    pub fn low_battery(
        &mut self,
        enabled: bool,
        threshold: u8,
        ready: [bool; 2],
    ) -> [Option<u8>; 2] {
        let mut alerts = [None; 2];
        for (index, side) in self.status.sides.iter().enumerate() {
            if !ready[index] {
                continue;
            }
            if let Some(level) = side.battery.filter(|_| side.connected == Some(true)) {
                if level > threshold {
                    self.low_notified[index] = false;
                } else if enabled && !self.low_notified[index] {
                    self.low_notified[index] = true;
                    alerts[index] = Some(level);
                }
            }
        }
        alerts
    }

    pub fn advance(&mut self, point: Option<Sample>) -> Update {
        self.revision += 1;
        self.update(point)
    }

    fn update(&self, point: Option<Sample>) -> Update {
        Update {
            revision: self.revision,
            generation: self.generation,
            status: self.status,
            point,
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            update: self.update(None),
            history: self.history.iter().copied().collect(),
            capacity: HISTORY_CAPACITY,
        }
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(level: u8, connected: bool) -> Report {
        Report {
            sides: [
                Battery {
                    configured: Some(true),
                    connected: Some(connected),
                    percent: Some(level),
                },
                Battery {
                    configured: Some(false),
                    ..Battery::default()
                },
            ],
            battery_supported: true,
        }
    }

    #[test]
    fn low_battery_rearms_only_after_recovery() {
        let mut monitor = Monitor::new(false);
        monitor.report(report(15, true));
        assert_eq!(monitor.low_battery(true, 20, [true; 2]), [Some(15), None]);
        monitor.disconnected(UsbStatus::Disconnected);
        monitor.report(report(14, true));
        assert_eq!(monitor.low_battery(true, 20, [true; 2]), [None, None]);
        monitor.report(report(21, true));
        assert_eq!(monitor.low_battery(true, 20, [true; 2]), [None, None]);
        monitor.report(report(20, true));
        assert_eq!(monitor.low_battery(true, 20, [true; 2]), [Some(20), None]);
    }

    #[test]
    fn history_is_bounded_and_caches_last_rssi_across_gaps() {
        let mut monitor = Monitor::new(false);
        monitor.report(report(35, true));
        for at in 0..HISTORY_CAPACITY as u64 + 10 {
            monitor.rssi(DiagnosticStatus::Available, [Some(-55), None], at);
        }
        assert_eq!(monitor.snapshot().history.len(), HISTORY_CAPACITY);
        let point = monitor.disconnected(UsbStatus::Disconnected).unwrap();
        assert_eq!(point.rssi, [None, None]);
        assert_eq!(monitor.status.sides[0].rssi, Some(-55));
        assert_eq!(monitor.status.sides[0].connected, None);
        assert!(monitor.disconnected(UsbStatus::Disconnected).is_none());
        monitor.reset();
        assert!(monitor.snapshot().history.is_empty());
        assert_eq!(monitor.status.sides[0].rssi, None);
    }
}
