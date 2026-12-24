use crate::{
    cdc::{reply, request, Link, Reply, Request},
    rssi::{DiagnosticStatus, Observation, Readings},
};
use prost::Message;
use std::time::{Duration, Instant};

const READ: u32 = 2;
const S16: u32 = 6;
// Stable IDs from settings_schema_generated.h, group nemu-link/shared-diagnostics/link.
const RSSI_SETTINGS: [u32; 2] = [0xa135997e, 0x1d487400];
#[derive(Clone, PartialEq, Message)]
struct SettingsRequest {
    #[prost(message, optional, tag = "1")]
    command: Option<ReadCommand>,
}

#[derive(Clone, PartialEq, Message)]
struct ReadCommand {
    #[prost(uint32, tag = "1")]
    operation: u32,
    // Target field 2 defaults to local. Use dongle-local diagnostic IDs.
    #[prost(uint32, tag = "3")]
    session: u32,
    #[prost(uint32, tag = "4")]
    sequence: u32,
    #[prost(uint32, tag = "6")]
    setting: u32,
    #[prost(uint32, tag = "9")]
    value_type: u32,
}

#[derive(Clone, PartialEq, Message)]
struct Meta {
    #[prost(uint32, tag = "2")]
    error: u32,
}

#[derive(Clone, PartialEq, Message)]
struct SettingsResponse {
    #[prost(uint32, tag = "1")]
    operation: u32,
    #[prost(uint32, tag = "2")]
    error: u32,
    #[prost(uint32, tag = "3")]
    value_type: u32,
    #[prost(uint32, tag = "5")]
    session: u32,
    #[prost(uint32, tag = "6")]
    sequence: u32,
    #[prost(bytes = "vec", tag = "11")]
    value: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
struct CoreInfo {
    #[prost(bytes, optional, tag = "1")]
    device_info: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
struct DeviceInfo {
    #[prost(bytes, tag = "2")]
    serial: Vec<u8>,
}

fn matches_serial(info: &[u8], expected: &str) -> bool {
    DeviceInfo::decode(info).is_ok_and(|device| {
        !device.serial.is_empty()
            && expected.eq_ignore_ascii_case(
                &device
                    .serial
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<String>(),
            )
    })
}

pub fn probe(link: &mut Link, id: u32, expected: Option<&str>) -> Result<(), DiagnosticStatus> {
    // Studio get_device_info is available even if the firmware is locked.
    let reply = link.exchange(
        Request {
            id,
            body: Some(request::Body::Core(vec![0x08, 0x01])),
        },
        Instant::now() + Duration::from_millis(250),
        |_| {},
    )?;
    if let Some(reply::Body::Core(data)) = reply.body {
        if let Some(info) = CoreInfo::decode(data.as_slice())
            .ok()
            .and_then(|core| core.device_info)
        {
            // A usbser device number can be reassigned during hotplug.
            if expected.is_some_and(|serial| !matches_serial(&info, serial)) {
                return Err(DiagnosticStatus::NoPort);
            }
            return Ok(());
        }
    }
    Err(DiagnosticStatus::Unsupported)
}

pub struct Diagnostics<'a> {
    pub link: &'a mut Link,
    pub next_id: &'a mut u32,
    pub session: u32,
    pub deadline: Instant,
    pub notify: &'a mut dyn FnMut(Vec<u8>),
}

pub fn allocate_id(next: &mut u32) -> u32 {
    *next = next.wrapping_add(1).max(1);
    *next
}

impl Diagnostics<'_> {
    pub fn read(&mut self, configured: [Option<bool>; 2]) -> Readings {
        let mut sides = [None; 2];
        for (index, setting) in RSSI_SETTINGS.into_iter().enumerate() {
            if configured[index] != Some(false) {
                sides[index] = rssi_value(i16::from_le_bytes(self.read_setting(setting, S16)?))?;
            }
        }
        Ok(Observation { sides })
    }

    fn read_setting<const N: usize>(
        &mut self,
        setting: u32,
        value_type: u32,
    ) -> Result<[u8; N], DiagnosticStatus> {
        let id = allocate_id(self.next_id);
        let command = SettingsRequest {
            command: Some(ReadCommand {
                operation: READ,
                session: self.session,
                sequence: id,
                setting,
                value_type,
            }),
        };
        let request = Request {
            id,
            body: Some(request::Body::Settings(command.encode_to_vec())),
        };
        let deadline = self
            .deadline
            .min(Instant::now() + Duration::from_millis(350));
        let reply = self.link.exchange(request, deadline, &mut self.notify)?;
        decode_value(reply, self.session, id, value_type)
    }
}

fn decode_value<const N: usize>(
    reply: Reply,
    session: u32,
    sequence: u32,
    value_type: u32,
) -> Result<[u8; N], DiagnosticStatus> {
    let settings = match reply.body {
        Some(reply::Body::Settings(data)) => {
            SettingsResponse::decode(data.as_slice()).map_err(|_| DiagnosticStatus::Unsupported)?
        }
        Some(reply::Body::Meta(data)) => {
            let meta = Meta::decode(data.as_slice()).map_err(|_| DiagnosticStatus::Unsupported)?;
            return Err(if meta.error == 1 {
                DiagnosticStatus::Locked
            } else {
                DiagnosticStatus::Unsupported
            });
        }
        _ => return Err(DiagnosticStatus::Unsupported),
    };
    if settings.operation != READ || settings.session != session || settings.sequence != sequence {
        return Err(DiagnosticStatus::Unsupported);
    }
    if settings.error == 7 {
        return Err(DiagnosticStatus::Locked);
    }
    if settings.error != 0 || settings.value_type != value_type {
        return Err(DiagnosticStatus::Unsupported);
    }
    settings
        .value
        .try_into()
        .map_err(|_| DiagnosticStatus::Unsupported)
}

fn rssi_value(value: i16) -> Result<Option<i16>, DiagnosticStatus> {
    match value {
        -128 => Ok(None),
        -127..=0 => Ok(Some(value)),
        _ => Err(DiagnosticStatus::Unsupported),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_port_requires_matching_device_id() {
        let info = [0x0a, 0, 0x12, 3, 0, 0xab, 0x45];
        assert!(matches_serial(&info, "00ab45"));
        assert!(!matches_serial(&info, "00AB46"));
        assert!(!matches_serial(&[], ""));
    }

    #[test]
    fn rssi_response_distinguishes_cached_dbm_missing_and_wrong_sequence() {
        let response = |value: i16, sequence| Reply {
            id: 1,
            body: Some(reply::Body::Settings(
                SettingsResponse {
                    operation: READ,
                    sequence,
                    session: 5,
                    error: 0,
                    value_type: S16,
                    value: value.to_le_bytes().to_vec(),
                }
                .encode_to_vec(),
            )),
        };
        assert_eq!(
            decode_value(response(-55, 7), 5, 7, S16)
                .map(i16::from_le_bytes)
                .and_then(rssi_value),
            Ok(Some(-55))
        );
        assert_eq!(
            decode_value(response(-128, 7), 5, 7, S16)
                .map(i16::from_le_bytes)
                .and_then(rssi_value),
            Ok(None)
        );
        assert_eq!(
            decode_value::<2>(response(-55, 6), 5, 7, S16),
            Err(DiagnosticStatus::Unsupported)
        );
    }
}
