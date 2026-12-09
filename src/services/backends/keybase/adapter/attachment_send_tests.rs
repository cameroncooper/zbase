use super::super::outbox::KEYBASE_GAVE_UP;
use super::*;
use crate::domain::{
    ids::{ConversationId, MessageId, UserId},
    message::{MessageRecord, MessageSendState},
};
use std::{cell::RefCell, fs, sync::mpsc};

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

/// Sends `original` with a post that accepts it under `outbox`; returns the copy Keybase got.
fn send_accepted(
    original: &Path,
    pending: &Mutex<PendingOutboxSends>,
    outbox: &str,
) -> (Vec<BackendEvent>, PathBuf) {
    let posted = RefCell::new(None);
    let events = send_with(
        request(original),
        pending,
        upload_staging::copy_for_sending,
        |_, copy| {
            *posted.borrow_mut() = Some(copy.to_path_buf());
            Ok(accepted(outbox))
        },
    );
    (events, posted.into_inner().expect("the post ran"))
}

#[test]
fn keybase_is_given_the_private_copy_never_the_persons_file() {
    let original = made_up_file("given-copy");
    let pending = Mutex::new(PendingOutboxSends::default());
    let (events, copy) = send_accepted(&original, &pending, "aa01");
    assert!(events.is_empty(), "accepted and waiting for Keybase");
    assert_ne!(copy, original);
    assert!(copy.starts_with(upload_staging::staging_root()));
    assert_eq!(
        copy.file_name(),
        original.file_name(),
        "Keybase names the file from its path"
    );
    assert!(copy.exists(), "Keybase reads the copy while it uploads");
    // The message keeps showing the person's own file.
    let mut sends = pending.lock().unwrap();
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
    let meta = pending
        .lock()
        .unwrap()
        .confirm("aa02".into(), &sent_message());
    assert!(meta.is_some());
    assert!(!copy.exists());
    assert!(original.exists(), "the person's file is never removed");
}

#[test]
fn the_copy_is_removed_when_the_confirmation_arrived_first() {
    let original = made_up_file("early-confirm");
    let pending = Mutex::new(PendingOutboxSends::default());
    assert!(
        pending
            .lock()
            .unwrap()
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
    let failure = pending.lock().unwrap().fail("aa04".into());
    assert!(matches!(
        failure,
        Some(BackendEvent::MessageSendFailed { ref client_message_id, ref error, .. })
            if *client_message_id == ClientMessageId::new("client") && error == KEYBASE_GAVE_UP
    ));
    assert!(!copy.exists());
    // A later confirmation for the same send cannot turn it into a success.
    assert!(
        pending
            .lock()
            .unwrap()
            .confirm("aa04".into(), &sent_message())
            .is_none()
    );
}

#[test]
fn a_failure_that_arrives_before_the_acceptance_is_not_lost() {
    let original = made_up_file("early-fail");
    let pending = Mutex::new(PendingOutboxSends::default());
    assert!(pending.lock().unwrap().fail("aa05".into()).is_none());
    let (events, copy) = send_accepted(&original, &pending, "aa05");
    assert!(matches!(
        events.as_slice(),
        [BackendEvent::MessageSendFailed { error, .. }] if error == KEYBASE_GAVE_UP
    ));
    assert!(!copy.exists());
    assert!(pending.lock().unwrap().pending.is_empty());
}

#[test]
fn a_refused_post_fails_plainly_and_removes_the_copy() {
    let original = made_up_file("refused");
    let pending = Mutex::new(PendingOutboxSends::default());
    let posted = RefCell::new(None);
    let events = send_with(
        request(&original),
        &pending,
        upload_staging::copy_for_sending,
        |_, copy| {
            *posted.borrow_mut() = Some(copy.to_path_buf());
            Err(io::Error::other(format!(
                "open {}: operation not permitted",
                copy.display()
            )))
        },
    );
    let [BackendEvent::MessageSendFailed { error, .. }] = events.as_slice() else {
        panic!("a refused post is a failed send: {events:?}");
    };
    assert_eq!(error, COULD_NOT_START_SEND);
    assert!(!error.contains("made-up plan"), "the message names no file");
    assert!(!posted.into_inner().unwrap().exists());
    assert!(pending.lock().unwrap().pending.is_empty());
}

#[test]
fn a_file_that_cannot_be_read_fails_without_reaching_keybase() {
    let missing = made_up_file("unreadable").with_file_name("moved away.pdf");
    let pending = Mutex::new(PendingOutboxSends::default());
    let events = send_with(
        request(&missing),
        &pending,
        upload_staging::copy_for_sending,
        |_, _| panic!("nothing is posted"),
    );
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
    let events = send_with(
        request(&original),
        &pending,
        upload_staging::copy_for_sending,
        |_, copy| {
            *posted.borrow_mut() = Some(copy.to_path_buf());
            Ok(Value::Nil)
        },
    );
    assert!(matches!(
        events.as_slice(),
        [BackendEvent::MessageSendFailed { .. }]
    ));
    assert!(!posted.into_inner().unwrap().exists());
}

#[test]
fn keybase_not_answering_in_time_says_to_check_and_leaves_its_copy() {
    let original = made_up_file("timed-out");
    let pending = Mutex::new(PendingOutboxSends::default());
    let posted = RefCell::new(None);
    let events = send_with(
        request(&original),
        &pending,
        upload_staging::copy_for_sending,
        |_, copy| {
            *posted.borrow_mut() = Some(copy.to_path_buf());
            Err(io::ErrorKind::TimedOut.into())
        },
    );
    assert!(matches!(
        events.as_slice(),
        [BackendEvent::MessageSendFailed { error, .. }] if error == KEYBASE_DID_NOT_ANSWER
    ));
    let copy = posted.into_inner().unwrap();
    assert!(copy.exists(), "Keybase may still be reading it");
    assert!(upload_staging::remove_sending_copy(&copy));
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
    let error = upload_staging::copy_for_sending_into(&original, &not_a_folder).unwrap_err();
    assert_eq!(copy_failure_words(error.kind()), COULD_NOT_PREPARE);
    fs::remove_dir_all(&scratch).unwrap();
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

#[test]
fn each_kind_of_unreadable_file_gets_plain_words_naming_no_file() {
    let cases = [
        (io::ErrorKind::NotFound, COULD_NOT_READ_FILE),
        (io::ErrorKind::PermissionDenied, NOT_ALLOWED_TO_READ),
        (io::ErrorKind::InvalidInput, NOT_A_FILE),
        (io::ErrorKind::StorageFull, NO_DISK_SPACE),
        (io::ErrorKind::Other, COULD_NOT_PREPARE),
    ];
    for (kind, words) in cases {
        let pending = Mutex::new(PendingOutboxSends::default());
        let events = send_with(
            request(Path::new("/made-up/Downloads/made-up plan.pdf")),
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
