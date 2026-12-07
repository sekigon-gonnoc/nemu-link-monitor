use crate::device::{Dongle, Report};

pub type Readings = Result<Observation, DiagnosticStatus>;

pub struct Observation {
    pub sides: [Option<i16>; 2],
}

pub trait RssiSource {
    // Passing the matched dongle and its current report allows a future source
    // to read cached RSSI directly from HID without changing monitor state or UI.
    fn read(&mut self, dongle: &Dongle, report: &Report) -> Readings;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DiagnosticStatus {
    #[default]
    Waiting,
    Disabled,
    NoPort,
    Busy,
    Locked,
    Unsupported,
    Released,
    TimedOut,
    Deferred,
    Available,
}
