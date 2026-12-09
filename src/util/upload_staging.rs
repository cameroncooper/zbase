//! Private copies of the files a person sends, made so the Keybase service can read them.
//!
//! The Keybase service opens an attachment by path from its own process. macOS protects some
//! folders per app (Downloads, Desktop, Documents, iCloud Drive) and some drops carry an ACL
//! that admits only the app that received them, so a file zbase may read can still be refused
//! to the service ("operation not permitted"). Every file is therefore sent from a copy in a
//! folder only this person can read, and the copy is removed once its send settles.
//!
//! Two kinds of folder live under the staging root, one file in each:
//! - `send-*`: the copy Keybase reads while it uploads. Removed when the send is confirmed or
//!   fails for good.
//! - `keep-*`: what the app itself had to write to show the file (a pasted image, a drop
//!   macOS hands over in a temporary folder). It stays while the message may need it.
//!
//! Anything older than [`STALE_AFTER`] is swept at start-up; that covers sends cut short by
//! quitting, which the Keybase service may still finish after a restart.
//!
//! Nothing here logs a path or a file name.

use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// How long a copy may stay before start-up sweeps it.
pub const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

const ROOT_NAME: &str = "zbase-uploads";
const SEND_PREFIX: &str = "send-";
const KEEP_PREFIX: &str = "keep-";

static NEXT_FOLDER: AtomicU64 = AtomicU64::new(0);

/// The folder all copies live in, inside a folder only this person owns: the temporary folder
/// on macOS and Windows (per person there), and the runtime or cache folder elsewhere, where
/// the temporary folder is shared and another person could claim the name first.
pub fn staging_root() -> PathBuf {
    per_person_folder().join(ROOT_NAME)
}

#[cfg(any(target_os = "macos", windows))]
fn per_person_folder() -> PathBuf {
    std::env::temp_dir()
}

#[cfg(not(any(target_os = "macos", windows)))]
fn per_person_folder() -> PathBuf {
    directories::BaseDirs::new()
        .map(|dirs| {
            dirs.runtime_dir()
                .unwrap_or_else(|| dirs.cache_dir())
                .to_path_buf()
        })
        .unwrap_or_else(std::env::temp_dir)
}

/// Prepares picked, dropped or pasted paths for the send preview.
///
/// Drops that macOS hands over in a `TemporaryItems/NSIRD_*` folder disappear and admit only
/// this app, so they are kept as a private copy; every other path is shown from where it is.
/// Reads and copies files: call it off the main thread.
pub fn stage_for_upload(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    stage_for_upload_in(paths, &staging_root())
}

/// Writes a pasted image to a private file the preview and the message can show.
pub fn write_pasted_image(bytes: &[u8]) -> io::Result<PathBuf> {
    write_private_file(
        &staging_root(),
        KEEP_PREFIX,
        Path::new("pasted-image.png"),
        |file| io::Write::write_all(file, bytes),
    )
}

/// Copies `source` into a private folder for Keybase to read while it sends.
/// Reads the whole file: call it off the main thread.
pub fn copy_for_sending(source: &Path) -> io::Result<PathBuf> {
    copy_for_sending_in(source, &staging_root())
}

/// [`copy_for_sending`] into another folder, for tests elsewhere in the app.
#[cfg(test)]
pub(crate) fn copy_for_sending_into(source: &Path, root: &Path) -> io::Result<PathBuf> {
    copy_for_sending_in(source, root)
}

/// Removes a copy made by [`copy_for_sending`] and its folder. Anything that is not such a
/// copy (the person's own file, a kept preview) is left alone and `false` is returned.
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

fn stage_for_upload_in(paths: Vec<PathBuf>, root: &Path) -> Vec<PathBuf> {
    paths
        .into_iter()
        .map(|path| {
            if !is_drop_receive_path(&path) {
                return path;
            }
            match keep_copy_in(&path, root) {
                Ok(kept) => kept,
                Err(error) => {
                    tracing::warn!(kind = ?error.kind(), "could not keep a dropped file");
                    path
                }
            }
        })
        .collect()
}

fn keep_copy_in(source: &Path, root: &Path) -> io::Result<PathBuf> {
    let name = file_name_of(source)?;
    let mut input = File::open(source)?;
    write_private_file(root, KEEP_PREFIX, &name, |file| {
        io::copy(&mut input, file).map(|_| ())
    })
}

fn copy_for_sending_in(source: &Path, root: &Path) -> io::Result<PathBuf> {
    let name = file_name_of(source)?;
    // Checked before opening: opening a pipe would wait forever for a writer.
    if !fs::metadata(source)?.is_file() {
        return Err(not_a_file());
    }
    let mut input = File::open(source)?;
    if !input.metadata()?.is_file() {
        return Err(not_a_file());
    }
    write_private_file(root, SEND_PREFIX, &name, |file| {
        io::copy(&mut input, file).map(|_| ())
    })
}

fn not_a_file() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "only a file can be sent")
}

fn file_name_of(source: &Path) -> io::Result<PathBuf> {
    source
        .file_name()
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("the path has no file name"))
}

/// Creates `<root>/<prefix><unique>/<name>` readable only by this person and fills it.
/// On any failure nothing is left behind.
fn write_private_file(
    root: &Path,
    prefix: &str,
    name: &Path,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<PathBuf> {
    // A problem with the app's own folder is not a problem with the person's file, so it is
    // reported as neither "missing" nor "not allowed".
    ensure_private_root(root).map_err(|error| io::Error::other(error.kind().to_string()))?;
    let folder = root.join(format!(
        "{prefix}{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0),
        NEXT_FOLDER.fetch_add(1, Ordering::Relaxed)
    ));
    create_private_dir(&folder)?;
    let destination = folder.join(name);
    let written = (|| {
        // A temporary copy needs no flush to disk; closing the file is enough for Keybase.
        let mut file = create_private_file(&destination)?;
        fill(&mut file)
    })();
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
    match fs::symlink_metadata(root) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(io::Error::other(
                    "the upload folder is not a private folder",
                ));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if let Err(error) = create_private_dir(root)
                && error.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(error);
            }
            let metadata = fs::symlink_metadata(root)?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(io::Error::other(
                    "the upload folder is not a private folder",
                ));
            }
        }
        Err(error) => return Err(error),
    }
    restrict_to_owner(root, true)
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)?;
    // The process umask can only narrow the mode; set it exactly.
    restrict_to_owner(path, true)
}

#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().create(path)
}

#[cfg(unix)]
fn create_private_file(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn create_private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

#[cfg(unix)]
fn restrict_to_owner(path: &Path, is_dir: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if is_dir { 0o700 } else { 0o600 };
    // Fails for a folder this person does not own, which is refused like a link.
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn restrict_to_owner(_path: &Path, _is_dir: bool) -> io::Result<()> {
    // The per-user temporary folder is private to the person on Windows.
    Ok(())
}

fn remove_sending_copy_in(copy: &Path, root: &Path) -> bool {
    let Some(folder) = copy.parent() else {
        return false;
    };
    let is_send_folder = folder.parent() == Some(root)
        && folder
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(SEND_PREFIX));
    if !is_send_folder {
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
        let is_ours = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(SEND_PREFIX) || name.starts_with(KEEP_PREFIX));
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !is_ours || metadata.file_type().is_symlink() || !metadata.is_dir() {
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

fn is_drop_receive_path(path: &Path) -> bool {
    let mut components = path.components();
    while let Some(component) = components.next() {
        if component == Component::Normal("TemporaryItems".as_ref()) {
            return components.next().is_some_and(|next| {
                next.as_os_str()
                    .to_str()
                    .is_some_and(|name| name.starts_with("NSIRD_"))
            });
        }
    }
    false
}

#[cfg(test)]
#[path = "upload_staging_tests.rs"]
mod tests;
