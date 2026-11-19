//! The release store: plain files under `DATA_DIR`.
//!
//! ```text
//! files/{device}/{build}/{name}             release files, immutable once stored
//! files/{device}/{build}/.{name}.sha256     each file's SHA-256, recorded at upload
//! manifests/{device}/{channel}.txt          the current manifest of a channel
//! manifests/{device}/{channel}/{build}.txt  every manifest published on it
//! checkins.jsonl                            device check-ins (see `checkins`)
//! ```
//!
//! Every write goes to a temporary file in the destination's directory, is
//! fsynced and then renamed over the destination: readers see the old or the
//! new content, never a mix, and a crash leaves no half-written file behind.
//! Temporary files are named `.{name}.{unique}.tmp`; release file names
//! cannot start with a dot, so the two never collide.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use sha2::{Digest, Sha256};
use tracing::{info, warn};

use crate::clock;
use crate::manifest::{is_lower_hex, Manifest};

/// Device and channel names: `[a-z0-9-]{1,32}`.
pub fn is_valid_name(s: &str) -> bool {
    (1..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Release file names: `[A-Za-z0-9._-]{1,64}`, not starting with `.` (which
/// also rules out `.` and `..`).
pub fn is_valid_file_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A `u32` in plain decimal, as build numbers are written. Signs and leading
/// zeros are refused so that one build cannot be spelled two ways (`7` and
/// `007` would otherwise be two directories).
pub fn parse_u32(s: &str) -> Option<u32> {
    parse_u64(s)?.try_into().ok()
}

/// A `u64` in plain decimal: digits only, no leading zeros.
pub fn parse_u64(s: &str) -> Option<u64> {
    let plain =
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
    if plain {
        s.parse().ok()
    } else {
        None
    }
}

/// The outcome of storing an upload.
#[derive(Debug, PartialEq, Eq)]
pub enum Stored {
    Created,
    /// The file was already there with the same content (a re-run of CI).
    Identical,
    /// The file is already there with other content; it is never replaced.
    Conflict {
        existing_sha256: String,
    },
}

/// The outcome of a successful publish.
#[derive(Debug, PartialEq, Eq)]
pub enum Published {
    /// The manifest is now current; `pruned` lists build directories removed.
    Created { pruned: Vec<u32> },
    /// The exact same manifest was already current.
    Unchanged,
}

#[derive(Debug)]
pub enum PublishError {
    /// The manifest does not describe the uploaded file (422).
    Invalid(String),
    /// Publishing would move the channel backwards or rewrite a build (409).
    Conflict(String),
    Io(io::Error),
}

impl From<io::Error> for PublishError {
    fn from(e: io::Error) -> Self {
        PublishError::Io(e)
    }
}

/// A release file being received. Dropping it discards the partial data.
pub struct Upload {
    temp: TempFile,
    dest: PathBuf,
}

pub struct Storage {
    root: PathBuf,
    keep_builds: usize,
    /// Serialises the steps that must not interleave: starting an upload,
    /// moving it into place, publishing and pruning. One process owns the
    /// data directory, so an in-process lock is enough.
    lock: Mutex<()>,
}

impl Storage {
    /// Opens (creating if needed) the store rooted at `root`.
    pub fn open(root: &Path, keep_builds: usize) -> io::Result<Storage> {
        fs::create_dir_all(root.join("files"))?;
        fs::create_dir_all(root.join("manifests"))?;
        // Nothing is writing yet, so any temp file is left over from a crash.
        sweep_temp_files(root, 3);
        Ok(Storage {
            root: root.to_owned(),
            keep_builds,
            lock: Mutex::new(()),
        })
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        // Every write is atomic, so a panic while holding the lock cannot
        // leave the disk inconsistent: a poisoned lock is still fine to use.
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn file_path(&self, device: &str, build: u32, name: &str) -> PathBuf {
        self.root
            .join("files")
            .join(device)
            .join(build.to_string())
            .join(name)
    }

    fn manifest_path(&self, device: &str, channel: &str) -> PathBuf {
        self.root
            .join("manifests")
            .join(device)
            .join(format!("{channel}.txt"))
    }

    fn history_path(&self, device: &str, channel: &str, build: u32) -> PathBuf {
        self.root
            .join("manifests")
            .join(device)
            .join(channel)
            .join(format!("{build}.txt"))
    }

    /// The SHA-256 (lowercase hex) of a stored release file: the digest
    /// recorded at upload, or computed now (and recorded) for a file without
    /// one, such as a file copied in by hand.
    pub fn file_sha256(&self, path: &Path) -> io::Result<String> {
        let sidecar = sidecar_path(path);
        if let Ok(text) = fs::read_to_string(&sidecar) {
            let digest = text.trim_end();
            if is_lower_hex(digest, 64) {
                return Ok(digest.to_owned());
            }
        }
        let mut hasher = Sha256::new();
        io::copy(&mut File::open(path)?, &mut hasher)?;
        let digest = hex::encode(hasher.finalize());
        write_atomic(&sidecar, format!("{digest}\n").as_bytes())?;
        Ok(digest)
    }

    /// Starts receiving `files/{device}/{build}/{name}` into a temp file in
    /// that directory. Write the data to the returned file, fsync it, then
    /// call [`Storage::finish_upload`].
    pub fn begin_upload(&self, device: &str, build: u32, name: &str) -> io::Result<(Upload, File)> {
        let dest = self.file_path(device, build, name);
        let dir = dest.parent().expect("a file path has a parent");
        // Under the lock, so pruning never removes the directory between its
        // creation and the temp file's.
        let _guard = self.lock();
        fs::create_dir_all(dir)?;
        let (temp, file) = TempFile::create_in(dir, name)?;
        Ok((Upload { temp, dest }, file))
    }

    /// Moves a received upload into place, unless the file already exists:
    /// release files are immutable.
    pub fn finish_upload(&self, upload: Upload, sha256: &str) -> io::Result<Stored> {
        let _guard = self.lock();
        if upload.dest.try_exists()? {
            let existing = self.file_sha256(&upload.dest)?;
            return Ok(if existing == sha256 {
                Stored::Identical
            } else {
                Stored::Conflict {
                    existing_sha256: existing,
                }
            });
        }
        // Digest first, so that whenever the file exists its digest does too.
        write_atomic(
            &sidecar_path(&upload.dest),
            format!("{sha256}\n").as_bytes(),
        )?;
        upload.temp.persist(&upload.dest)?;
        Ok(Stored::Created)
    }

    /// The current manifest of `device`/`channel`, byte for byte.
    pub fn read_manifest(&self, device: &str, channel: &str) -> io::Result<Option<Vec<u8>>> {
        read_if_exists(&self.manifest_path(device, channel))
    }

    /// Makes `manifest`, parsed from `bytes` (signature already checked), the
    /// current manifest of its device and channel, then prunes old builds.
    pub fn publish(
        &self,
        manifest: &Manifest,
        bytes: &[u8],
        force: bool,
    ) -> Result<Published, PublishError> {
        let _guard = self.lock();
        let (device, channel, build) = (
            manifest.device.as_str(),
            manifest.channel.as_str(),
            manifest.build,
        );

        // Builds only move forward, unless a rollback is forced.
        let current_path = self.manifest_path(device, channel);
        if let Some(current) = read_if_exists(&current_path)? {
            if current == bytes {
                return Ok(Published::Unchanged);
            }
            match Manifest::parse(&current) {
                Ok(current) if current.build == build => {
                    return Err(PublishError::Conflict(format!(
                        "build {build} is already published on {device}/{channel} with different \
                         content; publish the change as a new build"
                    )));
                }
                Ok(current) if current.build > build && !force => {
                    return Err(PublishError::Conflict(format!(
                        "{device}/{channel} is at build {}; refusing older build {build} \
                         (add ?force=1 to roll back)",
                        current.build
                    )));
                }
                Ok(_) => {}
                // A damaged file must not block the channel forever.
                // A manifest from before the rename to Rahl: its build still counts.
                Err(_) if legacy_build(&current).is_some_and(|b| b > build) && !force => {
                    return Err(PublishError::Conflict(format!(
                        "{device}/{channel} is at build {}; refusing older build {build} \
                         (add ?force=1 to roll back)",
                        legacy_build(&current).unwrap_or_default()
                    )));
                }
                Err(e) => {
                    warn!(device, channel, error = %e, "current manifest is unreadable; replacing it")
                }
            }
        }

        // The manifest must describe the file exactly as it was uploaded.
        let shown = format!("files/{device}/{build}/{}", manifest.file);
        let path = self.file_path(device, build, &manifest.file);
        let size = match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => meta.len(),
            Ok(_) => return Err(PublishError::Invalid(format!("{shown} is not a file"))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(PublishError::Invalid(format!(
                    "{shown} has not been uploaded"
                )));
            }
            Err(e) => return Err(e.into()),
        };
        if size != manifest.size {
            return Err(PublishError::Invalid(format!(
                "manifest says size={} but {shown} is {size} bytes",
                manifest.size
            )));
        }
        let sha256 = self.file_sha256(&path)?;
        if sha256 != manifest.sha256 {
            return Err(PublishError::Invalid(format!(
                "manifest sha256 does not match {shown}, whose sha256 is {sha256}"
            )));
        }

        // History first, so the current manifest always has a history entry.
        let history = self.history_path(device, channel, build);
        fs::create_dir_all(history.parent().expect("a history path has a parent"))?;
        write_atomic(&history, bytes)?;
        write_atomic(&current_path, bytes)?;

        // The release is live now; failing to tidy up must not undo that.
        let pruned = self.prune(device).unwrap_or_else(|e| {
            warn!(device, error = %e, "pruning skipped");
            Vec::new()
        });
        Ok(Published::Created { pruned })
    }

    /// Every current manifest, sorted by device and channel. Unreadable ones
    /// are logged and skipped.
    pub fn current_manifests(&self) -> io::Result<Vec<Manifest>> {
        let mut manifests = Vec::new();
        for entry in fs::read_dir(self.root.join("manifests"))? {
            let entry = entry?;
            let Some(device) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !is_valid_name(&device) || !entry.file_type()?.is_dir() {
                continue;
            }
            for path in self.current_manifest_paths(&device)? {
                let parsed = fs::read(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| Manifest::parse(&bytes).map_err(|e| e.to_string()));
                match parsed {
                    Ok(manifest) => manifests.push(manifest),
                    Err(e) => {
                        warn!(path = %path.display(), error = %e, "skipping unreadable manifest")
                    }
                }
            }
        }
        manifests.sort_by(|a, b| (&a.device, &a.channel).cmp(&(&b.device, &b.channel)));
        Ok(manifests)
    }

    /// Paths of the current manifests of `device` (`manifests/{device}/*.txt`).
    fn current_manifest_paths(&self, device: &str) -> io::Result<Vec<PathBuf>> {
        let entries = match fs::read_dir(self.root.join("manifests").join(device)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut paths = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let channel = name.to_str().and_then(|name| name.strip_suffix(".txt"));
            if channel.is_some_and(is_valid_name) && entry.file_type()?.is_file() {
                paths.push(entry.path());
            }
        }
        Ok(paths)
    }

    /// Removes old build directories of `device`, keeping the newest
    /// `keep_builds` and every build a current manifest of the device names.
    /// The caller holds the lock.
    fn prune(&self, device: &str) -> io::Result<Vec<u32>> {
        let referenced = self.referenced_builds(device)?;
        let dir = self.root.join("files").join(device);
        let mut builds = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let Some(build) = entry.file_name().to_str().and_then(parse_u32) else {
                continue;
            };
            if !entry.file_type()?.is_dir() {
                continue;
            }
            match contents(&entry.path())? {
                // An upload is still writing here: leave it alone.
                Contents::Uploading => {}
                // Left behind by a failed upload.
                Contents::Empty => fs::remove_dir_all(entry.path())?,
                Contents::Files => builds.push(build),
            }
        }
        builds.sort_unstable_by(|a, b| b.cmp(a));
        let mut removed = Vec::new();
        for build in builds.into_iter().skip(self.keep_builds) {
            if !referenced.contains(&build) {
                fs::remove_dir_all(dir.join(build.to_string()))?;
                info!(device, build, "pruned build");
                removed.push(build);
            }
        }
        removed.sort_unstable();
        Ok(removed)
    }

    /// Builds named by the current manifests of `device`. Fails if one of
    /// them cannot be read, so that pruning errs on the side of keeping files.
    fn referenced_builds(&self, device: &str) -> io::Result<BTreeSet<u32>> {
        let mut builds = BTreeSet::new();
        for path in self.current_manifest_paths(device)? {
            let manifest = Manifest::parse(&fs::read(&path)?).map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {e}", path.display()),
                )
            })?;
            builds.insert(manifest.build);
        }
        Ok(builds)
    }
}

enum Contents {
    Empty,
    Uploading,
    Files,
}

/// What a build directory holds: release files, an upload in progress, or
/// nothing that matters (no files, or only a stray digest).
fn contents(dir: &Path) -> io::Result<Contents> {
    let mut found = Contents::Empty;
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        if is_temp_name(&name) {
            return Ok(Contents::Uploading);
        }
        if !name.starts_with('.') {
            found = Contents::Files;
        }
    }
    Ok(found)
}

fn read_if_exists(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Where the digest of a release file is kept: `.{name}.sha256` next to it.
/// The leading dot means no uploaded file can ever have that name.
fn sidecar_path(file: &Path) -> PathBuf {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    file.with_file_name(format!(".{name}.sha256"))
}

fn is_temp_name(name: &str) -> bool {
    name.starts_with('.') && name.ends_with(".tmp")
}

/// Writes `data` to `path` atomically: a temp file in the same directory,
/// fsync, rename. The directory must exist.
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("cannot write to a path without a parent directory"))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let (temp, mut file) = TempFile::create_in(dir, &name)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    temp.persist(path)
}

/// A temporary file, deleted when dropped unless it was persisted.
pub(crate) struct TempFile {
    path: PathBuf,
    persisted: bool,
}

impl TempFile {
    /// Creates `.{name}.{unique}.tmp` in `dir`.
    pub(crate) fn create_in(dir: &Path, name: &str) -> io::Result<(TempFile, File)> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let stamp = clock::since_epoch().as_nanos();
        loop {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".{name}.{stamp:x}-{n}.tmp"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    return Ok((
                        TempFile {
                            path,
                            persisted: false,
                        },
                        file,
                    ))
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {} // taken: try the next number
                Err(e) => return Err(e),
            }
        }
    }

    /// Renames the (already fsynced) file to `dest`, replacing what is there.
    pub(crate) fn persist(mut self, dest: &Path) -> io::Result<()> {
        fs::rename(&self.path, dest)?;
        self.persisted = true;
        if let Some(dir) = dest.parent() {
            sync_dir(dir);
        }
        Ok(())
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.persisted {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Makes a rename in `dir` durable. Best effort: not every filesystem
/// supports fsync on a directory.
fn sync_dir(dir: &Path) {
    if let Ok(dir) = File::open(dir) {
        let _ = dir.sync_all();
    }
}

/// Deletes temp files up to `depth` directory levels below `dir`.
fn sweep_temp_files(dir: &Path, depth: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() && depth > 0 {
            sweep_temp_files(&path, depth - 1);
        } else if kind.is_file() && is_temp_name(&entry.file_name().to_string_lossy()) {
            match fs::remove_file(&path) {
                Ok(()) => info!(path = %path.display(), "removed leftover temp file"),
                Err(e) => {
                    warn!(path = %path.display(), error = %e, "cannot remove leftover temp file")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_build_of_a_midad_manifest() {
        use super::legacy_build;
        assert_eq!(legacy_build(b"midad-ota 1\ndevice=x4pro\nbuild=117\nsig=00\n"), Some(117));
        assert_eq!(legacy_build(b"rahl-ota 1\nbuild=117\n"), None);
        assert_eq!(legacy_build(b"midad-ota 1\ndevice=x4pro\n"), None);
    }

    use super::*;

    #[test]
    fn names() {
        for good in ["x4pro", "kobo-mini", "0", "a".repeat(32).as_str()] {
            assert!(is_valid_name(good), "{good}");
        }
        for bad in [
            "",
            "X4PRO",
            "x4_pro",
            "x4.pro",
            "a/b",
            "..",
            "ü",
            "a".repeat(33).as_str(),
        ] {
            assert!(!is_valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn file_names() {
        for good in [
            "firmware.bin",
            "KoboRoot.tgz",
            "a-b_c.d",
            "x",
            "a".repeat(64).as_str(),
        ] {
            assert!(is_valid_file_name(good), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            ".hidden",
            "a/b",
            "a\\b",
            "a b",
            "a%2Fb",
            "a".repeat(65).as_str(),
        ] {
            assert!(!is_valid_file_name(bad), "{bad}");
        }
    }

    #[test]
    fn numbers() {
        assert_eq!(parse_u32("0"), Some(0));
        assert_eq!(parse_u32("123"), Some(123));
        assert_eq!(parse_u32("4294967295"), Some(u32::MAX));
        for bad in [
            "",
            "01",
            "+1",
            "-1",
            " 1",
            "1 ",
            "1e3",
            "0x10",
            "4294967296",
        ] {
            assert_eq!(parse_u32(bad), None, "{bad:?}");
        }
        assert_eq!(parse_u64("18446744073709551615"), Some(u64::MAX));
        assert_eq!(parse_u64("18446744073709551616"), None);
    }

    #[test]
    fn atomic_write_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["a.txt"]);
    }

    #[test]
    fn dropped_temp_files_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let (temp, _file) = TempFile::create_in(dir.path(), "x.bin").unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        drop(temp);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn open_sweeps_leftover_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let build = dir.path().join("files/x4pro/7");
        fs::create_dir_all(&build).unwrap();
        fs::write(build.join(".firmware.bin.1-0.tmp"), b"partial").unwrap();
        fs::write(build.join("firmware.bin"), b"kept").unwrap();
        Storage::open(dir.path(), 10).unwrap();
        let names: Vec<_> = fs::read_dir(&build)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["firmware.bin"]);
    }

    #[test]
    fn digest_is_computed_for_files_without_one() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::open(dir.path(), 10).unwrap();
        let path = storage.file_path("x4pro", 1, "fw.bin");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"abc").unwrap();
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(storage.file_sha256(&path).unwrap(), expected);
        assert_eq!(
            fs::read_to_string(sidecar_path(&path)).unwrap(),
            format!("{expected}\n")
        );
    }
}

/// The build of a manifest written before the project was renamed (header
/// `midad-ota 1`), which `Manifest::parse` no longer reads.
fn legacy_build(bytes: &[u8]) -> Option<u32> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.lines();
    if lines.next()? != "midad-ota 1" {
        return None;
    }
    lines.find_map(|l| l.strip_prefix("build="))?.parse().ok()
}
