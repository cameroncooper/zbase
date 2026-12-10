//! Retry for a file that did not send: it is sent again from the file the person chose.
use super::*;
use crate::domain::{attachment::AttachmentSource, message::MessageRecord};

/// What the person sees when a failed file cannot be sent again from where it was chosen.
pub(super) const FILE_CANNOT_BE_RESENT: &str =
    "Couldn't send this file again. Attach it again to send it.";

/// What Retry does for a failed message that carries a file. A message with a file never
/// falls through to the text retry, which would post its caption alone.
#[derive(Debug)]
pub(super) enum AttachmentRetry {
    /// Send the same file again.
    Resend(UiAction),
    /// The file it was sent from is not known; say so.
    CannotResend,
    /// Not a failed message; nothing to do.
    NotFailed,
}

impl AppWindow {
    /// What Retry does for this message if it carries a file; `None` for a message without
    /// one. It is looked for wherever a failed message shows: the conversation and the open
    /// thread.
    pub(super) fn failed_attachment_retry(
        &self,
        message_id: &MessageId,
    ) -> Option<AttachmentRetry> {
        self.models
            .timeline
            .rows
            .iter()
            .find_map(|row| match row {
                crate::models::timeline_model::TimelineRow::Message(message_row)
                    if message_row.message.id == *message_id =>
                {
                    Some(&message_row.message)
                }
                _ => None,
            })
            .or_else(|| {
                self.models
                    .thread_pane
                    .replies
                    .iter()
                    .find(|message| message.id == *message_id)
            })
            .and_then(|message| {
                failed_attachment_retry_action(message, &self.models.timeline.conversation_id)
            })
    }
}

/// A failed message with a file is sent again from the same file, with the same caption and
/// in the same place (the conversation, or the thread it replied in). A thread reply is sent
/// into the open conversation, so one from any other conversation is not resent.
pub(super) fn failed_attachment_retry_action(
    message: &MessageRecord,
    open_conversation: &ConversationId,
) -> Option<AttachmentRetry> {
    let attachment = message.attachments.first()?;
    if message.send_state != MessageSendState::Failed {
        return Some(AttachmentRetry::NotFailed);
    }
    let Some(AttachmentSource::LocalPath(local_path)) = &attachment.source else {
        return Some(AttachmentRetry::CannotResend);
    };
    if local_path.trim().is_empty()
        || (message.thread_root_id.is_some() && message.conversation_id != *open_conversation)
    {
        return Some(AttachmentRetry::CannotResend);
    }
    // The caption exactly as typed; mentions, links and emoji survive. Older messages without
    // it fall back to their plain text.
    let caption = message.source_text.clone().unwrap_or_else(|| {
        message
            .fragments
            .iter()
            .filter_map(|fragment| match fragment {
                MessageFragment::Text(value)
                | MessageFragment::InlineCode(value)
                | MessageFragment::Code { text: value, .. }
                | MessageFragment::Quote(value) => Some(value.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    let key = match &message.thread_root_id {
        Some(root) => DraftKey::Thread(root.clone()),
        None => DraftKey::Conversation(message.conversation_id.clone()),
    };
    Some(AttachmentRetry::Resend(UiAction::SendAttachment {
        key,
        local_path: local_path.clone(),
        filename: attachment.name.clone(),
        caption: caption.trim().to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        attachment::AttachmentSummary,
        ids::{ConversationId, UserId},
    };

    fn failed_file_message(caption: &str) -> MessageRecord {
        MessageRecord {
            bot_username: None,
            id: MessageId::new("local:7"),
            conversation_id: ConversationId::new("kb_conv:abc"),
            author_id: UserId::new("alice_example"),
            reply_to: None,
            thread_root_id: None,
            timestamp_ms: None,
            event: None,
            link_previews: vec![],
            permalink: String::new(),
            fragments: if caption.is_empty() {
                vec![]
            } else {
                vec![MessageFragment::Text(caption.into())]
            },
            source_text: None,
            attachments: vec![AttachmentSummary {
                name: "made-up plan.pdf".into(),
                source: Some(AttachmentSource::LocalPath(
                    "/Users/someone/Downloads/made-up plan.pdf".into(),
                )),
                ..AttachmentSummary::default()
            }],
            reactions: vec![],
            thread_reply_count: 0,
            send_state: MessageSendState::Failed,
            edited: None,
        }
    }

    /// Retry with the message's own conversation open.
    fn retry(message: &MessageRecord) -> Option<AttachmentRetry> {
        failed_attachment_retry_action(message, &ConversationId::new("kb_conv:abc"))
    }

    fn resend(message: &MessageRecord) -> UiAction {
        match retry(message) {
            Some(AttachmentRetry::Resend(action)) => action,
            other => panic!("a failed file gets a resend, got {other:?}"),
        }
    }

    #[test]
    fn retry_sends_the_same_file_again_with_its_caption() {
        let UiAction::SendAttachment {
            key,
            local_path,
            filename,
            caption,
        } = resend(&failed_file_message("for Monday"))
        else {
            panic!("a resend is a file send");
        };
        assert_eq!(
            key,
            DraftKey::Conversation(ConversationId::new("kb_conv:abc"))
        );
        assert_eq!(local_path, "/Users/someone/Downloads/made-up plan.pdf");
        assert_eq!(filename, "made-up plan.pdf");
        assert_eq!(caption, "for Monday");
    }

    #[test]
    fn retry_keeps_the_caption_exactly_as_typed() {
        let mut message = failed_file_message("hi");
        message.source_text = Some("@bob see :tada: https://example.test".into());
        assert!(matches!(
            resend(&message),
            UiAction::SendAttachment { caption, .. }
                if caption == "@bob see :tada: https://example.test"
        ));
    }

    #[test]
    fn retry_of_a_file_without_a_caption_still_resends_it() {
        // Before this, Retry on a file with no caption did nothing at all.
        resend(&failed_file_message(""));
    }

    #[test]
    fn retry_of_a_thread_reply_stays_in_its_thread() {
        let mut message = failed_file_message("");
        message.thread_root_id = Some(MessageId::new("41"));
        assert!(matches!(
            resend(&message),
            UiAction::SendAttachment { key: DraftKey::Thread(root), .. } if root == MessageId::new("41")
        ));
    }

    #[test]
    fn a_thread_reply_is_never_resent_into_another_conversation() {
        // A thread reply goes to the open conversation; root 41 there is another thread.
        let mut message = failed_file_message("the caption");
        message.thread_root_id = Some(MessageId::new("41"));
        assert!(matches!(
            failed_attachment_retry_action(&message, &ConversationId::new("kb_conv:other")),
            Some(AttachmentRetry::CannotResend)
        ));
    }

    #[test]
    fn a_message_without_a_file_is_left_to_the_text_retry() {
        let mut text_only = failed_file_message("hello");
        text_only.attachments.clear();
        assert!(retry(&text_only).is_none());
    }

    #[test]
    fn a_message_with_any_file_never_falls_back_to_sending_its_caption_alone() {
        let sources = [
            Some(AttachmentSource::Url("https://example.test/x".into())),
            Some(AttachmentSource::LocalPath("   ".into())),
            None,
        ];
        for source in sources {
            let mut message = failed_file_message("the caption");
            message.attachments[0].source = source.clone();
            assert!(
                matches!(retry(&message), Some(AttachmentRetry::CannotResend)),
                "{source:?}"
            );
        }
    }

    #[test]
    fn a_file_that_did_not_fail_is_not_resent() {
        for state in [MessageSendState::Sent, MessageSendState::Pending] {
            let mut message = failed_file_message("the caption");
            message.send_state = state;
            assert!(matches!(retry(&message), Some(AttachmentRetry::NotFailed)));
        }
    }
}
