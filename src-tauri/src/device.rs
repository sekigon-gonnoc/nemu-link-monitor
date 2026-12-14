use hidapi::{BusType, HidApi, HidDevice};
use std::collections::BTreeMap;

pub const VID: u16 = 0x1d50;
pub const PID: u16 = 0x615e;
const REPORT_ID: u8 = 0x7e;
const REPORT_SIZE: usize = 37;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Battery {
    pub configured: Option<bool>,
    pub connected: Option<bool>,
    pub percent: Option<u8>,
}

#[derive(Clone, Copy, Debug)]
pub struct Report {
    pub sides: [Battery; 2],
    pub battery_supported: bool,
}

#[derive(Debug, PartialEq)]
pub enum ReportError {
    Malformed,
    OtherRole,
    Version,
}

pub fn parse(data: &[u8]) -> Result<Report, ReportError> {
    if data.len() < REPORT_SIZE || data[0] != REPORT_ID || &data[16..20] != b"NMLK" {
        return Err(ReportError::Malformed);
    }
    if data[6] != 2 {
        return Err(ReportError::OtherRole);
    }
    if data[1] != 1 {
        return Err(ReportError::Version);
    }
    // Older firmware leaves these seven reserved bytes zeroed.
    if data[20] != b'B' || data[21] != 1 {
        return Ok(Report {
            sides: [Battery::default(); 2],
            battery_supported: false,
        });
    }
    let (count, known, connected) = (data[22], data[23], data[24]);
    if !(1..=2).contains(&count) || known >> count != 0 || connected & !known != 0 {
        return Err(ReportError::Malformed);
    }
    let mut sides = [Battery::default(); 2];
    for (index, side) in sides.iter_mut().enumerate() {
        let configured = index < usize::from(count);
        side.configured = Some(configured);
        if configured {
            if known & (1 << index) != 0 {
                // Firmware publishes the connection bit only after receiving a valid battery value.
                side.connected = Some(connected & (1 << index) != 0);
                let percent = data[25 + index];
                if percent > 100 {
                    return Err(ReportError::Malformed);
                }
                side.percent = Some(percent);
            } else if data[25 + index] != 255 {
                return Err(ReportError::Malformed);
            }
        }
    }
    Ok(Report {
        sides,
        battery_supported: true,
    })
}

#[derive(Clone, Copy, Debug, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum UsbStatus {
    Disconnected,
    Unavailable,
    Unsupported,
    Connected,
}

pub struct Dongle {
    device: HidDevice,
    pub serial: Option<String>,
}

pub enum ReadError {
    Io,
    Protocol(ReportError),
}

impl Dongle {
    pub fn read(&self) -> Result<Report, ReadError> {
        // Windows requests the collection's longest feature buffer (0x7c can be 64 bytes).
        let mut bytes = [0; 64];
        bytes[0] = REPORT_ID;
        let size = self
            .device
            .get_feature_report(&mut bytes)
            .map_err(|_| ReadError::Io)?;
        parse(
            bytes
                .get(..size)
                .ok_or(ReadError::Protocol(ReportError::Malformed))?,
        )
        .map_err(ReadError::Protocol)
    }
}

pub fn discover(
    api: &mut HidApi,
    active: &mut BTreeMap<String, Dongle>,
    order: &mut Vec<String>,
) -> UsbStatus {
    if api
        .reset_devices()
        .and_then(|()| api.add_devices(VID, PID))
        .is_err()
    {
        return UsbStatus::Unavailable;
    }
    let mut status = UsbStatus::Disconnected;
    let candidates: Vec<_> = api
        .device_list()
        .filter(|info| {
            info.vendor_id() == VID
                && info.product_id() == PID
                && info.usage_page() == 0xff00
                && info.usage() == 1
                && matches!(info.bus_type(), BusType::Usb | BusType::Unknown)
        })
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    for info in &candidates {
        let serial = info.serial_number().filter(|s| {
            !s.is_empty()
                && candidates
                    .iter()
                    .filter(|other| {
                        other
                            .serial_number()
                            .is_some_and(|v| v.eq_ignore_ascii_case(s))
                    })
                    .count()
                    == 1
        });
        let id = serial
            .map(|s| format!("USB-{}", s.to_ascii_uppercase()))
            .unwrap_or_else(|| {
                // Stable FNV-1a fingerprint for paths too long to use as filenames.
                let hash = info
                    .path()
                    .to_bytes()
                    .iter()
                    .fold(0xcbf29ce484222325u64, |h, b| {
                        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
                    });
                format!("HID-{hash:016x}")
            });
        order.push(id.clone());
        seen.insert(id.clone());
        if active.contains_key(&id) {
            continue;
        }
        let Ok(device) = info.open_device(api) else {
            status = UsbStatus::Unavailable;
            continue;
        };
        active.insert(
            id,
            Dongle {
                device,
                serial: serial.map(String::from),
            },
        );
    }
    active.retain(|id, _| seen.contains(id));
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> [u8; 64] {
        let mut bytes = [0; 64];
        bytes[0] = REPORT_ID;
        bytes[1] = 1;
        bytes[6] = 2;
        bytes[16..20].copy_from_slice(b"NMLK");
        bytes[20..27].copy_from_slice(&[b'B', 1, 2, 3, 1, 0, 42]);
        bytes
    }

    #[test]
    fn reads_padding_zero_and_disconnected_cached_level() {
        let report = parse(&fixture()).unwrap();
        assert_eq!(report.sides[0].percent, Some(0));
        assert_eq!(report.sides[0].connected, Some(true));
        assert_eq!(report.sides[1].percent, Some(42));
        assert_eq!(report.sides[1].connected, Some(false));
    }

    #[test]
    fn missing_invalid_and_peripheral_reports() {
        let mut bytes = fixture();
        assert_eq!(parse(&bytes[..36]).unwrap_err(), ReportError::Malformed);
        bytes[6] = 1;
        assert_eq!(parse(&bytes).unwrap_err(), ReportError::OtherRole);
        bytes[6] = 2;
        bytes[25] = 101;
        assert_eq!(parse(&bytes).unwrap_err(), ReportError::Malformed);
        bytes[20..27].fill(0);
        assert!(!parse(&bytes).unwrap().battery_supported);
    }

    #[test]
    fn single_source_and_unknown_battery_are_distinct() {
        let mut bytes = fixture();
        bytes[22..27].copy_from_slice(&[1, 0, 0, 255, 255]);
        let report = parse(&bytes).unwrap();
        assert_eq!(report.sides[0].configured, Some(true));
        assert_eq!(report.sides[0].percent, None);
        assert_eq!(report.sides[0].connected, None);
        assert_eq!(report.sides[1].configured, Some(false));
    }
}
