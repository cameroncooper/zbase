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
    path::{Path, PathBuf},
    sync::Mutex,
};

/// What the person sees when the file could not be read to send it.
pub(super) const COULD_NOT_READ_FILE: &str =
    "Couldn't read this file to send it. It may have been moved or deleted.";
/// What the person sees when the send could not be handed to Keybase.
pub(super) const COULD_NOT_START_SEND: &str = "Couldn't send this file to Keybase.";
/// What the person sees when the send can no longer be followed.
const COULD_NOT_TRACK_SEND: &str =
    "Could not track the Keybase send. Check the conversation before retrying.";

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
    send_with(
        request,
        pending,
        upload_staging::copy_for_sending,
        post_over_socket,
    )
}

fn send_with(
    request: AttachmentSendRequest,
    pending: &Mutex<PendingOutboxSends>,
    copy: impl FnOnce(&Path) -> io::Result<PathBuf>,
    post: impl FnOnce(&AttachmentSendRequest, &Path) -> io::Result<Value>,
) -> Vec<BackendEvent> {
    let failed = |request: AttachmentSendRequest, error: &str| {
        vec![BackendEvent::MessageSendFailed {
            op_id: request.op_id,
            client_message_id: request.client_message_id,
            error: error.to_string(),
        }]
    };
    let upload_copy = match copy(Path::new(request.local_path.trim())) {
        Ok(upload_copy) => upload_copy,
        Err(error) => {
            tracing::warn!(kind = ?error.kind(), "could not copy a file to send");
            return failed(request, COULD_NOT_READ_FILE);
        }
    };
    let response = match post(&request, &upload_copy) {
        Ok(response) => response,
        Err(error) => {
            // Keybase's error names the file, so only its kind is logged.
            tracing::warn!(kind = ?error.kind(), "Keybase refused a file to send");
            upload_staging::remove_sending_copy(&upload_copy);
            return failed(request, COULD_NOT_START_SEND);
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
        Err(_) => {
            upload_staging::remove_sending_copy(&upload_copy);
            failed(request, COULD_NOT_TRACK_SEND)
        }
    }
}

fn post_over_socket(request: &AttachmentSendRequest, upload_copy: &Path) -> io::Result<Value> {
    let path = socket_path().ok_or_else(|| io::Error::other("keybase socket unavailable"))?;
    let runtime = Builder::new_current_thread().enable_all().build()?;
    let upload_path = upload_copy.to_string_lossy().to_string();
    runtime.block_on(async move {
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
    })
}

#[cfg(test)]
#[path = "attachment_send_tests.rs"]
mod tests;
