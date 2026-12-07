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
    year * 12 + month as u32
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
