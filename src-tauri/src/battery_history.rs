use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    sync::{
        mpsc::{self, Receiver, SyncSender, TrySendError},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

const YEAR_MS: u64 = 365 * 24 * 60 * 60 * 1000;
const RAM_HISTORY_MS: u64 = 60 * 60 * 1000;
const RAM_HISTORY_CAPACITY: usize = 60;
const FLUSH_INTERVAL: Duration = Duration::from_secs(5 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(60);
const RETENTION_CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_BUFFERED: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatteryPoint {
    pub at: u64,
    pub left: Option<f64>,
    pub right: Option<f64>,
}

enum Command {
    Record {
        point: BatteryPoint,
        persist: bool,
    },
    Load {
        from: u64,
        to: u64,
        reply: mpsc::Sender<io::Result<Vec<BatteryPoint>>>,
    },
    Import(mpsc::Sender<io::Result<()>>),
    Clear(mpsc::Sender<io::Result<()>>),
    Shutdown(mpsc::Sender<()>),
}

#[derive(Clone)]
pub struct BatteryHistory {
    tx: SyncSender<Command>,
    accepting: Arc<Mutex<bool>>,
    buffered: Arc<AtomicUsize>,
}

impl BatteryHistory {
    pub fn start(directory: PathBuf) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(2048);
        let buffered = Arc::new(AtomicUsize::new(0));
        let worker_buffered = buffered.clone();
        thread::Builder::new()
            .name("battery-history".into())
            .spawn(move || storage_loop(directory, rx, worker_buffered))?;
        Ok(Self {
            tx,
            accepting: Arc::new(Mutex::new(true)),
            buffered,
        })
    }

    pub fn record(&self, point: BatteryPoint, persist: bool) -> bool {
        let accepting = self.accepting.lock().unwrap();
        if !*accepting {
            return false;
        }
        if persist
            && self
                .buffered
                .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                    (count < MAX_BUFFERED).then_some(count + 1)
                })
                .is_err()
        {
            eprintln!("battery history buffer is full; sample will be retried");
            return false;
        }
        match self.tx.try_send(Command::Record { point, persist }) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                if persist {
                    self.buffered.fetch_sub(1, Ordering::AcqRel);
                }
                eprintln!("battery history queue is full; sample will be retried");
                false
            }
            Err(TrySendError::Disconnected(_)) => {
                if persist {
                    self.buffered.fetch_sub(1, Ordering::AcqRel);
                }
                false
            }
        }
    }

    pub fn load(&self, from: u64, to: u64) -> io::Result<Vec<BatteryPoint>> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send(Command::Load {
                from,
                to,
                reply: tx,
            })
            .map_err(send_error)?;
        rx.recv().map_err(receive_error)?
    }

    pub fn import_legacy(&self) -> io::Result<()> {
        let (tx, rx) = mpsc::channel();
        self.tx.send(Command::Import(tx)).map_err(send_error)?;
        rx.recv().map_err(receive_error)?
    }

    pub fn clear(&self) -> io::Result<()> {
        let (tx, rx) = mpsc::channel();
        self.tx.send(Command::Clear(tx)).map_err(send_error)?;
        rx.recv().map_err(receive_error)?
    }

    pub fn shutdown(&self) {
        let mut accepting = self.accepting.lock().unwrap();
        *accepting = false;
        let (tx, rx) = mpsc::channel();
        if self.tx.send(Command::Shutdown(tx)).is_ok() {
            let _ = rx.recv();
        }
    }
}

fn send_error<T>(_: mpsc::SendError<T>) -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "battery history worker stopped")
}

fn receive_error(_: mpsc::RecvError) -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "battery history worker stopped")
}

fn storage_loop(directory: PathBuf, rx: Receiver<Command>, buffered: Arc<AtomicUsize>) {
    let mut pending = VecDeque::<BatteryPoint>::new();
    let mut recent = VecDeque::<BatteryPoint>::with_capacity(RAM_HISTORY_CAPACITY);
    let mut retry_due = Instant::now() + FLUSH_INTERVAL;
    let mut prune_due = Instant::now() + RETENTION_CHECK_INTERVAL;
    let mut last_at: u64 = 0;
    if let Err(error) = fs::create_dir_all(&directory) {
        eprintln!("battery history directory: {error}");
    }
    if let Err(error) = prune(&directory, now_ms()) {
        eprintln!("battery history retention: {error}");
    }
    loop {
        let deadline = if pending.is_empty() {
            prune_due
        } else {
            retry_due.min(prune_due)
        };
        let timeout = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(timeout) {
            Ok(Command::Record { mut point, persist }) => {
                if persist && pending.is_empty() {
                    retry_due = Instant::now() + FLUSH_INTERVAL;
                }
                point.at = point.at.max(last_at.saturating_add(1));
                last_at = point.at;
                recent.push_back(point);
                while recent.len() > RAM_HISTORY_CAPACITY
                    || recent
                        .front()
                        .is_some_and(|old| point.at.saturating_sub(old.at) > RAM_HISTORY_MS)
                {
                    recent.pop_front();
                }
                if persist {
                    pending.push_back(point);
                }
            }
            Ok(Command::Load { from, to, reply }) => {
                let result = load_range(&directory, from, to, now_ms()).map(|mut points| {
                    points.extend(
                        recent
                            .iter()
                            .copied()
                            .filter(|point| (from..=to).contains(&point.at)),
                    );
                    points.extend(
                        pending
                            .iter()
                            .copied()
                            .filter(|point| (from..=to).contains(&point.at)),
                    );
                    points.sort_by_key(|point| point.at);
                    points
                });
                let _ = reply.send(result);
            }
            Ok(Command::Import(reply)) => {
                let _ = reply.send(merge_legacy(&directory));
            }
            Ok(Command::Clear(reply)) => {
                let result = clear_files(&directory);
                if result.is_ok() {
                    buffered.fetch_sub(pending.len(), Ordering::AcqRel);
                    pending.clear();
                    recent.clear();
                    last_at = 0;
                }
                let _ = reply.send(result);
            }
            Ok(Command::Shutdown(reply)) => {
                if let Err(error) = flush(&directory, &mut pending, &buffered) {
                    eprintln!("battery history shutdown flush: {error}");
                }
                let _ = reply.send(());
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !pending.is_empty() {
                    match flush(&directory, &mut pending, &buffered) {
                        Ok(()) => {
                            retry_due = Instant::now() + FLUSH_INTERVAL;
                        }
                        Err(error) => {
                            eprintln!("battery history flush: {error}");
                            retry_due = Instant::now() + RETRY_INTERVAL;
                        }
                    }
                }
                if Instant::now() >= prune_due {
                    if let Err(error) = prune(&directory, now_ms()) {
                        eprintln!("battery history retention: {error}");
                    }
                    prune_due = Instant::now() + RETENTION_CHECK_INTERVAL;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = flush(&directory, &mut pending, &buffered);
                break;
            }
        }
    }
}

fn flush(
    directory: &Path,
    pending: &mut VecDeque<BatteryPoint>,
    buffered: &AtomicUsize,
) -> io::Result<()> {
    while let Some(first) = pending.front().copied() {
        let path = month_path(directory, first.at);
        let mut batch = Vec::new();
        while let Some(point) = pending.front().copied() {
            if month_path(directory, point.at) != path {
                break;
            }
            batch.push(point);
            pending.pop_front();
        }
        if let Err(error) = append_batch(&path, &batch) {
            for point in batch.into_iter().rev() {
                pending.push_front(point);
            }
            return Err(error);
        }
        buffered.fetch_sub(batch.len(), Ordering::AcqRel);
    }
    Ok(())
}

fn append_batch(path: &Path, points: &[BatteryPoint]) -> io::Result<()> {
    if points.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(path.parent().unwrap())?;
    let last_complete = repair_tail(path)?;
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    for point in points
        .iter()
        .filter(|point| last_complete.is_none_or(|last| point.at > last))
    {
        serde_json::to_writer(&mut file, point).map_err(io::Error::other)?;
        file.write_all(b"\n")?;
    }
    file.flush()?;
    file.sync_all()
}

// Returns the timestamp of the last valid complete line and truncates any damaged tail.
fn repair_tail(path: &Path) -> io::Result<Option<u64>> {
    let mut file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let mut valid_end = 0;
    let mut last = None;
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        if !line.ends_with(b"\n") {
            break;
        }
        if let Ok(point) = serde_json::from_slice::<BatteryPoint>(&line[..line.len() - 1]) {
            last = Some(point.at);
            valid_end += line.len() as u64;
        } else {
            break;
        }
    }
    if valid_end < bytes.len() as u64 {
        file.set_len(valid_end)?;
        file.seek(SeekFrom::Start(valid_end))?;
        file.sync_all()?;
    }
    Ok(last)
}

fn load_range(directory: &Path, from: u64, to: u64, now: u64) -> io::Result<Vec<BatteryPoint>> {
    let cutoff = now.saturating_sub(YEAR_MS).max(from);
    let first_month = month_key(cutoff);
    let last_month = month_key(to);
    let mut points = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path
            .extension()
            .is_none_or(|extension| extension != "jsonl")
        {
            continue;
        }
        let Some(file_month) = path
            .file_stem()
            .and_then(|name| name.to_str())
            .and_then(parse_month_key)
        else {
            continue;
        };
        if file_month < first_month || file_month > last_month {
            continue;
        }
        let file = File::open(path)?;
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 {
                break;
            }
            if let Ok(point) =
                serde_json::from_slice::<BatteryPoint>(line.strip_suffix(b"\n").unwrap_or(&line))
            {
                if (cutoff..=to).contains(&point.at) {
                    points.push(point);
                }
            }
        }
    }
    points.sort_by_key(|point| point.at);
    Ok(points)
}

fn prune(directory: &Path, now: u64) -> io::Result<()> {
    let cutoff = now.saturating_sub(YEAR_MS);
    let cutoff_month = month_key(cutoff);
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            if let Some(key) = path
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(parse_month_key)
            {
                if key < cutoff_month {
                    fs::remove_file(path)?;
                }
            }
        }
    }
    Ok(())
}

fn clear_files(directory: &Path) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn month_path(directory: &Path, at: u64) -> PathBuf {
    let (year, month) = year_month(at);
    directory.join(format!("{year:04}-{month:02}.jsonl"))
}

fn month_key(at: u64) -> u32 {
    let (year, month) = year_month(at);
    year * 12 + month
}

fn year_month(at: u64) -> (u32, u32) {
    let days = (at / 86_400_000) as i64 + 719_468;
    let era = days / 146_097;
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    (year as u32, month as u32)
}

fn parse_month_key(value: &str) -> Option<u32> {
    let (year, month) = value.split_once('-')?;
    Some(year.parse::<u32>().ok()? * 12 + month.parse::<u32>().ok()?)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

// Stage only this device's files so a failed settings save can be rolled back.
pub fn remove_device(
    root: &Path,
    id: &str,
    first: bool,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let path = root.join(encode_id(id));
    let marker = root.join("first-dongle");
    let staging = root.join(format!(".removing-{}-{}", encode_id(id), now_ms()));
    let mut moved = Vec::new();
    let result = (|| {
        for source in [Some(path), first.then_some(marker)].into_iter().flatten() {
            if !source.try_exists().map_err(|e| e.to_string())? {
                continue;
            }
            fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
            let destination = staging.join(source.file_name().unwrap());
            fs::rename(&source, &destination).map_err(|e| e.to_string())?;
            moved.push((source, destination));
        }
        save()
    })();
    if let Err(error) = result {
        for (source, destination) in moved.into_iter().rev() {
            fs::rename(destination, source).map_err(|e| format!("{error}; rollback: {e}"))?;
        }
        let _ = fs::remove_dir(staging);
        return Err(error);
    }
    if !moved.is_empty() {
        if let Err(e) = fs::remove_dir_all(staging) {
            eprintln!("battery history cleanup: {e}");
        }
    }
    Ok(())
}

// Keep the first detected ID independent of the tray choice and of log deletion.
pub fn first_device(root: &Path, detected: Option<&str>) -> io::Result<Option<String>> {
    let marker = root.join("first-dongle");
    match fs::read_to_string(&marker) {
        Ok(name) => {
            return decode_id(&name)
                .map(Some)
                .ok_or_else(|| io::Error::other("invalid first dongle ID"))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let Some(id) = detected else { return Ok(None) };
    fs::create_dir_all(root)?;
    let tmp = root.join("first-dongle.tmp");
    fs::write(&tmp, encode_id(id))?;
    fs::rename(tmp, marker)?;
    Ok(Some(id.to_owned()))
}

// Serialized with reads, writes and clears by the destination's storage thread.
// Replaying after an interrupted migration is safe. Existing device samples win ties.
fn merge_legacy(directory: &Path) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    for entry in fs::read_dir(directory.parent().unwrap())? {
        let entry = entry?;
        let source = entry.path();
        if !entry.file_type()?.is_file()
            || source.extension().is_none_or(|s| s != "jsonl")
            || source
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(parse_month_key)
                .is_none()
        {
            continue;
        }
        let dest = directory.join(entry.file_name());
        if !dest.exists() {
            fs::rename(source, dest)?;
            continue;
        }
        let mut points = std::collections::BTreeMap::new();
        for path in [&source, &dest] {
            for line in BufReader::new(File::open(path)?).lines() {
                let point: BatteryPoint = serde_json::from_str(&line?).map_err(io::Error::other)?;
                points.insert(point.at, point);
            }
        }
        let tmp = dest.with_extension("tmp");
        {
            let mut out = std::io::BufWriter::new(File::create(&tmp)?);
            for point in points.values() {
                serde_json::to_writer(&mut out, point).map_err(io::Error::other)?;
                out.write_all(b"\n")?;
            }
            out.flush()?;
            out.get_ref().sync_all()?;
        }
        fs::rename(tmp, dest)?;
        fs::remove_file(source)?;
    }
    prune(directory, now_ms())
}

pub fn encode_id(id: &str) -> String {
    id.bytes().map(|b| format!("{b:02x}")).collect()
}

pub fn decode_id(name: &str) -> Option<String> {
    if !name.is_ascii() || !name.len().is_multiple_of(2) {
        return None;
    }
    let bytes = (0..name.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&name[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let id = String::from_utf8(bytes).ok()?;
    (id.starts_with("USB-") || id.starts_with("HID-")).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_removal_is_scoped_and_restores_logs_on_save_failure() {
        let root =
            std::env::temp_dir().join(format!("nemu-delete-{}-{}", std::process::id(), now_ms()));
        first_device(&root, Some("USB-B")).unwrap();
        let [a, b] = ["USB-A", "USB-B"].map(|id| root.join(encode_id(id)));
        for dir in [&a, &b] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("2026-12.jsonl"), "data").unwrap();
        }
        assert!(remove_device(&root, "USB-B", true, || Err("save failed".into())).is_err());
        assert_eq!(first_device(&root, None).unwrap().unwrap(), "USB-B");
        assert!(b.join("2026-12.jsonl").is_file());
        remove_device(&root, "USB-B", true, || Ok(())).unwrap();
        assert_eq!(first_device(&root, None).unwrap(), None);
        assert!(!b.exists());
        assert!(a.join("2026-12.jsonl").is_file());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migration_preserves_first_id_and_merges_overlapping_months_once() {
        let root = std::env::temp_dir().join(format!(
            "nemu-migration-{}-{}",
            std::process::id(),
            now_ms()
        ));
        assert_eq!(first_device(&root, None).unwrap(), None);
        let id = first_device(&root, Some("USB-Z")).unwrap().unwrap();
        assert_eq!(id, "USB-Z");
        assert_eq!(first_device(&root, Some("USB-A")).unwrap().unwrap(), id);
        let dir = root.join(encode_id(&id));
        let at = now_ms();
        let point = |delta, left| BatteryPoint {
            at: at - delta,
            left: Some(left),
            right: None,
        };
        let legacy = [point(3, 80.), point(2, 70.)];
        let current = [point(2, 60.), point(1, 50.)];
        let source = month_path(&root, at);
        append_batch(&source, &legacy).unwrap();
        append_batch(&month_path(&dir, at), &current).unwrap();
        let history = BatteryHistory::start(dir).unwrap();
        for _ in 0..2 {
            history.import_legacy().unwrap();
            assert!(!source.exists());
            assert_eq!(
                history.load(at - 3, at).unwrap(),
                vec![legacy[0], current[0], current[1]]
            );
            // Simulate a stop between replacing the destination and removing the source.
            append_batch(&source, &legacy).unwrap();
        }
        history.import_legacy().unwrap();
        history.clear().unwrap();
        assert_eq!(first_device(&root, None).unwrap().unwrap(), id);
        history.import_legacy().unwrap();
        assert!(history.load(at - 3, at).unwrap().is_empty());
        history.shutdown();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_month_moves_to_first_device_only() {
        let root =
            std::env::temp_dir().join(format!("nemu-move-{}-{}", std::process::id(), now_ms()));
        fs::create_dir(&root).unwrap();
        let at = now_ms();
        let sample = BatteryPoint {
            at,
            left: Some(52.),
            right: None,
        };
        append_batch(&month_path(&root, at), &[sample]).unwrap();
        let first = BatteryHistory::start(root.join(encode_id("USB-Z"))).unwrap();
        let other = BatteryHistory::start(root.join(encode_id("USB-A"))).unwrap();
        first.import_legacy().unwrap();
        assert_eq!(first.load(at, at).unwrap(), vec![sample]);
        assert!(other.load(at, at).unwrap().is_empty());
        assert!(!month_path(&root, at).exists());
        first.shutdown();
        other.shutdown();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn per_dongle_files_survive_restart_and_clear_independently() {
        let root =
            std::env::temp_dir().join(format!("nemu-history-{}-{}", std::process::id(), now_ms()));
        fs::create_dir(&root).unwrap();
        let ids = ["USB-A/../B", "USB-A:B"];
        let paths = ids.map(|id| {
            let name = encode_id(id);
            assert_eq!(decode_id(&name).as_deref(), Some(id));
            assert!(!name.contains('/'));
            root.join(name)
        });
        let at = now_ms();
        let points = [21., 89.].map(|left| BatteryPoint {
            at,
            left: Some(left),
            right: None,
        });
        for (path, point) in paths.iter().zip(points) {
            let history = BatteryHistory::start(path.clone()).unwrap();
            assert!(history.record(point, true));
            history.shutdown();
        }
        let [a, b] = paths.map(|path| BatteryHistory::start(path).unwrap());
        let legacy = BatteryHistory::start(root.clone()).unwrap();
        legacy.clear().unwrap();
        assert_eq!(a.load(at, at).unwrap(), vec![points[0]]);
        a.clear().unwrap();
        assert!(a.load(at, at).unwrap().is_empty());
        assert_eq!(b.load(at, at).unwrap(), vec![points[1]]);
        for history in [a, b, legacy] {
            history.shutdown()
        }
        fs::remove_dir_all(root).unwrap();
    }
}
