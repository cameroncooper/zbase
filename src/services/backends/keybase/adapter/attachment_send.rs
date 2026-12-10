//! Sends files one at a time off the main thread. On macOS each is sent from a private copy,
//! because the Keybase service opens attachments by path from its own process and macOS may
//! refuse it the person's own file; elsewhere Keybase reads the person's own file, as before.
use super::{
    BackendEvent, Builder, FramedMsgpackTransport, KeybaseRpcClient, PendingSendMeta,
    call_post_file_attachment_nonblock, extract_team_lookup_params_from_inbox_response,
    fetch_inbox_for_conversation_id, outbox::PendingOutboxSends, socket_path,
};
use crate::state::ids::{ClientMessageId, OpId};
use rmpv::Value;
#[cfg(any(target_os = "macos", test))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    io,
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, Sender},
    },
    time::Duration,
};

/// What the person sees when the file is gone from where they chose it.
pub(super) const COULD_NOT_READ_FILE: &str =
    "Couldn't read this file to send it. It may have been moved or deleted.";
/// What the person sees when they may not read the file themselves.
pub(super) const NOT_ALLOWED_TO_READ: &str =
    "Couldn't open this file to send it. Check that you can open it.";
/// What the person sees for a folder, an app bundle or anything else that is not one file.
pub(super) const NOT_A_FILE: &str = "Only a single file can be sent, not a folder or an app.";
/// What the person sees when the disk has no room for the copy.
pub(super) const NO_DISK_SPACE: &str = "Not enough disk space to send this file.";
/// What the person sees when reading the file stopped part way (a disconnected drive or
/// network folder, a cloud file that is not on this Mac).
pub(super) const FILE_STOPPED_READING: &str =
    "Couldn't finish reading this file to send it. Check that it is available on this computer.";
/// What the person sees when the copy failed for any other reason.
pub(super) const COULD_NOT_PREPARE: &str = "Couldn't prepare this file to send it.";
/// What the person sees when the send could not be handed to Keybase.
pub(super) const COULD_NOT_START_SEND: &str = "Couldn't send this file to Keybase.";
/// What the person sees when Keybase took too long to accept the file; it may still send it.
pub(super) const KEYBASE_DID_NOT_ANSWER: &str =
    "Keybase didn't answer in time. Check the conversation before retrying.";

/// How long Keybase may take to accept a file before the send is shown as not sent.
const KEYBASE_ACCEPT_LIMIT: Duration = Duration::from_secs(120);
/// How long a copy may go without reading a single byte before it is given up, so one file on
/// a stalled drive cannot hold every later send. A slow copy that keeps reading is never cut.
/// As long as Keybase's own limit: the first read of a cloud file not yet on this Mac waits
/// for its download.
#[cfg(target_os = "macos")]
const COPY_STALL_LIMIT: Duration = KEYBASE_ACCEPT_LIMIT;

type Job = (AttachmentSendRequest, Sender<BackendEvent>);

/// Sends files one at a time, in the order they were asked for, off the main thread, so a
/// batch arrives in order and many large files are never copied at once.
#[derive(Default)]
pub(super) struct AttachmentQueue {
    jobs: Option<Sender<Job>>,
}

impl AttachmentQueue {
    /// Queues a send; returns the failure to show at once if it cannot be queued.
    pub(super) fn enqueue(
        &mut self,
        request: AttachmentSendRequest,
        pending: &Arc<Mutex<PendingOutboxSends>>,
        events: Sender<BackendEvent>,
    ) -> Vec<BackendEvent> {
        let pending = Arc::clone(pending);
        self.enqueue_with(request, events, move |request| {
            send_attachment_from_private_copy(request, &pending)
        })
    }

    /// `send` runs on the queue's own thread, one request at a time.
    fn enqueue_with(
        &mut self,
        request: AttachmentSendRequest,
        events: Sender<BackendEvent>,
        send: impl Fn(AttachmentSendRequest) -> Vec<BackendEvent> + Send + 'static,
    ) -> Vec<BackendEvent> {
        let mut job = (request, events);
        if let Some(jobs) = &self.jobs {
            match jobs.send(job) {
                Ok(()) => return Vec::new(),
                Err(mpsc::SendError(returned)) => job = returned,
            }
        }
        let (jobs, queue) = mpsc::channel::<Job>();
        let started = std::thread::Builder::new()
            .name("attachment-send".into())
            .spawn(move || {
                for (request, events) in queue {
                    for event in send_one(request, &send) {
                        if events.send(event).is_err() {
                            break;
                        }
                    }
                }
            });
        if started.is_err() {
            return failure(job.0, COULD_NOT_START_SEND);
        }
        match jobs.send(job) {
            Ok(()) => {
                self.jobs = Some(jobs);
                Vec::new()
            }
            Err(mpsc::SendError(job)) => failure(job.0, COULD_NOT_START_SEND),
        }
    }
}

/// One send; a crash inside it still ends as "not sent" rather than a send that never ends.
fn send_one(
    request: AttachmentSendRequest,
    send: &impl Fn(AttachmentSendRequest) -> Vec<BackendEvent>,
) -> Vec<BackendEvent> {
    let op_id = request.op_id.clone();
    let client_message_id = request.client_message_id.clone();
    catch_unwind(AssertUnwindSafe(|| send(request))).unwrap_or_else(|_| {
        tracing::warn!("a file send stopped unexpectedly");
        vec![BackendEvent::MessageSendFailed {
            op_id,
            client_message_id,
            error: COULD_NOT_START_SEND.to_string(),
        }]
    })
}

fn failure(request: AttachmentSendRequest, error: &str) -> Vec<BackendEvent> {
    vec![BackendEvent::MessageSendFailed {
        op_id: request.op_id,
        client_message_id: request.client_message_id,
        error: error.to_string(),
    }]
}

/// The words for a copy that failed, by kind only: the error itself may name the file.
fn copy_failure_words(kind: io::ErrorKind) -> &'static str {
    match kind {
        io::ErrorKind::NotFound => COULD_NOT_READ_FILE,
        io::ErrorKind::PermissionDenied => NOT_ALLOWED_TO_READ,
        io::ErrorKind::InvalidInput | io::ErrorKind::IsADirectory => NOT_A_FILE,
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => NO_DISK_SPACE,
        io::ErrorKind::TimedOut => FILE_STOPPED_READING,
        _ => COULD_NOT_PREPARE,
    }
}

pub(super) struct AttachmentSendRequest {
    pub op_id: OpId,
    pub client_message_id: ClientMessageId,
    pub raw_conversation_id: Vec<u8>,
    /// The file the person chose; the message shows it while it sends.
    pub local_path: String,
    pub filename: String,
    pub caption: String,
    pub client_prev: i64,
}

/// Hands the file to Keybase (on macOS, a private copy of it) and returns what happened.
/// Runs off the main thread: on macOS it reads the whole file.
pub(super) fn send_attachment_from_private_copy(
    request: AttachmentSendRequest,
    pending: &Mutex<PendingOutboxSends>,
) -> Vec<BackendEvent> {
    send_with(request, pending, private_copy, post_over_socket)
}

/// Only macOS can refuse the Keybase service a file the person can read (its per-app privacy
/// protection), so only there is a private copy made.
#[cfg(target_os = "macos")]
fn private_copy(source: &Path) -> io::Result<Option<PathBuf>> {
    use crate::util::upload_copies;
    copy_within_stall_limit(
        source.to_path_buf(),
        COPY_STALL_LIMIT,
        upload_copies::copy_for_sending,
        |copy| {
            upload_copies::remove_sending_copy(copy);
        },
    )
    .map(Some)
}

/// Elsewhere Keybase reads the person's own file, exactly as before: no copy, no folder.
#[cfg(not(target_os = "macos"))]
fn private_copy(_source: &Path) -> io::Result<Option<PathBuf>> {
    Ok(None)
}

/// Removes a private copy once its send has settled.
#[cfg(target_os = "macos")]
pub(super) fn remove_upload_copy(copy: &Path) {
    crate::util::upload_copies::remove_sending_copy(copy);
}

/// No copies are made outside macOS, so there is nothing to remove.
#[cfg(not(target_os = "macos"))]
pub(super) fn remove_upload_copy(_copy: &Path) {}

/// Runs `copy` on its own thread and gives it up once it has gone `stall_limit` without
/// copying a byte, so a file on a stalled drive cannot hold every later send. A copy given up
/// on removes what it made if it ever finishes.
#[cfg(any(target_os = "macos", test))]
fn copy_within_stall_limit(
    source: PathBuf,
    stall_limit: Duration,
    copy: impl FnOnce(&Path, &AtomicU64) -> io::Result<PathBuf> + Send + 'static,
    discard: impl FnOnce(&Path) + Send + 'static,
) -> io::Result<PathBuf> {
    let copied = Arc::new(AtomicU64::new(0));
    let (done, result) = mpsc::channel();
    let counter = Arc::clone(&copied);
    std::thread::Builder::new()
        .name("attachment-copy".into())
        .spawn(move || {
            let made = copy(&source, &counter);
            if let Err(mpsc::SendError(Ok(abandoned))) = done.send(made) {
                discard(&abandoned);
            }
        })?;
    let mut seen = 0;
    loop {
        match result.recv_timeout(stall_limit) {
            Ok(made) => return made,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let now = copied.load(Ordering::Relaxed);
                if now == seen {
                    // A copy that finished just now is used rather than left behind.
                    return match result.try_recv() {
                        Ok(made) => made,
                        Err(_) => Err(io::ErrorKind::TimedOut.into()),
                    };
                }
                seen = now;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("the copy stopped unexpectedly"));
            }
        }
    }
}

fn send_with(
    request: AttachmentSendRequest,
    pending: &Mutex<PendingOutboxSends>,
    copy: impl FnOnce(&Path) -> io::Result<Option<PathBuf>>,
    post: impl FnOnce(&AttachmentSendRequest, &Path) -> io::Result<Value>,
) -> Vec<BackendEvent> {
    let source = Path::new(&request.local_path);
    let upload_copy = match copy(source) {
        Ok(upload_copy) => upload_copy,
        Err(error) => {
            tracing::warn!(kind = ?error.kind(), "could not copy a file to send");
            return failure(request, copy_failure_words(error.kind()));
        }
    };
    let response = match post(&request, upload_copy.as_deref().unwrap_or(source)) {
        Ok(response) => response,
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            // Keybase may yet have taken the file: any copy stays for it (the start-up sweep
            // removes it later), and the person is told to look before sending it again.
            tracing::warn!("Keybase did not answer a file send in time");
            return failure(request, KEYBASE_DID_NOT_ANSWER);
        }
        Err(error) => {
            // Shown as before; Keybase's words may name the file, so only the kind is logged.
            tracing::warn!(kind = ?error.kind(), "Keybase refused a file to send");
            if let Some(copy) = &upload_copy {
                remove_upload_copy(copy);
            }
            let words = error.to_string();
            return failure(request, &words);
        }
    };
    let meta = PendingSendMeta {
        op_id: request.op_id.clone(),
        client_message_id: request.client_message_id.clone(),
        local_attachment_path: Some(request.local_path.clone()),
        upload_copy,
        command: None,
    };
    PendingOutboxSends::lock(pending)
        .acknowledge(&response, meta)
        .into_iter()
        .collect()
}

fn post_over_socket(request: &AttachmentSendRequest, file: &Path) -> io::Result<Value> {
    let path = socket_path().ok_or_else(|| io::Error::other("keybase socket unavailable"))?;
    let runtime = Builder::new_current_thread().enable_all().build()?;
    let upload_path = file.to_string_lossy().to_string();
    let post = async move {
        let transport = FramedMsgpackTransport::connect(&path).await?;
        let mut client = KeybaseRpcClient::new(transport);
        let inbox =
            fetch_inbox_for_conversation_id(&mut client, &request.raw_conversation_id).await?;
        let Some((tlf_name, _, tlf_public)) =
            extract_team_lookup_params_from_inbox_response(&inbox)
        else {
            return Err(io::Error::other("missing tlf metadata"));
        };
        call_post_file_attachment_nonblock(
            &mut client,
            &request.raw_conversation_id,
            &tlf_name,
            tlf_public,
            &upload_path,
            &request.filename,
            &request.caption,
            request.client_prev,
        )
        .await
    };
    runtime.block_on(async {
        tokio::time::timeout(KEYBASE_ACCEPT_LIMIT, post)
            .await
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
    })
}

#[cfg(test)]
#[path = "attachment_send_tests.rs"]
mod tests;
