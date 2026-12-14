//! Device check-ins: every manifest request counts as one. The newest few
//! stay in memory for the status page; all of them are appended to
//! `checkins.jsonl`, which is trimmed now and then so it stays small.
//! [`JsonLog`] is the store; the web installer's reports use it too.

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::storage::write_atomic;

/// Check-ins kept in memory.
const RECENT: usize = 200;
/// Once the log passes `TRIM_AT` lines it is rewritten with the newest `KEEP`.
const TRIM_AT: usize = 2000;
const KEEP: usize = 1000;

/// One manifest request, as logged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkin {
    /// When, as RFC 3339 UTC.
    pub t: String,
    pub device: String,
    pub channel: String,
    /// The build the device says it runs (`?build=`), if it said.
    pub build: Option<u32>,
    pub ip: Option<String>,
    pub ua: Option<String>,
}

pub type Checkins = JsonLog<Checkin>;

/// A JSON-lines log: the newest entries in memory, all of them on disk
/// until the file is trimmed.
pub struct JsonLog<T> {
    recent: Mutex<VecDeque<T>>,
    log: Mutex<Log>,
}

struct Log {
    path: PathBuf,
    lines: usize,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<T: Clone + Serialize + DeserializeOwned> JsonLog<T> {
    /// Opens the log at `path`, reloading its newest entries so the status
    /// page survives a restart.
    pub fn open(path: PathBuf) -> io::Result<JsonLog<T>> {
        let text = match fs::read(&path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        let lines: Vec<&str> = text.lines().collect();
        // Lines that no longer parse (say, cut short by a crash) are skipped.
        let mut recent: VecDeque<T> = lines
            .iter()
            .rev()
            .take(RECENT)
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        recent.make_contiguous().reverse();

        let mut log = Log {
            path,
            lines: lines.len(),
        };
        if log.lines > TRIM_AT {
            log.trim()?;
        }
        Ok(JsonLog {
            recent: Mutex::new(recent),
            log: Mutex::new(log),
        })
    }

    /// Records an entry. The in-memory list is always updated; an error
    /// means only that the log file could not be written.
    pub fn record(&self, entry: T) -> io::Result<()> {
        let mut line = serde_json::to_string(&entry).map_err(io::Error::other)?;
        line.push('\n');
        {
            let mut recent = lock(&self.recent);
            if recent.len() == RECENT {
                recent.pop_front();
            }
            recent.push_back(entry);
        }
        lock(&self.log).append(&line)
    }

    /// Up to `n` of the newest entries, newest first.
    pub fn recent(&self, n: usize) -> Vec<T> {
        lock(&self.recent).iter().rev().take(n).cloned().collect()
    }

    /// Every entry still in the file, oldest first. Lines that do not
    /// parse are skipped.
    pub fn all(&self) -> io::Result<Vec<T>> {
        // Hold the lock only for the read, so writers wait as little as
        // possible; the parsing happens after.
        let read = fs::read(&lock(&self.log).path);
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(String::from_utf8_lossy(&bytes)
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect())
    }
}

impl Log {
    fn append(&mut self, line: &str) -> io::Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())?;
        self.lines += 1;
        if self.lines > TRIM_AT {
            self.trim()?;
        }
        Ok(())
    }

    /// Rewrites the log (atomically) with only its newest `KEEP` lines.
    fn trim(&mut self) -> io::Result<()> {
        let bytes = fs::read(&self.path)?;
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.lines().collect();
        let keep = &lines[lines.len().saturating_sub(KEEP)..];
        let mut out = keep.join("\n");
        out.push('\n');
        write_atomic(&self.path, out.as_bytes())?;
        self.lines = keep.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkin(n: u32) -> Checkin {
        Checkin {
            t: "2026-10-31T12:00:00Z".to_owned(),
            device: "x4pro".to_owned(),
            channel: "stable".to_owned(),
            build: Some(n),
            ip: Some("203.0.113.7".to_owned()),
            ua: None,
        }
    }

    #[test]
    fn keeps_the_newest_in_memory_and_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checkins.jsonl");
        let checkins = Checkins::open(path.clone()).unwrap();
        for n in 1..=(TRIM_AT as u32 + 1) {
            checkins.record(checkin(n)).unwrap();
        }
        // Passing TRIM_AT lines cut the file down to the newest KEEP.
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), KEEP);
        let last: Checkin = serde_json::from_str(lines[KEEP - 1]).unwrap();
        assert_eq!(last.build, Some(TRIM_AT as u32 + 1));

        let recent = checkins.recent(3);
        let builds: Vec<_> = recent.iter().map(|c| c.build.unwrap()).collect();
        assert_eq!(builds, [2001, 2000, 1999]);
        assert_eq!(checkins.recent(usize::MAX).len(), RECENT);

        // A restart reloads the newest entries from the file.
        let reopened = Checkins::open(path).unwrap();
        assert_eq!(reopened.recent(3), recent);
        let all = reopened.all().unwrap();
        assert_eq!(all.len(), KEEP);
        assert_eq!(all[KEEP - 1].build, Some(TRIM_AT as u32 + 1));
    }

    #[test]
    fn the_log_format_is_one_json_object_per_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checkins.jsonl");
        let checkins = Checkins::open(path.clone()).unwrap();
        checkins.record(checkin(41)).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{\"t\":\"2026-10-31T12:00:00Z\",\"device\":\"x4pro\",\"channel\":\"stable\",\
             \"build\":41,\"ip\":\"203.0.113.7\",\"ua\":null}\n"
        );
    }
}
