pub type Readings = Result<Observation, DiagnosticStatus>;

pub struct Observation {
    pub sides: [Option<i16>; 2],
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
