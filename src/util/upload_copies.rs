//! Private copies of the files a person sends on macOS, made so the Keybase service can read
//! them.
//!
//! The Keybase service opens an attachment by path from its own process. macOS protects some
//! folders per app (Downloads, Desktop, Documents, iCloud Drive), so a file zbase may read can
//! still be refused to the service ("operation not permitted"). On macOS every file is therefore
//! sent from a copy in a `send-*` folder only this person can read, and the copy is removed once
//! its send settles. Anything older than [`STALE_AFTER`] is swept at start-up; that covers sends
//! cut short by quitting or given up on, which the Keybase service may still finish later.
//!
//! Nothing here logs a path or a file name.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// How long a copy may stay before start-up sweeps it.
pub const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

const ROOT_NAME: &str = "zbase-uploads";
const SEND_PREFIX: &str = "send-";
const COPY_BUFFER_BYTES: usize = 256 * 1024;

static NEXT_FOLDER: AtomicU64 = AtomicU64::new(0);

/// The folder all copies live in, inside the person's own temporary folder (macOS gives each
/// person their own).
pub fn staging_root() -> PathBuf {
    std::env::temp_dir().join(ROOT_NAME)
}

/// Copies `source` into a private folder for Keybase to read while it sends. `copied` grows as
/// bytes are written, so a caller can tell a slow copy from a stalled one.
/// Reads the whole file: call it off the main thread.
pub fn copy_for_sending(source: &Path, copied: &AtomicU64) -> io::Result<PathBuf> {
    copy_for_sending_in(source, &staging_root(), copied)
}

/// Removes a copy made by [`copy_for_sending`] and its folder. Anything that is not such a
/// copy (the person's own file, anything outside the copies folder) is left alone and `false`
/// is returned.
pub fn remove_sending_copy(copy: &Path) -> bool {
    remove_sending_copy_in(copy, &staging_root())
}

/// Removes copies older than [`STALE_AFTER`]. Reads the disk: call it off the main thread.
pub fn sweep_stale_copies() {
    let removed = sweep_in(&staging_root(), SystemTime::now(), STALE_AFTER);
    if removed > 0 {
        tracing::info!(removed, "removed old upload copies");
    }
}

pub(crate) fn copy_for_sending_in(
    source: &Path,
    root: &Path,
    copied: &AtomicU64,
) -> io::Result<PathBuf> {
    let name = source
        .file_name()
        .map(PathBuf::from)
        .ok_or_else(not_a_file)?;
    // Checked before opening: opening a pipe would wait forever for a writer.
    if !fs::metadata(source)?.is_file() {
        return Err(not_a_file());
    }
    let mut input = File::open(source)?;
    // Checked again on what was opened, in case the path changed in between.
    if !input.metadata()?.is_file() {
        return Err(not_a_file());
    }
    write_private_file(root, &name, |output| {
        copy_counting(&mut input, output, copied)
    })
}

fn copy_counting(input: &mut File, output: &mut File, copied: &AtomicU64) -> io::Result<()> {
    let mut buffer = vec![0; COPY_BUFFER_BYTES];
    loop {
        let read = match input.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        output.write_all(&buffer[..read])?;
        copied.fetch_add(read as u64, Ordering::Relaxed);
    }
}

fn not_a_file() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "only a file can be sent")
}

/// A problem with the app's own folder, never blamed on the person's file. Its cause is logged
/// by kind before it is replaced.
fn copies_folder_unusable(error: io::Error) -> io::Error {
    tracing::warn!(kind = ?error.kind(), "the upload copies folder is not usable");
    io::Error::other("the upload copies folder is not usable")
}

/// Creates `<root>/send-<unique>/<name>` readable only by this person and fills it.
/// On any failure nothing is left behind.
fn write_private_file(
    root: &Path,
    name: &Path,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<PathBuf> {
    ensure_private_root(root).map_err(copies_folder_unusable)?;
    let folder = root.join(format!(
        "{SEND_PREFIX}{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0),
        NEXT_FOLDER.fetch_add(1, Ordering::Relaxed)
    ));
    create_private_dir(&folder).map_err(copies_folder_unusable)?;
    let destination = folder.join(name);
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&destination)
        .map_err(copies_folder_unusable)
        // A temporary copy needs no flush to disk; closing the file is enough for Keybase.
        .and_then(|mut file| fill(&mut file));
    match written {
        Ok(()) => Ok(destination),
        Err(error) => {
            let _ = fs::remove_dir_all(&folder);
            Err(error)
        }
    }
}

/// The root must be a real folder (never a link) that only this person can enter.
fn ensure_private_root(root: &Path) -> io::Result<()> {
    match create_private_dir(root) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(root)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(io::Error::other("not a private folder"));
    }
    // Fails for a folder this person does not own, which is refused like a link.
    restrict_to_owner(root)
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    // The process umask can only narrow the mode; set it exactly.
    restrict_to_owner(path)
}

fn restrict_to_owner(folder: &Path) -> io::Result<()> {
    fs::set_permissions(folder, fs::Permissions::from_mode(0o700))
}

fn is_send_folder(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|name| name.starts_with(SEND_PREFIX))
}

pub(crate) fn remove_sending_copy_in(copy: &Path, root: &Path) -> bool {
    let Some(folder) = copy.parent() else {
        return false;
    };
    if folder.parent() != Some(root) || !folder.file_name().is_some_and(is_send_folder) {
        return false;
    }
    match fs::symlink_metadata(folder) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            match fs::remove_dir_all(folder) {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(kind = ?error.kind(), "could not remove an upload copy");
                    false
                }
            }
        }
        _ => false,
    }
}

fn sweep_in(root: &Path, now: SystemTime, max_age: Duration) -> usize {
    let Ok(metadata) = fs::symlink_metadata(root) else {
        return 0;
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !is_send_folder(&entry.file_name())
            || metadata.file_type().is_symlink()
            || !metadata.is_dir()
        {
            continue;
        }
        let old = metadata
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > max_age);
        if old && fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
#[path = "upload_copies_tests.rs"]
mod tests;
