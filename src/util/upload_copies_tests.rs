use super::*;

fn scratch_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "zbase-upload-copies-test-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A made-up file standing in for one in Downloads, Desktop, Documents or iCloud Drive.
fn person_file(root: &Path, folder: &str, name: &str, bytes: &[u8]) -> PathBuf {
    let dir = root.join(folder);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, bytes).unwrap();
    path
}

fn copy_in(source: &Path, root: &Path) -> io::Result<PathBuf> {
    copy_for_sending_in(source, root, &AtomicU64::new(0))
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_pipe_is_refused_at_once_instead_of_waiting_forever() {
    let scratch = scratch_dir("pipe");
    let root = scratch.join("staging");
    let pipe = scratch.join("made-up.pdf");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap();
    assert!(made.success());
    let (done, finished) = std::sync::mpsc::channel();
    let probe = pipe.clone();
    let probe_root = root.clone();
    std::thread::spawn(move || {
        let _ = done.send(copy_in(&probe, &probe_root).map(|_| ()));
    });
    let result = finished
        .recv_timeout(Duration::from_secs(10))
        .expect("the copy returns instead of waiting on the pipe");
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn a_folder_is_refused_as_not_a_file() {
    let scratch = scratch_dir("folder");
    let folder = scratch.join("Downloads");
    fs::create_dir_all(&folder).unwrap();
    let error = copy_in(&folder, &scratch.join("staging")).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn a_file_from_any_folder_is_sent_from_a_private_copy() {
    let scratch = scratch_dir("any-folder");
    let root = scratch.join("staging");
    for folder in [
        "Downloads",
        "Desktop",
        "Documents",
        "Library/Mobile Documents/com~apple~CloudDocs",
        "Projects/notes",
    ] {
        let original = person_file(&scratch, folder, "made-up plan.pdf", b"made-up bytes");
        let copy = copy_in(&original, &root).unwrap();
        assert_ne!(copy, original);
        assert!(
            copy.starts_with(&root),
            "{folder}: the copy is in the private folder"
        );
        assert_eq!(copy.file_name(), original.file_name());
        assert_eq!(fs::read(&copy).unwrap(), b"made-up bytes");
        // The person's own file is untouched.
        assert_eq!(fs::read(&original).unwrap(), b"made-up bytes");
    }
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn the_copy_counts_its_bytes_as_it_goes() {
    let scratch = scratch_dir("counted");
    let bytes = vec![7u8; COPY_BUFFER_BYTES * 3 + 11];
    let original = person_file(&scratch, "Downloads", "large.bin", &bytes);
    let copied = AtomicU64::new(0);
    let copy = copy_for_sending_in(&original, &scratch.join("staging"), &copied).unwrap();
    assert_eq!(copied.load(Ordering::Relaxed), bytes.len() as u64);
    assert_eq!(fs::read(&copy).unwrap(), bytes);
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn copies_are_readable_only_by_the_person() {
    let scratch = scratch_dir("private");
    let root = scratch.join("staging");
    // A folder left open by something else is closed again before use.
    fs::create_dir_all(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    let original = person_file(&scratch, "Downloads", "photo.jpg", b"jpeg");
    let copy = copy_in(&original, &root).unwrap();
    assert_eq!(mode(&root), 0o700);
    assert_eq!(mode(copy.parent().unwrap()), 0o700);
    assert_eq!(mode(&copy), 0o600);
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn a_staging_folder_that_is_a_link_is_refused() {
    let scratch = scratch_dir("link");
    let elsewhere = scratch.join("shared");
    fs::create_dir_all(&elsewhere).unwrap();
    let root = scratch.join("staging");
    std::os::unix::fs::symlink(&elsewhere, &root).unwrap();
    let original = person_file(&scratch, "Downloads", "notes.txt", b"notes");

    let error = copy_in(&original, &root).unwrap_err();
    // Not the person's file's fault: neither "missing" nor "not allowed".
    assert_eq!(error.kind(), io::ErrorKind::Other);
    assert_eq!(
        fs::read_dir(&elsewhere).unwrap().count(),
        0,
        "nothing written through the link"
    );
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn a_file_that_cannot_be_read_leaves_nothing_behind() {
    let scratch = scratch_dir("missing");
    let root = scratch.join("staging");
    fs::create_dir_all(&root).unwrap();
    let error = copy_in(&scratch.join("Downloads/gone.pdf"), &root).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    // A folder is not a file to send.
    let folder = scratch.join("Downloads");
    fs::create_dir_all(&folder).unwrap();
    assert!(copy_in(&folder, &root).is_err());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn removing_a_sent_copy_takes_its_folder_and_nothing_else() {
    let scratch = scratch_dir("remove");
    let root = scratch.join("staging");
    let original = person_file(&scratch, "Downloads", "plan.pdf", b"plan");
    let copy = copy_in(&original, &root).unwrap();

    assert!(remove_sending_copy_in(&copy, &root));
    assert!(!copy.exists());
    assert!(!copy.parent().unwrap().exists());
    // Removing twice is harmless.
    assert!(!remove_sending_copy_in(&copy, &root));

    // Never the person's own file, or anything outside the folder.
    assert!(!remove_sending_copy_in(&original, &root));
    assert!(original.exists());
    let outside_send = scratch.join("send-lookalike").join("plan.pdf");
    fs::create_dir_all(outside_send.parent().unwrap()).unwrap();
    fs::write(&outside_send, b"x").unwrap();
    assert!(!remove_sending_copy_in(&outside_send, &root));
    assert!(outside_send.exists());
    let climbing = root
        .join("send-x")
        .join("..")
        .join("..")
        .join("Downloads")
        .join("plan.pdf");
    assert!(!remove_sending_copy_in(&climbing, &root));
    assert!(original.exists());
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn start_up_sweeps_only_old_copies() {
    let scratch = scratch_dir("sweep");
    let root = scratch.join("staging");
    let original = person_file(&scratch, "Downloads", "plan.pdf", b"plan");
    let sending = copy_in(&original, &root).unwrap();
    let stranger = root.join("not-ours");
    fs::create_dir_all(&stranger).unwrap();

    // A copy younger than a day survives: Keybase may still be sending it.
    assert_eq!(sweep_in(&root, SystemTime::now(), STALE_AFTER), 0);
    assert!(sending.exists());

    let a_day_later = SystemTime::now() + STALE_AFTER + Duration::from_secs(60);
    assert_eq!(sweep_in(&root, a_day_later, STALE_AFTER), 1);
    assert!(!sending.exists());
    assert!(
        stranger.exists(),
        "folders the app did not make are left alone"
    );
    assert!(original.exists());
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn the_sweep_never_follows_links() {
    let scratch = scratch_dir("sweep-link");
    let elsewhere = scratch.join("Documents");
    fs::create_dir_all(&elsewhere).unwrap();
    fs::write(elsewhere.join("keep.txt"), b"keep").unwrap();
    let root = scratch.join("staging");
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(&elsewhere, root.join("send-planted")).unwrap();
    let later = SystemTime::now() + STALE_AFTER * 2;
    sweep_in(&root, later, STALE_AFTER);
    assert!(elsewhere.join("keep.txt").exists());

    // A root that is itself a link is not swept.
    let linked_root = scratch.join("linked-staging");
    std::os::unix::fs::symlink(&root, &linked_root).unwrap();
    assert_eq!(sweep_in(&linked_root, later, STALE_AFTER), 0);
    fs::remove_dir_all(&scratch).unwrap();
}

/// What the copies code logs never names a file or a folder.
#[test]
fn logs_never_carry_file_names_or_paths() {
    use std::sync::{Arc, Mutex};
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);
    impl io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_max_level(tracing::Level::TRACE)
        .finish();

    let scratch = scratch_dir("logs");
    let secret_name = "Secret-Salary-Review.pdf";
    tracing::subscriber::with_default(subscriber, || {
        // An unusable copies folder logs a warning.
        let not_a_folder = scratch.join("Secret-folder");
        fs::write(&not_a_folder, b"x").unwrap();
        let original = person_file(&scratch, "Downloads", secret_name, b"x");
        assert!(copy_in(&original, &not_a_folder).is_err());
        // A sweep logs a count; a copy that is already gone logs nothing.
        let root = scratch.join("staging");
        let copy = copy_in(&original, &root).unwrap();
        sweep_in(&root, SystemTime::now() + STALE_AFTER * 2, STALE_AFTER);
        let _ = remove_sending_copy_in(&copy, &root);
    });
    let logged = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(!logged.is_empty(), "the unusable folder was logged by kind");
    assert!(!logged.contains("Secret"), "no file name in: {logged}");
    assert!(
        !logged.contains(&*scratch.to_string_lossy()),
        "no path in: {logged}"
    );
    fs::remove_dir_all(&scratch).unwrap();
}
