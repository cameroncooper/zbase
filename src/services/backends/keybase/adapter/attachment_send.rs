//! Sends a file from a private copy, because the Keybase service opens attachments by path
//! from its own process and macOS may refuse it the person's own file.
use super::{
    BackendEvent, Builder, FramedMsgpackTransport, KeybaseRpcClient, PendingSendMeta,
    call_post_file_attachment_nonblock, extract_team_lookup_params_from_inbox_response,
    fetch_inbox_for_conversation_id, outbox::PendingOutboxSends, socket_path,
};
use crate::{
    state::ids::{ClientMessageId, OpId},
    util::upload_staging,
};
use rmpv::Value;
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
/// What the person sees when the copy failed for any other reason.
pub(super) const COULD_NOT_PREPARE: &str = "Couldn't prepare this file to send it.";
/// What the person sees when the send could not be handed to Keybase.
pub(super) const COULD_NOT_START_SEND: &str = "Couldn't send this file to Keybase.";
/// What the person sees when Keybase took too long to accept the file; it may still send it.
pub(super) const KEYBASE_DID_NOT_ANSWER: &str =
    "Keybase didn't answer in time. Check the conversation before retrying.";
/// What the person sees when the send can no longer be followed.
const COULD_NOT_TRACK_SEND: &str =
    "Could not track the Keybase send. Check the conversation before retrying.";

/// How long Keybase may take to accept a file before the send is shown as not sent.
const KEYBASE_ACCEPT_LIMIT: Duration = Duration::from_secs(120);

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

/// Copies the file privately, hands the copy to Keybase, and returns what happened.
/// Runs off the main thread: it reads the whole file.
pub(super) fn send_attachment_from_private_copy(
    request: AttachmentSendRequest,
    pending: &Mutex<PendingOutboxSends>,
) -> Vec<BackendEvent> {
    send_with(request, pending, file_keybase_reads, post_over_socket)
}

/// Only macOS can refuse the Keybase service a file the person can read (its per-app
/// privacy protection), so only there is a private copy made. Elsewhere Keybase reads the
/// person's own file as before, and no copy costs disk space or time; removing the "copy"
/// afterwards leaves such a path alone, because only copies in the private folder are removed.
fn file_keybase_reads(source: &Path) -> io::Result<PathBuf> {
    if cfg!(target_os = "macos") {
        upload_staging::copy_for_sending(source)
    } else {
        Ok(source.to_path_buf())
    }
}

fn send_with(
    request: AttachmentSendRequest,
    pending: &Mutex<PendingOutboxSends>,
    copy: impl FnOnce(&Path) -> io::Result<PathBuf>,
    post: impl FnOnce(&AttachmentSendRequest, &Path) -> io::Result<Value>,
) -> Vec<BackendEvent> {
    let upload_copy = match copy(Path::new(request.local_path.trim())) {
        Ok(upload_copy) => upload_copy,
        Err(error) => {
            tracing::warn!(kind = ?error.kind(), "could not copy a file to send");
            return failure(request, copy_failure_words(error.kind()));
        }
    };
    let response = match post(&request, &upload_copy) {
        Ok(response) => response,
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            // Keybase may yet have taken the file: its copy stays for it (the start-up sweep
            // removes it later), and the person is told to look before sending it again.
            tracing::warn!("Keybase did not answer a file send in time");
            return failure(request, KEYBASE_DID_NOT_ANSWER);
        }
        Err(error) => {
            // Keybase's error names the file, so only its kind is logged.
            tracing::warn!(kind = ?error.kind(), "Keybase refused a file to send");
            upload_staging::remove_sending_copy(&upload_copy);
            return failure(request, COULD_NOT_START_SEND);
        }
    };
    let meta = PendingSendMeta {
        op_id: request.op_id.clone(),
        client_message_id: request.client_message_id.clone(),
        local_attachment_path: Some(request.local_path.clone()),
        upload_copy: Some(upload_copy.clone()),
        command: None,
    };
    match pending.lock() {
        Ok(mut pending) => pending.acknowledge(&response, meta).into_iter().collect(),
        // Keybase took the file and may be reading the copy: it stays for the start-up sweep.
        Err(_) => failure(request, COULD_NOT_TRACK_SEND),
    }
}

fn post_over_socket(request: &AttachmentSendRequest, upload_copy: &Path) -> io::Result<Value> {
    let path = socket_path().ok_or_else(|| io::Error::other("keybase socket unavailable"))?;
    let runtime = Builder::new_current_thread().enable_all().build()?;
    let upload_path = upload_copy.to_string_lossy().to_string();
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
