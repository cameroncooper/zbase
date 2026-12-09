use super::*;

fn scratch_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "zbase-upload-staging-test-{label}-{}-{}",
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

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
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
        let _ = done.send(copy_for_sending_in(&probe, &probe_root).map(|_| ()));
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
    let error = copy_for_sending_in(&folder, &scratch.join("staging")).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    fs::remove_dir_all(&scratch).unwrap();
}

#[cfg(not(any(target_os = "macos", windows)))]
#[test]
fn the_copies_folder_is_never_the_shared_temporary_folder() {
    // A shared /tmp would let the first person to start the app lock everyone else out.
    assert!(!staging_root().starts_with("/tmp"));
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
        let copy = copy_for_sending_in(&original, &root).unwrap();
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

#[cfg(unix)]
#[test]
fn copies_are_readable_only_by_the_person() {
    let scratch = scratch_dir("private");
    let root = scratch.join("staging");
    // A folder left open by something else is closed again before use.
    fs::create_dir_all(&root).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let original = person_file(&scratch, "Downloads", "photo.jpg", b"jpeg");
    let copy = copy_for_sending_in(&original, &root).unwrap();
    assert_eq!(mode(&root), 0o700);
    assert_eq!(mode(copy.parent().unwrap()), 0o700);
    assert_eq!(mode(&copy), 0o600);

    let pasted = write_private_file(&root, KEEP_PREFIX, Path::new("pasted-image.png"), |file| {
        io::Write::write_all(file, b"png")
    })
    .unwrap();
    assert_eq!(mode(&pasted), 0o600);
    assert_eq!(mode(pasted.parent().unwrap()), 0o700);
    fs::remove_dir_all(&scratch).unwrap();
}

#[cfg(unix)]
#[test]
fn a_staging_folder_that_is_a_link_is_refused() {
    let scratch = scratch_dir("link");
    let elsewhere = scratch.join("shared");
    fs::create_dir_all(&elsewhere).unwrap();
    let root = scratch.join("staging");
    std::os::unix::fs::symlink(&elsewhere, &root).unwrap();
    let original = person_file(&scratch, "Downloads", "notes.txt", b"notes");

    assert!(copy_for_sending_in(&original, &root).is_err());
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
    assert!(copy_for_sending_in(&scratch.join("Downloads/gone.pdf"), &root).is_err());
    // A folder is not a file to send.
    let folder = scratch.join("Downloads");
    fs::create_dir_all(&folder).unwrap();
    assert!(copy_for_sending_in(&folder, &root).is_err());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn removing_a_sent_copy_takes_its_folder_and_nothing_else() {
    let scratch = scratch_dir("remove");
    let root = scratch.join("staging");
    let original = person_file(&scratch, "Downloads", "plan.pdf", b"plan");
    let copy = copy_for_sending_in(&original, &root).unwrap();
    let kept = keep_copy_in(&original, &root).unwrap();

    assert!(remove_sending_copy_in(&copy, &root));
    assert!(!copy.exists());
    assert!(!copy.parent().unwrap().exists());
    // Removing twice is harmless.
    assert!(!remove_sending_copy_in(&copy, &root));

    // Never the person's own file, a kept preview, or anything outside the folder.
    assert!(!remove_sending_copy_in(&original, &root));
    assert!(original.exists());
    assert!(!remove_sending_copy_in(&kept, &root));
    assert!(kept.exists());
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
    let sending = copy_for_sending_in(&original, &root).unwrap();
    let kept = keep_copy_in(&original, &root).unwrap();
    let stranger = root.join("not-ours");
    fs::create_dir_all(&stranger).unwrap();

    // A copy younger than a day survives: Keybase may still be sending it.
    assert_eq!(sweep_in(&root, SystemTime::now(), STALE_AFTER), 0);
    assert!(sending.exists() && kept.exists());

    let a_day_later = SystemTime::now() + STALE_AFTER + Duration::from_secs(60);
    assert_eq!(sweep_in(&root, a_day_later, STALE_AFTER), 2);
    assert!(!sending.exists() && !kept.exists());
    assert!(
        stranger.exists(),
        "folders the app did not make are left alone"
    );
    assert!(original.exists());
    fs::remove_dir_all(&scratch).unwrap();
}

#[cfg(unix)]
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

#[test]
fn recognizes_only_drop_receive_directories() {
    assert!(is_drop_receive_path(Path::new(
        "/var/folders/bl/x/T/TemporaryItems/NSIRD_screencaptureui_LSgKRA/Screenshot 2026-11-11 at 11.07.24.png"
    )));
    assert!(!is_drop_receive_path(Path::new(
        "/var/folders/bl/x/T/TemporaryItems/Screenshot.png"
    )));
    assert!(!is_drop_receive_path(Path::new(
        "/Users/someone/Desktop/Screenshot.png"
    )));
    assert!(!is_drop_receive_path(Path::new(
        "/var/folders/bl/x/T/zbase-uploads/keep-1-2-3/pasted-image.png"
    )));
}

#[test]
fn drop_receive_files_are_kept_privately_with_their_names() {
    let scratch = scratch_dir("copy");
    let receive_dir = scratch
        .join("TemporaryItems")
        .join("NSIRD_screencaptureui_abc");
    fs::create_dir_all(&receive_dir).unwrap();
    let screenshot = receive_dir.join("Screenshot 2026-11-11 at 11.07.24.png");
    fs::write(&screenshot, b"png bytes").unwrap();
    let elsewhere = scratch.join("notes.txt");
    fs::write(&elsewhere, b"notes").unwrap();

    let root = scratch.join("staging");
    let staged = stage_for_upload_in(vec![screenshot.clone(), elsewhere.clone()], &root);

    assert_eq!(staged.len(), 2);
    assert!(staged[0].starts_with(&root));
    assert_eq!(staged[0].file_name(), screenshot.file_name());
    assert_eq!(fs::read(&staged[0]).unwrap(), b"png bytes");
    #[cfg(unix)]
    assert_eq!(mode(&staged[0]), 0o600);
    assert_eq!(staged[1], elsewhere);
    fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn keeps_the_original_path_when_the_drop_copy_fails() {
    let scratch = scratch_dir("missing-drop");
    let missing = scratch
        .join("TemporaryItems")
        .join("NSIRD_screencaptureui_gone")
        .join("Screenshot.png");

    let staged = stage_for_upload_in(vec![missing.clone()], &scratch.join("staging"));

    assert_eq!(staged, vec![missing]);
    fs::remove_dir_all(&scratch).unwrap();
}

/// What the staging code logs never names a file or a folder.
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
        // A drop that cannot be read logs a warning.
        let missing = scratch
            .join("TemporaryItems")
            .join("NSIRD_x")
            .join(secret_name);
        stage_for_upload_in(vec![missing], &scratch.join("staging"));
        // A copy that cannot be removed logs a warning; a sweep logs a count.
        let blocked_root = scratch.join("blocked");
        let original = person_file(&scratch, "Downloads", secret_name, b"x");
        let copy = copy_for_sending_in(&original, &blocked_root).unwrap();
        sweep_in(
            &blocked_root,
            SystemTime::now() + STALE_AFTER * 2,
            STALE_AFTER,
        );
        let _ = remove_sending_copy_in(&copy, &blocked_root);
    });
    let logged = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(!logged.is_empty(), "the drop failure was logged");
    assert!(!logged.contains("Secret"), "no file name in: {logged}");
    assert!(
        !logged.contains(&*scratch.to_string_lossy()),
        "no path in: {logged}"
    );
    fs::remove_dir_all(&scratch).unwrap();
}
