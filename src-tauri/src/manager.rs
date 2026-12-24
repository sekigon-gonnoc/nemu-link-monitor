use crate::{
    cdc::{self, response, Link, Request, Response, Target},
    device::{PID, VID},
    rssi::{DiagnosticStatus, Readings},
    studio::{allocate_id, probe, Diagnostics},
};
use prost::Message;
use serde::Serialize;
use std::{
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::ipc::Channel;

const IDLE_NOTIFICATION_INTERVAL: Duration = Duration::from_millis(45);
const RPC_TIMEOUT: Duration = Duration::from_secs(12);
const MANAGER_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Event {
    Message { bytes: Vec<u8> },
    Disconnected { reason: &'static str },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    session: u64,
    vendor_id: u16,
    product_id: u16,
    product: &'static str,
}

type ResultSender<T> = Sender<Result<T, DiagnosticStatus>>;

enum Command {
    Select(Option<Target>),
    Observe {
        configured: [Option<bool>; 2],
        answer: ResultSender<crate::rssi::Observation>,
    },
    Attach(Channel<Event>, ResultSender<SessionInfo>),
    Send(u64, Request, ResultSender<()>),
    Detach(Option<u64>),
    SetRelease(bool),
    Exit,
}

#[derive(Clone)]
pub struct DeviceManager {
    commands: SyncSender<Command>,
}

impl DeviceManager {
    pub fn start() -> std::io::Result<Self> {
        let (commands, receiver) = mpsc::sync_channel(32);
        let manager = Manager::new();
        std::thread::Builder::new()
            .name("nemu-cdc".into())
            .spawn(move || manager.run(receiver))?;
        Ok(Self { commands })
    }

    pub fn select(&self, target: Option<Target>) -> bool {
        self.commands.try_send(Command::Select(target)).is_ok()
    }

    // Enqueue all dongles before waiting, with one deadline per polling cycle.
    pub fn observe(&self, configured: [Option<bool>; 2]) -> impl FnOnce() -> Readings + use<> {
        let (answer, result) = mpsc::channel();
        let queued = self
            .commands
            .try_send(Command::Observe { configured, answer })
            .is_ok();
        let deadline = Instant::now() + MANAGER_TIMEOUT;
        move || {
            if !queued {
                return Err(DiagnosticStatus::Busy);
            }
            result
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or(Err(DiagnosticStatus::TimedOut))
        }
    }

    pub fn attach(&self, events: Channel<Event>) -> Result<SessionInfo, String> {
        self.request(|answer| Command::Attach(events, answer))
            .map_err(describe)
    }

    pub fn send(&self, session: u64, bytes: Vec<u8>) -> Result<(), String> {
        if bytes.len() > cdc::MAX_MESSAGE {
            return Err("Studio RPC request is too large.".into());
        }
        let request = Request::decode(bytes.as_slice())
            .map_err(|_| "Invalid Studio RPC request.".to_owned())?;
        if request.id == 0 || request.body.is_none() {
            return Err("Invalid Studio RPC request.".into());
        }
        self.request(|answer| Command::Send(session, request, answer))
            .map_err(describe)
    }

    pub fn detach(&self, session: Option<u64>) {
        let _ = self.commands.try_send(Command::Detach(session));
    }

    pub fn set_release(&self, released: bool) {
        let _ = self.commands.try_send(Command::SetRelease(released));
    }

    pub fn stop(&self) {
        let _ = self.commands.try_send(Command::Exit);
    }

    fn request<T>(
        &self,
        command: impl FnOnce(ResultSender<T>) -> Command,
    ) -> Result<T, DiagnosticStatus> {
        let (answer, result) = mpsc::channel();
        self.commands
            .try_send(command(answer))
            .map_err(|_| DiagnosticStatus::Busy)?;
        result
            .recv_timeout(MANAGER_TIMEOUT)
            .map_err(|_| DiagnosticStatus::TimedOut)?
    }
}

fn describe(status: DiagnosticStatus) -> String {
    match status {
        DiagnosticStatus::Released => {
            "USB CDC has been released to the browser. Resume it in the tray first."
        }
        DiagnosticStatus::Busy | DiagnosticStatus::Deferred => {
            "The Studio port is occupied or another request is running."
        }
        DiagnosticStatus::Locked => "Unlock Studio on the keyboard to continue.",
        DiagnosticStatus::Unsupported => {
            "The dongle does not provide the expected Studio RPC connection."
        }
        DiagnosticStatus::TimedOut => "The dongle did not respond in time.",
        _ => "No matching nemu-link Studio port is connected.",
    }
    .into()
}

struct Editor {
    session: u64,
    events: Channel<Event>,
}

struct PendingRequest {
    wire_id: u32,
    editor_id: u32,
    session: u64,
    deadline: Instant,
}

struct ObservationRequest {
    configured: [Option<bool>; 2],
    answer: ResultSender<crate::rssi::Observation>,
    deadline: Instant,
}

fn route_reply(
    mut reply: cdc::Reply,
    pending: &PendingRequest,
    session: Option<u64>,
) -> Option<Response> {
    if reply.id != pending.wire_id || session != Some(pending.session) {
        return None;
    }
    reply.id = pending.editor_id;
    Some(Response {
        body: Some(response::Body::Reply(reply)),
    })
}

struct Manager {
    target: Option<Target>,
    link: Option<Link>,
    next_wire_id: u32,
    diagnostics_session: u32,
    editor: Option<Editor>,
    pending: Option<PendingRequest>,
    waiting_editor: Option<(u64, Request)>,
    waiting_observation: Option<ObservationRequest>,
    released: bool,
}

impl Manager {
    fn new() -> Self {
        let salt = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos();
        Self {
            target: None,
            link: None,
            next_wire_id: salt,
            diagnostics_session: (salt ^ std::process::id()).max(1),
            editor: None,
            pending: None,
            waiting_editor: None,
            waiting_observation: None,
            released: false,
        }
    }

    fn run(mut self, receiver: Receiver<Command>) {
        loop {
            // Monitor-only mode sleeps between observations. An attached editor
            // also needs unsolicited Studio notifications and in-flight replies.
            if self.editor.is_some() || self.pending.is_some() {
                // With no RPC pending, let the arrival of the next command wake
                // this thread rather than blocking in a serial read.
                let wait = if self.pending.is_some() {
                    Duration::ZERO
                } else {
                    IDLE_NOTIFICATION_INTERVAL
                };
                match receiver.recv_timeout(wait) {
                    Ok(command) => {
                        if !self.handle(command) {
                            break;
                        }
                        if self.pending.is_some() {
                            self.receive();
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => self.receive(),
                }
            } else {
                match receiver.recv() {
                    Ok(command) => {
                        if !self.handle(command) {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }

    fn handle(&mut self, command: Command) -> bool {
        match command {
            Command::Select(target) => {
                if self.target != target {
                    self.drop_link("The monitored dongle changed or was disconnected.");
                    self.target = target;
                }
            }
            Command::Observe { configured, answer } => {
                if self.pending.is_some() {
                    let request = ObservationRequest {
                        configured,
                        answer,
                        deadline: Instant::now() + Duration::from_secs(2),
                    };
                    if let Some(previous) = self.waiting_observation.replace(request) {
                        let _ = previous.answer.send(Err(DiagnosticStatus::Deferred));
                    }
                } else {
                    let _ = answer.send(self.observe(configured));
                }
            }
            Command::Attach(events, answer) => {
                let result = self.attach(events);
                let attached = result.is_ok();
                if answer.send(result).is_err() && attached {
                    self.editor = None;
                }
            }
            Command::Send(session, request, answer) => {
                let _ = answer.send(self.send(session, request));
            }
            Command::Detach(session) => {
                if session.is_none()
                    || self
                        .editor
                        .as_ref()
                        .is_some_and(|editor| Some(editor.session) == session)
                {
                    self.editor = None;
                    self.waiting_editor = None;
                }
            }
            Command::SetRelease(released) => {
                self.released = released;
                if released {
                    self.drop_link("USB CDC was released to the browser.");
                }
            }
            Command::Exit => {
                self.drop_link("Dongle disconnected.");
                return false;
            }
        }
        true
    }

    fn ensure_link(&mut self) -> Result<(), DiagnosticStatus> {
        if self.released {
            return Err(DiagnosticStatus::Released);
        }
        if self.link.is_some() {
            return Ok(());
        }
        let target = self.target.as_ref().ok_or(DiagnosticStatus::NoPort)?;
        let mut status = DiagnosticStatus::NoPort;
        for path in Link::candidates(target, VID, PID)? {
            let (mut candidate, direct) = match Link::open_candidate(&path) {
                Ok(candidate) => candidate,
                Err(error) => {
                    status = error;
                    continue;
                }
            };
            match probe(
                &mut candidate,
                allocate_id(&mut self.next_wire_id),
                direct.then_some(target.serial.as_str()),
            ) {
                Ok(()) => {
                    self.link = Some(candidate);
                    return Ok(());
                }
                Err(error) => status = error,
            }
        }
        Err(status)
    }

    fn observe(&mut self, configured: [Option<bool>; 2]) -> Readings {
        if self.pending.is_some() {
            return Err(DiagnosticStatus::Deferred);
        }
        self.ensure_link()?;
        let mut notify = |payload| Self::notify(self.editor.as_ref(), payload);
        let result = Diagnostics {
            link: self.link.as_mut().unwrap(),
            next_id: &mut self.next_wire_id,
            session: self.diagnostics_session,
            deadline: Instant::now() + Duration::from_millis(950),
            notify: &mut notify,
        }
        .read(configured);
        if matches!(
            result,
            Err(DiagnosticStatus::NoPort | DiagnosticStatus::TimedOut)
        ) {
            self.drop_link("USB CDC connection lost.");
        }
        result
    }

    fn attach(&mut self, events: Channel<Event>) -> Result<SessionInfo, DiagnosticStatus> {
        self.ensure_link()?;
        if self.editor.is_some() {
            return Err(DiagnosticStatus::Busy);
        }
        // Stale requests from before a USB reconnect must never match a new editor.
        static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
        let session = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
        self.editor = Some(Editor { session, events });
        Ok(SessionInfo {
            session,
            vendor_id: VID,
            product_id: PID,
            product: "nemu-link Dongle",
        })
    }

    fn send(&mut self, session: u64, mut request: Request) -> Result<(), DiagnosticStatus> {
        if self.editor.as_ref().map(|editor| editor.session) != Some(session) {
            return Err(DiagnosticStatus::NoPort);
        }
        if let Some(pending) = &self.pending {
            if pending.session != session && self.waiting_editor.is_none() {
                self.waiting_editor = Some((session, request));
                return Ok(());
            }
            return Err(DiagnosticStatus::Busy);
        }
        let link = self.link.as_mut().ok_or(DiagnosticStatus::NoPort)?;
        let editor_id = request.id;
        request.id = allocate_id(&mut self.next_wire_id);
        let wire_id = request.id;
        if let Err(status) = link.write(request) {
            self.drop_link("USB CDC write failed.");
            return Err(status);
        }
        self.pending = Some(PendingRequest {
            wire_id,
            editor_id,
            session,
            deadline: Instant::now() + RPC_TIMEOUT,
        });
        Ok(())
    }

    fn receive(&mut self) {
        if self
            .waiting_observation
            .as_ref()
            .is_some_and(|request| Instant::now() >= request.deadline)
        {
            let _ = self
                .waiting_observation
                .take()
                .unwrap()
                .answer
                .send(Err(DiagnosticStatus::Deferred));
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| Instant::now() >= pending.deadline)
        {
            self.drop_link("Studio RPC timed out.");
            return;
        }
        let Some(link) = self.link.as_mut() else {
            self.drop_link("USB CDC connection lost.");
            return;
        };
        let received = if self.pending.is_some() {
            link.receive()
        } else {
            link.poll()
        };
        match received {
            Ok(Some(response::Body::Notification(payload))) => {
                Self::notify(self.editor.as_ref(), payload)
            }
            Ok(Some(response::Body::Reply(reply))) => {
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.wire_id == reply.id)
                {
                    let pending = self.pending.take().unwrap();
                    if let Some(editor) = &self.editor {
                        if let Some(response) = route_reply(reply, &pending, Some(editor.session)) {
                            let _ = editor.events.send(Event::Message {
                                bytes: response.encode_to_vec(),
                            });
                        }
                    }
                    self.resume_waiting();
                }
            }
            Ok(None) => {}
            Err(_) => self.drop_link("USB CDC connection lost."),
        }
    }

    fn resume_waiting(&mut self) {
        if let Some(observation) = self.waiting_observation.take() {
            let result = if Instant::now() < observation.deadline {
                self.observe(observation.configured)
            } else {
                Err(DiagnosticStatus::Deferred)
            };
            let _ = observation.answer.send(result);
        }
        if let Some((session, request)) = self.waiting_editor.take() {
            let _ = self.send(session, request);
        }
    }

    fn notify(editor: Option<&Editor>, payload: Vec<u8>) {
        if let Some(editor) = editor {
            let response = Response {
                body: Some(response::Body::Notification(payload)),
            };
            let _ = editor.events.send(Event::Message {
                bytes: response.encode_to_vec(),
            });
        }
    }

    fn drop_link(&mut self, reason: &'static str) {
        self.link = None;
        self.pending = None;
        self.waiting_editor = None;
        if let Some(observation) = self.waiting_observation.take() {
            let _ = observation.answer.send(Err(DiagnosticStatus::NoPort));
        }
        if let Some(editor) = self.editor.take() {
            let _ = editor.events.send(Event::Disconnected { reason });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_windows_stay_bound_when_tray_changes_or_dongle_disconnects() {
        let mut settings = crate::Preferences::default();
        let mut ports = crate::Ports::default();
        let mut receivers = Vec::new();
        for id in ["USB-A", "USB-B"] {
            ports.windows.insert(format!("studio-{id}"), id.into());
            ports.serials.insert(id.into(), Some(id.into()));
            let (commands, receiver) = mpsc::sync_channel(32);
            ports.managers.insert(id.into(), DeviceManager { commands });
            receivers.push(receiver);
        }
        ports.windows.insert("studio-startup".into(), String::new());
        ports.route(&settings);
        assert_eq!(ports.windows["studio-startup"], "USB-A");
        settings.primary = "USB-B".into();
        ports.route(&settings);
        assert_eq!(ports.windows["studio-startup"], "USB-A");
        for (i, id) in ["USB-A", "USB-B"].iter().enumerate() {
            let manager = ports.studio_manager(&format!("studio-{id}")).unwrap();
            manager.detach(Some(i as u64));
            for _ in 0..2 {
                assert!(
                    matches!(receivers[i].try_recv(),Ok(Command::Select(Some(target))) if target.serial==*id)
                );
            }
            assert!(
                matches!(receivers[i].try_recv(),Ok(Command::Detach(Some(session))) if session==i as u64)
            );
        }
        ports.serials.remove("USB-B");
        ports.route(&settings);
        assert!(ports.studio_manager("studio-USB-B").is_none());
        assert!(ports.studio_manager("studio-USB-A").is_some());
        assert!(ports.studio_manager("studio-unknown").is_none());
    }

    use crate::cdc::{reply, Reply};

    #[test]
    fn only_matching_editor_gets_its_original_request_id() {
        let pending = PendingRequest {
            wire_id: 9,
            editor_id: 1,
            session: 22,
            deadline: Instant::now(),
        };
        let reply = |id| Reply {
            id,
            body: Some(reply::Body::Core(vec![8, 1])),
        };
        assert!(route_reply(reply(8), &pending, Some(22)).is_none());
        assert!(route_reply(reply(9), &pending, Some(23)).is_none());
        let Some(response::Body::Reply(reply)) =
            route_reply(reply(9), &pending, Some(22)).unwrap().body
        else {
            panic!("missing reply")
        };
        assert_eq!(reply.id, 1);
        assert_eq!(reply.body, Some(reply::Body::Core(vec![8, 1])));
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn sequential_schema_requests_do_not_wait_for_the_idle_serial_read() {
        use crate::cdc::{frame, reply, request, FrameDecoder};
        use serialport::{SerialPort, TTYPort};
        use std::io::{Read, Write};

        // A roughly 6 KiB schema is retrieved by Studio in 32-byte RPC chunks.
        const REQUESTS: u32 = 188;
        let (mut host, mut peer) = TTYPort::pair().unwrap();
        host.set_timeout(Duration::from_millis(45)).unwrap();
        peer.set_timeout(Duration::from_secs(2)).unwrap();
        let (notify, send_notification) = mpsc::channel();
        let dongle = std::thread::spawn(move || {
            let mut decoder = FrameDecoder::default();
            for _ in 0..REQUESTS {
                let request = loop {
                    let mut byte = [0];
                    peer.read_exact(&mut byte).unwrap();
                    if let Some(frame) = decoder.push(byte[0]) {
                        break Request::decode(frame.as_slice()).unwrap();
                    }
                };
                let response = Response {
                    body: Some(response::Body::Reply(cdc::Reply {
                        id: request.id,
                        body: Some(reply::Body::Settings(vec![0; 80])),
                    })),
                };
                peer.write_all(&frame(&response.encode_to_vec())).unwrap();
            }
            send_notification
                .recv_timeout(Duration::from_secs(2))
                .unwrap();
            let notification = Response {
                body: Some(response::Body::Notification(vec![0x12, 0x02, 0x08, 0x01])),
            };
            peer.write_all(&frame(&notification.encode_to_vec()))
                .unwrap();
            // Keep the PTY open until the manager consumes the notification.
            let _ = peer.read_exact(&mut [0]);
        });

        let (commands, receiver) = mpsc::sync_channel(32);
        let device = DeviceManager { commands };
        let mut manager = Manager::new();
        manager.link = Some(Link::with_port(Box::new(host)));
        let manager_thread = std::thread::spawn(move || manager.run(receiver));
        let (replies, received) = mpsc::channel();
        let editor = device
            .attach(Channel::new(move |body| {
                let event: serde_json::Value = body.deserialize()?;
                let _ = replies.send(event);
                Ok(())
            }))
            .unwrap();

        let start = Instant::now();
        for id in 1..=REQUESTS {
            // Leave time for the manager to enter its idle path between requests.
            std::thread::sleep(Duration::from_millis(2));
            device
                .send(
                    editor.session,
                    Request {
                        id,
                        body: Some(request::Body::Settings(vec![0x0a, 0x02, 0x08, 0x01])),
                    }
                    .encode_to_vec(),
                )
                .unwrap();
            let event = received.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(event["type"], "message");
        }
        let elapsed = start.elapsed();

        // An unsolicited notification must still arrive while no command is pending.
        notify.send(()).unwrap();
        let event = received.recv_timeout(Duration::from_secs(2)).unwrap();
        let payload: Vec<u8> = serde_json::from_value(event["bytes"].clone()).unwrap();
        assert!(matches!(
            Response::decode(payload.as_slice()).unwrap().body,
            Some(response::Body::Notification(_))
        ));

        device.stop();
        manager_thread.join().unwrap();
        dongle.join().unwrap();
        eprintln!("{REQUESTS} sequential schema RPCs: {elapsed:.3?}");
        assert!(
            elapsed < Duration::from_secs(3),
            "schema traffic stalled: {elapsed:.3?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn one_cdc_link_serves_monitor_after_editor_detaches_during_request() {
        use crate::cdc::{frame, request, FrameDecoder};
        use serialport::{SerialPort, TTYPort};
        use std::io::{Read, Write};

        let (host, mut device) = TTYPort::pair().unwrap();
        let mut host = host;
        host.set_timeout(Duration::from_millis(45)).unwrap();
        device.set_timeout(Duration::from_secs(2)).unwrap();
        let peer = std::thread::spawn(move || {
            let read_request = |device: &mut TTYPort| {
                let mut decoder = FrameDecoder::default();
                loop {
                    let mut byte = [0];
                    device.read_exact(&mut byte).unwrap();
                    if let Some(frame) = decoder.push(byte[0]) {
                        break Request::decode(frame.as_slice()).unwrap();
                    }
                }
            };
            let write_reply = |device: &mut TTYPort, req: Request, body| {
                let payload = Response {
                    body: Some(response::Body::Reply(Reply {
                        id: req.id,
                        body: Some(body),
                    })),
                };
                device.write_all(&frame(&payload.encode_to_vec())).unwrap();
            };
            let first = read_request(&mut device);
            assert!(matches!(first.body, Some(request::Body::Core(_))));
            let first_wire = first.id;
            write_reply(&mut device, first, reply::Body::Core(vec![8, 1]));

            let second = read_request(&mut device);
            assert_ne!(first_wire, second.id);
            assert!(matches!(second.body, Some(request::Body::Core(_))));
            write_reply(&mut device, second, reply::Body::Core(vec![8, 1]));
            // Keep the PTY open until the host drains the last response.
            let _ = device.read_exact(&mut [0]);
        });

        let mut manager = Manager::new();
        manager.link = Some(Link::with_port(Box::new(host)));
        let first_editor = manager.attach(Channel::new(|_| Ok(()))).unwrap();
        let request = || Request {
            id: 1,
            body: Some(request::Body::Core(vec![8, 1])),
        };
        manager.send(first_editor.session, request()).unwrap();
        let (answer, observation) = mpsc::channel();
        manager.handle(Command::Observe {
            configured: [Some(false); 2],
            answer,
        });
        assert!(observation.try_recv().is_err());
        manager.handle(Command::Detach(Some(first_editor.session)));

        let (messages, received) = mpsc::channel();
        let second_editor = manager
            .attach(Channel::new(move |event| {
                let event: serde_json::Value = event.deserialize()?;
                let _ = messages.send(event);
                Ok(())
            }))
            .unwrap();
        // The new Studio client also starts at request 1. Its command must
        // wait for the old editor's request ID to retire on the shared wire.
        manager.send(second_editor.session, request()).unwrap();
        assert!(manager.waiting_editor.is_some());
        let until = Instant::now() + Duration::from_secs(2);
        while manager.pending.is_some() && Instant::now() < until {
            manager.receive();
        }
        assert!(manager.pending.is_none());
        assert_eq!(observation.try_recv().unwrap().unwrap().sides, [None, None]);
        let result = received.try_recv().unwrap();
        assert_eq!(result["type"], "message");
        let bytes: Vec<u8> = serde_json::from_value(result["bytes"].clone()).unwrap();
        let Some(response::Body::Reply(reply)) = Response::decode(bytes.as_slice()).unwrap().body
        else {
            panic!("missing reply");
        };
        assert_eq!(reply.id, 1);
        assert!(received.try_recv().is_err());
        manager.handle(Command::Detach(Some(second_editor.session)));
        assert!(manager.link.is_some());
        manager.handle(Command::SetRelease(true));
        assert!(manager.link.is_none());
        assert_eq!(manager.ensure_link(), Err(DiagnosticStatus::Released));
        peer.join().unwrap();
    }
}
