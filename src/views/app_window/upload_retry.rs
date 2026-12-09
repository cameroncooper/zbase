//! Retry for a file that did not send: it is sent again from the file the person chose.
use super::*;
use crate::domain::{attachment::AttachmentSource, message::MessageRecord};

impl AppWindow {
    /// The resend for a failed message that carries a file, if it is one.
    pub(super) fn failed_attachment_retry(&self, message_id: &MessageId) -> Option<UiAction> {
        self.models.timeline.rows.iter().find_map(|row| match row {
            crate::models::timeline_model::TimelineRow::Message(message_row)
                if message_row.message.id == *message_id =>
            {
                failed_attachment_retry_action(&message_row.message)
            }
            _ => None,
        })
    }
}

/// A failed message with a file is sent again from the same file, with the same caption and
/// in the same place (the conversation, or the thread it replied in).
pub(super) fn failed_attachment_retry_action(message: &MessageRecord) -> Option<UiAction> {
    if message.send_state != MessageSendState::Failed {
        return None;
    }
    let attachment = message.attachments.first()?;
    let Some(AttachmentSource::LocalPath(local_path)) = &attachment.source else {
        return None;
    };
    if local_path.trim().is_empty() {
        return None;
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
    Some(UiAction::SendAttachment {
        key,
        local_path: local_path.clone(),
        filename: attachment.name.clone(),
        caption: caption.trim().to_string(),
    })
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

    #[test]
    fn retry_sends_the_same_file_again_with_its_caption() {
        let message = failed_file_message("for Monday");
        let Some(UiAction::SendAttachment {
            key,
            local_path,
            filename,
            caption,
        }) = failed_attachment_retry_action(&message)
        else {
            panic!("a failed file gets a resend");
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
            failed_attachment_retry_action(&message),
            Some(UiAction::SendAttachment { caption, .. })
                if caption == "@bob see :tada: https://example.test"
        ));
    }

    #[test]
    fn retry_of_a_file_without_a_caption_still_resends_it() {
        // Before this, Retry on a file with no caption did nothing at all.
        assert!(failed_attachment_retry_action(&failed_file_message("")).is_some());
    }

    #[test]
    fn retry_of_a_thread_reply_stays_in_its_thread() {
        let mut message = failed_file_message("");
        message.thread_root_id = Some(MessageId::new("41"));
        assert!(matches!(
            failed_attachment_retry_action(&message),
            Some(UiAction::SendAttachment { key: DraftKey::Thread(root), .. }) if root == MessageId::new("41")
        ));
    }

    #[test]
    fn only_a_failed_message_with_a_local_file_is_resent() {
        let mut sent = failed_file_message("");
        sent.send_state = MessageSendState::Sent;
        assert!(failed_attachment_retry_action(&sent).is_none());
        let mut pending = failed_file_message("");
        pending.send_state = MessageSendState::Pending;
        assert!(failed_attachment_retry_action(&pending).is_none());
        let mut text_only = failed_file_message("hello");
        text_only.attachments.clear();
        assert!(failed_attachment_retry_action(&text_only).is_none());
        let mut remote = failed_file_message("");
        remote.attachments[0].source = Some(AttachmentSource::Url("https://example.test/x".into()));
        assert!(failed_attachment_retry_action(&remote).is_none());
    }
}
