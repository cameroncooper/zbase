use super::*;
use crate::domain::{
    ids::{ConversationId, MessageId, UserId},
    message::{MessageRecord, MessageSendState},
};
use std::{cell::RefCell, sync::mpsc};

fn request(local_path: &Path) -> AttachmentSendRequest {
    AttachmentSendRequest {
        op_id: OpId::new("op"),
        client_message_id: ClientMessageId::new("client"),
        raw_conversation_id: vec![1, 2, 3],
        local_path: local_path.to_string_lossy().to_string(),
        filename: "made-up plan.pdf".into(),
        caption: String::new(),
        client_prev: 0,
    }
}

fn accepted(outbox: &str) -> Value {
    Value::Map(vec![(Value::from("outboxID"), Value::from(outbox))])
}

fn sent_message() -> MessageRecord {
    MessageRecord {
        bot_username: None,
        id: MessageId::new("90"),
        conversation_id: ConversationId::new("kb_conv:010203"),
        author_id: UserId::new("alice_example"),
        reply_to: None,
        thread_root_id: None,
        timestamp_ms: None,
        event: None,
        link_previews: vec![],
        permalink: String::new(),
        fragments: vec![],
        source_text: None,
        attachments: vec![],
        reactions: vec![],
        thread_reply_count: 0,
        send_state: MessageSendState::Sent,
        edited: None,
    }
}

const MADE_UP_FILE: &str = "/made-up/Downloads/made-up plan.pdf";

fn no_copy(_: &Path) -> io::Result<Option<PathBuf>> {
    Ok(None)
}

#[test]
fn without_a_copy_keybase_is_given_the_persons_own_file_as_typed() {
    // Elsewhere than macOS no copy is made; the path reaches Keybase exactly as before,
    // surrounding spaces included.
    let original = " /made-up/Downloads/made-up plan.pdf ";
    let pending = Mutex::new(PendingOutboxSends::default());
    let posted = RefCell::new(None);
    let events = send_with(
        request(Path::new(original)),
        &pending,
        no_copy,
        |_, file| {
            *posted.borrow_mut() = Some(file.to_path_buf());
            Ok(accepted("bb01"))
        },
    );
    assert!(events.is_empty(), "accepted and waiting for Keybase");
    assert_eq!(posted.into_inner().unwrap(), Path::new(original));
    let sends = PendingOutboxSends::lock(&pending);
    assert_eq!(sends.pending["bb01"].upload_copy, None);
    assert_eq!(
        sends.pending["bb01"].local_attachment_path.as_deref(),
        Some(original)
    );
}

#[test]
fn a_refused_post_shows_keybases_own_words_as_before() {
    let pending = Mutex::new(PendingOutboxSends::default());
    let events = send_with(
        request(Path::new(MADE_UP_FILE)),
        &pending,
        no_copy,
        |_, _| Err(io::Error::other("made-up Keybase refusal")),
    );
    assert!(matches!(
        events.as_slice(),
        [BackendEvent::MessageSendFailed { error, .. }] if error == "made-up Keybase refusal"
    ));
    assert!(PendingOutboxSends::lock(&pending).pending.is_empty());
}

#[test]
fn a_crash_while_sends_were_held_does_not_break_a_later_file_send() {
    let pending = Arc::new(Mutex::new(PendingOutboxSends::default()));
    let held = Arc::clone(&pending);
    let _ = std::thread::spawn(move || {
        let _guard = held.lock().unwrap();
        panic!("made-up crash while the sends were held");
    })
    .join();
    assert!(pending.is_poisoned());
    let events = send_with(
        request(Path::new(MADE_UP_FILE)),
        &pending,
        no_copy,
        |_, _| Ok(accepted("bb02")),
    );
    assert!(events.is_empty(), "followed as usual: {events:?}");
    assert!(
        PendingOutboxSends::lock(&pending)
            .confirm("bb02".into(), &sent_message())
            .is_some()
    );
}

#[test]
fn keybase_not_answering_in_time_says_to_check() {
    let pending = Mutex::new(PendingOutboxSends::default());
    let events = send_with(
        request(Path::new(MADE_UP_FILE)),
        &pending,
        no_copy,
        |_, _| Err(io::ErrorKind::TimedOut.into()),
    );
    assert!(matches!(
        events.as_slice(),
        [BackendEvent::MessageSendFailed { error, .. }] if error == KEYBASE_DID_NOT_ANSWER
    ));
}

#[test]
fn each_kind_of_unreadable_file_gets_plain_words_naming_no_file() {
    let cases = [
        (io::ErrorKind::NotFound, COULD_NOT_READ_FILE),
        (io::ErrorKind::PermissionDenied, NOT_ALLOWED_TO_READ),
        (io::ErrorKind::InvalidInput, NOT_A_FILE),
        (io::ErrorKind::StorageFull, NO_DISK_SPACE),
        (io::ErrorKind::TimedOut, FILE_STOPPED_READING),
        (io::ErrorKind::Other, COULD_NOT_PREPARE),
    ];
    for (kind, words) in cases {
        let pending = Mutex::new(PendingOutboxSends::default());
        let events = send_with(
            request(Path::new(MADE_UP_FILE)),
            &pending,
            |_| Err(io::Error::new(kind, "made-up plan.pdf")),
            |_, _| panic!("nothing is posted"),
        );
        let [BackendEvent::MessageSendFailed { error, .. }] = events.as_slice() else {
            panic!("{kind:?} is a failed send: {events:?}");
        };
        assert_eq!(error, words, "{kind:?}");
        assert!(!error.contains("made-up plan"));
    }
}

#[test]
fn a_copy_that_stops_reading_is_given_up_and_cleaned_up_if_it_ever_ends() {
    let (release, wait) = mpsc::channel::<()>();
    let (discarded, was_discarded) = mpsc::channel();
    let started = std::time::Instant::now();
    let result = copy_within_stall_limit(
        PathBuf::from(MADE_UP_FILE),
        Duration::from_millis(100),
        move |_, _| {
            // A stalled drive: no byte arrives until the test lets it go.
            let _ = wait.recv();
            Ok(PathBuf::from("/made-up/copy"))
        },
        move |copy| {
            let _ = discarded.send(copy.to_path_buf());
        },
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(5));
    // The copy finishing later removes what it made; nobody is waiting for it.
    release.send(()).unwrap();
    assert_eq!(
        was_discarded.recv_timeout(Duration::from_secs(10)).unwrap(),
        PathBuf::from("/made-up/copy")
    );
}

#[test]
fn a_slow_copy_that_keeps_reading_is_never_cut_short() {
    let result = copy_within_stall_limit(
        PathBuf::from(MADE_UP_FILE),
        Duration::from_millis(100),
        |_, copied| {
            // Four times the limit in all, but a little progress every half limit.
            for _ in 0..8 {
                std::thread::sleep(Duration::from_millis(50));
                copied.fetch_add(1, Ordering::Relaxed);
            }
            Ok(PathBuf::from("/made-up/copy"))
        },
        |_| panic!("a finished copy is kept"),
    );
    assert_eq!(result.unwrap(), PathBuf::from("/made-up/copy"));
}

#[test]
fn a_copy_that_crashes_fails_plainly() {
    let result = copy_within_stall_limit(
        PathBuf::from(MADE_UP_FILE),
        Duration::from_secs(10),
        |_, _| panic!("made-up crash in the copy"),
        |_| {},
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Other);
}

fn queued(label: &str) -> AttachmentSendRequest {
    AttachmentSendRequest {
        op_id: OpId::new(label),
        client_message_id: ClientMessageId::new(label),
        raw_conversation_id: vec![1, 2, 3],
        local_path: format!("/made-up/{label}.pdf"),
        filename: format!("{label}.pdf"),
        caption: String::new(),
        client_prev: 0,
    }
}

fn failed_op(event: &BackendEvent) -> (String, String) {
    match event {
        BackendEvent::MessageSendFailed { op_id, error, .. } => (op_id.0.clone(), error.clone()),
        other => panic!("expected a failed send, got {other:?}"),
    }
}

#[test]
fn a_stalled_copy_frees_the_queue_for_the_next_file() {
    let mut queue = AttachmentQueue::default();
    let (events, received) = mpsc::channel();
    let pending = Arc::new(Mutex::new(PendingOutboxSends::default()));
    // Never released: this drive never answers.
    let (_never, stalled) = mpsc::channel::<()>();
    let stalled = Arc::new(Mutex::new(stalled));
    let send = move |request: AttachmentSendRequest| {
        let stalled = Arc::clone(&stalled);
        let stalls = request.op_id.0 == "stalled";
        send_with(
            request,
            &pending,
            |source| {
                copy_within_stall_limit(
                    source.to_path_buf(),
                    Duration::from_millis(100),
                    move |source, _| {
                        if stalls {
                            let _ = stalled.lock().unwrap().recv();
                        }
                        Ok(source.to_path_buf())
                    },
                    |_| {},
                )
                .map(Some)
            },
            |_, _| Err(io::Error::other("made-up result")),
        )
    };
    queue.enqueue_with(queued("stalled"), events.clone(), send.clone());
    queue.enqueue_with(queued("next"), events, send);
    let first = received.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        failed_op(&first),
        ("stalled".to_string(), FILE_STOPPED_READING.to_string())
    );
    let second = received.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        failed_op(&second),
        ("next".to_string(), "made-up result".to_string())
    );
}

#[test]
fn several_files_are_sent_one_at_a_time_in_the_order_asked() {
    let mut queue = AttachmentQueue::default();
    let (events, received) = mpsc::channel();
    let running = Arc::new(Mutex::new(0usize));
    let most_at_once = Arc::new(Mutex::new(0usize));
    let send = {
        let running = Arc::clone(&running);
        let most_at_once = Arc::clone(&most_at_once);
        move |request: AttachmentSendRequest| {
            {
                let mut now = running.lock().unwrap();
                *now += 1;
                let mut most = most_at_once.lock().unwrap();
                *most = (*most).max(*now);
            }
            // The first, largest file takes longest; it must still arrive first.
            if request.op_id.0 == "first" {
                std::thread::sleep(Duration::from_millis(200));
            }
            *running.lock().unwrap() -= 1;
            failure(request, "made-up result")
        }
    };
    for label in ["first", "second", "third"] {
        assert!(
            queue
                .enqueue_with(queued(label), events.clone(), send.clone())
                .is_empty()
        );
    }
    let order: Vec<String> = (0..3)
        .map(|_| failed_op(&received.recv_timeout(Duration::from_secs(10)).unwrap()).0)
        .collect();
    assert_eq!(order, ["first", "second", "third"]);
    assert_eq!(*most_at_once.lock().unwrap(), 1, "never two copies at once");
}

#[test]
fn a_send_that_crashes_shows_as_not_sent_and_the_next_still_goes() {
    let mut queue = AttachmentQueue::default();
    let (events, received) = mpsc::channel();
    let send = |request: AttachmentSendRequest| {
        if request.op_id.0 == "crashes" {
            panic!("made-up crash");
        }
        failure(request, "made-up result")
    };
    queue.enqueue_with(queued("crashes"), events.clone(), send);
    queue.enqueue_with(queued("after"), events, send);
    let first = received.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        failed_op(&first),
        ("crashes".to_string(), COULD_NOT_START_SEND.to_string())
    );
    let second = received.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(failed_op(&second).0, "after");
}

#[cfg(not(target_os = "macos"))]
#[test]
fn outside_macos_no_copy_is_made() {
    assert_eq!(private_copy(Path::new(MADE_UP_FILE)).unwrap(), None);
}

/// The private copy itself, made only on macOS.
#[cfg(target_os = "macos")]
mod private_copies {
    use super::super::super::outbox::KEYBASE_GAVE_UP;
    use super::*;
    use crate::util::upload_copies;
    use std::fs;

    fn made_up_file(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zbase-attachment-send-test-{label}-{}",
            std::process::id()
        ));
        let downloads = dir.join("Downloads");
        fs::create_dir_all(&downloads).unwrap();
        let file = downloads.join("made-up plan.pdf");
        fs::write(&file, b"made-up bytes").unwrap();
        file
    }

    /// Sends `original` with a post that accepts it under `outbox`; returns the copy Keybase
    /// got.
    fn send_accepted(
        original: &Path,
        pending: &Mutex<PendingOutboxSends>,
        outbox: &str,
    ) -> (Vec<BackendEvent>, PathBuf) {
        let posted = RefCell::new(None);
        let events = send_with(request(original), pending, private_copy, |_, copy| {
            *posted.borrow_mut() = Some(copy.to_path_buf());
            Ok(accepted(outbox))
        });
        (events, posted.into_inner().expect("the post ran"))
    }

    #[test]
    fn keybase_is_given_the_private_copy_never_the_persons_file() {
        let original = made_up_file("given-copy");
        let pending = Mutex::new(PendingOutboxSends::default());
        let (events, copy) = send_accepted(&original, &pending, "aa01");
        assert!(events.is_empty(), "accepted and waiting for Keybase");
        assert_ne!(copy, original);
        assert!(copy.starts_with(upload_copies::staging_root()));
        assert_eq!(
            copy.file_name(),
            original.file_name(),
            "Keybase names the file from its path"
        );
        assert!(copy.exists(), "Keybase reads the copy while it uploads");
        // The message keeps showing the person's own file.
        let mut sends = PendingOutboxSends::lock(&pending);
        let meta = &sends.pending["aa01"];
        assert_eq!(
            meta.local_attachment_path.as_deref(),
            Some(&*original.to_string_lossy())
        );
        assert_eq!(meta.upload_copy.as_deref(), Some(copy.as_path()));
        let _ = sends.confirm("aa01".into(), &sent_message());
    }

    #[test]
    fn the_copy_is_removed_once_keybase_confirms_the_send() {
        let original = made_up_file("confirm");
        let pending = Mutex::new(PendingOutboxSends::default());
        let (_, copy) = send_accepted(&original, &pending, "aa02");
        let meta = PendingOutboxSends::lock(&pending).confirm("aa02".into(), &sent_message());
        assert!(meta.is_some());
        assert!(!copy.exists());
        assert!(original.exists(), "the person's file is never removed");
    }

    #[test]
    fn the_copy_is_removed_when_the_confirmation_arrived_first() {
        let original = made_up_file("early-confirm");
        let pending = Mutex::new(PendingOutboxSends::default());
        assert!(
            PendingOutboxSends::lock(&pending)
                .confirm("aa03".into(), &sent_message())
                .is_none()
        );
        let (events, copy) = send_accepted(&original, &pending, "aa03");
        assert!(matches!(
            events.as_slice(),
            [BackendEvent::MessageSendConfirmed { .. }]
        ));
        assert!(!copy.exists());
    }

    #[test]
    fn keybase_giving_up_later_shows_as_not_sent_and_removes_the_copy() {
        let original = made_up_file("gave-up");
        let pending = Mutex::new(PendingOutboxSends::default());
        let (_, copy) = send_accepted(&original, &pending, "aa04");
        let failure = PendingOutboxSends::lock(&pending).fail("aa04".into());
        assert!(matches!(
            failure,
            Some(BackendEvent::MessageSendFailed { ref client_message_id, ref error, .. })
                if *client_message_id == ClientMessageId::new("client") && error == KEYBASE_GAVE_UP
        ));
        assert!(!copy.exists());
        // A later confirmation for the same send cannot turn it into a success.
        assert!(
            PendingOutboxSends::lock(&pending)
                .confirm("aa04".into(), &sent_message())
                .is_none()
        );
    }

    #[test]
    fn a_failure_that_arrives_before_the_acceptance_is_not_lost() {
        let original = made_up_file("early-fail");
        let pending = Mutex::new(PendingOutboxSends::default());
        assert!(
            PendingOutboxSends::lock(&pending)
                .fail("aa05".into())
                .is_none()
        );
        let (events, copy) = send_accepted(&original, &pending, "aa05");
        assert!(matches!(
            events.as_slice(),
            [BackendEvent::MessageSendFailed { error, .. }] if error == KEYBASE_GAVE_UP
        ));
        assert!(!copy.exists());
        assert!(PendingOutboxSends::lock(&pending).pending.is_empty());
    }

    #[test]
    fn a_refused_post_removes_the_copy() {
        let original = made_up_file("refused");
        let pending = Mutex::new(PendingOutboxSends::default());
        let posted = RefCell::new(None);
        let events = send_with(request(&original), &pending, private_copy, |_, copy| {
            *posted.borrow_mut() = Some(copy.to_path_buf());
            Err(io::Error::other("made-up refusal"))
        });
        assert!(matches!(
            events.as_slice(),
            [BackendEvent::MessageSendFailed { .. }]
        ));
        assert!(!posted.into_inner().unwrap().exists());
        assert!(original.exists());
        assert!(PendingOutboxSends::lock(&pending).pending.is_empty());
    }

    #[test]
    fn a_file_that_cannot_be_read_fails_without_reaching_keybase() {
        let missing = made_up_file("unreadable").with_file_name("moved away.pdf");
        let pending = Mutex::new(PendingOutboxSends::default());
        let events = send_with(request(&missing), &pending, private_copy, |_, _| {
            panic!("nothing is posted")
        });
        assert!(matches!(
            events.as_slice(),
            [BackendEvent::MessageSendFailed { error, .. }] if error == COULD_NOT_READ_FILE
        ));
    }

    #[test]
    fn an_acceptance_without_an_outbox_fails_and_removes_the_copy() {
        let original = made_up_file("no-outbox");
        let pending = Mutex::new(PendingOutboxSends::default());
        let posted = RefCell::new(None);
        let events = send_with(request(&original), &pending, private_copy, |_, copy| {
            *posted.borrow_mut() = Some(copy.to_path_buf());
            Ok(Value::Nil)
        });
        assert!(matches!(
            events.as_slice(),
            [BackendEvent::MessageSendFailed { .. }]
        ));
        assert!(!posted.into_inner().unwrap().exists());
    }

    #[test]
    fn keybase_not_answering_in_time_leaves_its_copy_for_the_sweep() {
        let original = made_up_file("timed-out");
        let pending = Mutex::new(PendingOutboxSends::default());
        let posted = RefCell::new(None);
        let events = send_with(request(&original), &pending, private_copy, |_, copy| {
            *posted.borrow_mut() = Some(copy.to_path_buf());
            Err(io::ErrorKind::TimedOut.into())
        });
        assert!(matches!(
            events.as_slice(),
            [BackendEvent::MessageSendFailed { error, .. }] if error == KEYBASE_DID_NOT_ANSWER
        ));
        let copy = posted.into_inner().unwrap();
        assert!(copy.exists(), "Keybase may still be reading it");
        assert!(upload_copies::remove_sending_copy(&copy));
    }

    #[test]
    fn a_problem_with_the_copies_folder_does_not_blame_the_persons_file() {
        let scratch = std::env::temp_dir().join(format!(
            "zbase-attachment-send-test-root-{}",
            std::process::id()
        ));
        fs::create_dir_all(&scratch).unwrap();
        let not_a_folder = scratch.join("zbase-uploads");
        fs::write(&not_a_folder, b"x").unwrap();
        let original = made_up_file("bad-root");
        let error =
            upload_copies::copy_for_sending_in(&original, &not_a_folder, &AtomicU64::new(0))
                .unwrap_err();
        assert_eq!(copy_failure_words(error.kind()), COULD_NOT_PREPARE);
        fs::remove_dir_all(&scratch).unwrap();
    }
}
