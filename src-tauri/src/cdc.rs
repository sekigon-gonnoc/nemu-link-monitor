use crate::rssi::DiagnosticStatus;
use prost::Message;
use serialport::{SerialPort, SerialPortType};
use std::{
    collections::VecDeque,
    io::ErrorKind,
    time::{Duration, Instant},
};

const SOF: u8 = 0xab;
const ESC: u8 = 0xac;
const EOF: u8 = 0xad;
pub const MAX_MESSAGE: usize = 64 * 1024;

#[derive(Clone, PartialEq, Message)]
pub struct Request {
    #[prost(uint32, tag = "1")]
    pub id: u32,
    #[prost(oneof = "request::Body", tags = "3, 4, 5, 6")]
    pub body: Option<request::Body>,
}

pub mod request {
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Body {
        #[prost(bytes, tag = "3")]
        Core(Vec<u8>),
        #[prost(bytes, tag = "4")]
        Behaviors(Vec<u8>),
        #[prost(bytes, tag = "5")]
        Keymap(Vec<u8>),
        #[prost(bytes, tag = "6")]
        Settings(Vec<u8>),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct Response {
    #[prost(oneof = "response::Body", tags = "1, 2")]
    pub body: Option<response::Body>,
}

pub mod response {
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Body {
        #[prost(message, tag = "1")]
        Reply(super::Reply),
        #[prost(bytes, tag = "2")]
        Notification(Vec<u8>),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct Reply {
    #[prost(uint32, tag = "1")]
    pub id: u32,
    #[prost(oneof = "reply::Body", tags = "2, 3, 4, 5, 6")]
    pub body: Option<reply::Body>,
}

pub mod reply {
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Body {
        #[prost(bytes, tag = "2")]
        Meta(Vec<u8>),
        #[prost(bytes, tag = "3")]
        Core(Vec<u8>),
        #[prost(bytes, tag = "4")]
        Behaviors(Vec<u8>),
        #[prost(bytes, tag = "5")]
        Keymap(Vec<u8>),
        #[prost(bytes, tag = "6")]
        Settings(Vec<u8>),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub serial: String,
    pub port: Option<String>,
}

pub struct Link {
    port: Box<dyn SerialPort>,
    decoder: FrameDecoder,
    decoded: VecDeque<response::Body>,
}

impl Link {
    pub fn candidates(
        target: &Target,
        vid: u16,
        pid: u16,
    ) -> Result<Vec<String>, DiagnosticStatus> {
        let ports = serialport::available_ports().map_err(|_| DiagnosticStatus::NoPort)?;
        Ok(ports
            .into_iter()
            .filter_map(|port| {
                let SerialPortType::UsbPort(info) = port.port_type else {
                    return None;
                };
                (info.vid == vid
                    && info.pid == pid
                    && accepts_port(target, info.serial_number.as_deref(), &port.port_name))
                .then_some(port.port_name)
            })
            .collect())
    }

    pub fn open_candidate(name: &str) -> Result<(Self, bool), DiagnosticStatus> {
        match Self::open(name) {
            #[cfg(windows)]
            Err(DiagnosticStatus::NoPort) => {
                let path = usb_serial_path(name).ok_or(DiagnosticStatus::NoPort)?;
                Self::open(&path).map(|link| (link, true))
            }
            result => result.map(|link| (link, false)),
        }
    }

    fn open(name: &str) -> Result<Self, DiagnosticStatus> {
        let port = serialport::new(name, 115_200)
            .timeout(Duration::from_millis(45))
            .dtr_on_open(true)
            .open()
            .map_err(|error| match error.kind() {
                serialport::ErrorKind::NoDevice
                | serialport::ErrorKind::Io(ErrorKind::NotFound) => DiagnosticStatus::NoPort,
                _ => DiagnosticStatus::Busy,
            })?;
        Ok(Self::with_port(port))
    }

    pub(crate) fn with_port(port: Box<dyn SerialPort>) -> Self {
        Self {
            port,
            decoder: FrameDecoder::default(),
            decoded: VecDeque::new(),
        }
    }

    pub fn write(&mut self, request: Request) -> Result<(), DiagnosticStatus> {
        self.port
            .write_all(&frame(&request.encode_to_vec()))
            .map_err(|_| DiagnosticStatus::NoPort)
    }

    pub fn poll(&mut self) -> Result<Option<response::Body>, DiagnosticStatus> {
        // This manager owns the only reader. Once data is ready, the regular
        // read can consume it without waiting for the next USB transfer.
        if self.decoded.is_empty()
            && self
                .port
                .bytes_to_read()
                .map_err(|_| DiagnosticStatus::NoPort)?
                == 0
        {
            return Ok(None);
        }
        self.receive()
    }

    pub fn receive(&mut self) -> Result<Option<response::Body>, DiagnosticStatus> {
        if let Some(packet) = self.decoded.pop_front() {
            return Ok(Some(packet));
        }
        let mut buffer = [0; 2048];
        match self.port.read(&mut buffer) {
            Ok(0) => return Err(DiagnosticStatus::NoPort),
            Ok(size) => {
                for byte in &buffer[..size] {
                    let Some(payload) = self.decoder.push(*byte) else {
                        continue;
                    };
                    if let Some(body) = Response::decode(payload.as_slice())
                        .ok()
                        .and_then(|msg| msg.body)
                    {
                        self.decoded.push_back(body);
                    }
                }
            }
            Err(error) if matches!(error.kind(), ErrorKind::Interrupted | ErrorKind::TimedOut) => {}
            Err(_) => return Err(DiagnosticStatus::NoPort),
        }
        Ok(self.decoded.pop_front())
    }

    pub fn exchange(
        &mut self,
        request: Request,
        deadline: Instant,
        mut notify: impl FnMut(Vec<u8>),
    ) -> Result<Reply, DiagnosticStatus> {
        if Instant::now() >= deadline {
            return Err(DiagnosticStatus::TimedOut);
        }
        let id = request.id;
        self.write(request)?;
        while Instant::now() < deadline {
            match self.receive()? {
                Some(response::Body::Reply(reply)) if reply.id == id => return Ok(reply),
                Some(response::Body::Notification(payload)) => notify(payload),
                _ => {}
            }
        }
        Err(DiagnosticStatus::TimedOut)
    }
}

// Windows may list a present USB CDC port without creating its COM alias.
// Only use the unique usbser mapping for an already serial-matched port.
#[cfg(windows)]
fn usb_serial_path(name: &str) -> Option<String> {
    use winreg::{enums::HKEY_LOCAL_MACHINE, types::FromRegValue, RegKey};
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"HARDWARE\DEVICEMAP\SERIALCOMM")
        .ok()?;
    let mut found = None;
    for entry in key.enum_values() {
        let (path, value) = entry.ok()?;
        if String::from_reg_value(&value)
            .ok()?
            .eq_ignore_ascii_case(name)
        {
            let suffix = path.strip_prefix(r"\Device\USBSER")?;
            if found.is_some() || suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            found = Some(format!(r"\\?\GLOBALROOT{path}"));
        }
    }
    found
}

fn accepts_port(target: &Target, serial: Option<&str>, name: &str) -> bool {
    !target.serial.is_empty()
        && serial.is_some_and(|serial| serial.eq_ignore_ascii_case(&target.serial))
        && target.port.as_ref().map_or_else(
            || !(cfg!(target_os = "macos") && name.starts_with("/dev/tty.")),
            |selected| name == selected,
        )
}

pub(crate) fn frame(payload: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(payload.len() + 2);
    output.push(SOF);
    for &byte in payload {
        if matches!(byte, SOF | ESC | EOF) {
            output.push(ESC);
        }
        output.push(byte);
    }
    output.push(EOF);
    output
}

#[derive(Default)]
pub(crate) struct FrameDecoder {
    payload: Option<Vec<u8>>,
    escaped: bool,
}

impl FrameDecoder {
    pub(crate) fn push(&mut self, byte: u8) -> Option<Vec<u8>> {
        if !self.escaped {
            match byte {
                SOF => {
                    self.payload = Some(Vec::new());
                    return None;
                }
                EOF => return self.payload.take(),
                ESC if self.payload.is_some() => {
                    self.escaped = true;
                    return None;
                }
                _ => {}
            }
        }
        self.escaped = false;
        if let Some(payload) = &mut self.payload {
            if payload.len() == MAX_MESSAGE {
                self.payload = None;
            } else {
                payload.push(byte);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_escaped_and_fragmented_frames_after_serial_noise() {
        let bytes = [SOF, 0, ESC, EOF];
        let mut decoder = FrameDecoder::default();
        let decoded = [0, 2, EOF]
            .into_iter()
            .chain(frame(&bytes))
            .filter_map(|byte| decoder.push(byte))
            .collect::<Vec<_>>();
        assert_eq!(decoded, [bytes]);
    }

    #[test]
    fn explicit_port_never_overrides_usb_serial_matching() {
        let target = Target {
            serial: "ABCD".into(),
            port: Some("COM10".into()),
        };
        assert!(accepts_port(&target, Some("abcd"), "COM10"));
        assert!(!accepts_port(&target, Some("ABCD"), "COM11"));
        assert!(!accepts_port(&target, Some("abcd1"), "COM10"));
        assert!(!accepts_port(&target, None, "COM10"));
    }
}
