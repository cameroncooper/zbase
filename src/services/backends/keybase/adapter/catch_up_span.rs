//! Reads the messages a Catch me up summary covers from the Keybase service on
//! this computer: newest first, in pages, with `markAsRead` false and without
//! the attachment step that writes files to the cache. Nothing read here is
//! written anywhere; the answer goes straight to the window.
use super::*;
use crate::catch_up::controller::{SpanEntry, SpanError, SpanPage, would_travel};

/// Messages per call.
const SPAN_PAGE_SIZE: usize = 200;
/// Calls per span, so a stuck cursor cannot loop: 5,000 messages.
const SPAN_MAX_PAGES: usize = 25;
/// A time window's read stops after this many messages in a row older than
/// its start: message times come from Keybase and need not follow message
/// numbers, so one older message is not the start.
const OLDER_RUN_ENDS_READ: usize = 20;

/// The whole read, all pages, gives up after this; the panel then says the
/// messages could not be loaded rather than waiting forever.
const SPAN_DEADLINE: Duration = Duration::from_secs(90);

/// One answer to "give me the next page", as the page loop sees it.
pub(crate) enum PageAnswer {
    /// Keybase's raw answer to one page.
    Page(Value),
    /// The call failed.
    Failed,
    /// The read's overall deadline passed.
    PastDeadline,
}

// One argument per field of the `LoadCatchUpSpan` command it answers.
#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    sender: Sender<BackendEvent>,
    conversation: ProviderConversationRef,
    request: u64,
    after: Option<MessageId>,
    at_or_before: Option<MessageId>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    limit: usize,
) {
    let conversation_id = canonical_conversation_id_from_provider_ref(&conversation);
    // A panic inside the read still answers, so the panel never stays on
    // "Gathering messages…" with every later click refused.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        read_span(
            &conversation,
            &conversation_id,
            after,
            at_or_before,
            since_ms,
            until_ms,
            limit,
        )
    }))
    .unwrap_or_else(|_| {
        tracing::debug!("catch_up.span.read_stopped");
        Err(SpanError::CouldNotLoad)
    });
    let _ = sender.send(BackendEvent::CatchUpSpan {
        conversation_id,
        request,
        result,
    });
}

fn read_span(
    conversation: &ProviderConversationRef,
    conversation_id: &ConversationId,
    after: Option<MessageId>,
    at_or_before: Option<MessageId>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    limit: usize,
) -> Result<SpanPage, SpanError> {
    let could_not_load = |what: &str| {
        tracing::debug!(%what, "catch_up.span.could_not_start");
        SpanError::CouldNotLoad
    };
    let raw = provider_ref_to_conversation_id_bytes(conversation)
        .ok_or_else(|| could_not_load("conversation reference"))?;
    let path = socket_path().ok_or_else(|| could_not_load("keybase socket"))?;
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| could_not_load(&error.to_string()))?;
    let deadline = Instant::now() + SPAN_DEADLINE;
    let time_left = move || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
    };
    let connect_within = time_left().ok_or(SpanError::CouldNotLoad)?;
    let connected = runtime.block_on(tokio::time::timeout(
        connect_within,
        FramedMsgpackTransport::connect(&path),
    ));
    let transport = match connected {
        Ok(Ok(transport)) => transport,
        _ => return Err(could_not_load("connect")),
    };
    let mut client = KeybaseRpcClient::new(transport);
    let mut next_page = |cursor: Option<&[u8]>| {
        let Some(left) = time_left() else {
            return PageAnswer::PastDeadline;
        };
        match runtime.block_on(tokio::time::timeout(
            left,
            fetch_span_page(&mut client, &raw, cursor),
        )) {
            Ok(Ok(value)) => PageAnswer::Page(value),
            Ok(Err(error)) => {
                tracing::debug!(%error, "catch_up.span.page_failed");
                PageAnswer::Failed
            }
            Err(_) => PageAnswer::PastDeadline,
        }
    };
    read_span_range(
        conversation_id,
        after,
        at_or_before,
        since_ms,
        until_ms,
        limit,
        &mut next_page,
    )
}

/// The page loop: asks for pages, newest first, and gathers the messages of
/// the window until its start, its read point or the cap. A failed call or the
/// deadline passing is "could not load"; a time window that runs out of pages
/// before reaching any of its messages is "too far back"; one that runs out
/// after finding some sends them with "older ones were left out".
pub(crate) fn read_span_from(
    conversation_id: &ConversationId,
    after: Option<MessageId>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    limit: usize,
    next_page: &mut dyn FnMut(Option<&[u8]>) -> PageAnswer,
) -> Result<SpanPage, SpanError> {
    read_span_range(
        conversation_id,
        after,
        None,
        since_ms,
        until_ms,
        limit,
        next_page,
    )
}

/// `read_span_from`, also stopping a read of the messages since the read
/// point at an upper bound: a message newer than `at_or_before` is neither
/// taken nor counted against the cap, so a re-read covers exactly the range
/// a question counted.
pub(crate) fn read_span_range(
    conversation_id: &ConversationId,
    after: Option<MessageId>,
    at_or_before: Option<MessageId>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    limit: usize,
    next_page: &mut dyn FnMut(Option<&[u8]>) -> PageAnswer,
) -> Result<SpanPage, SpanError> {
    // A point that is not a message number would read as "no point" and send
    // the latest messages as if they were what was missed: refuse it instead.
    let after = match after {
        Some(id) => Some(id.0.parse::<u64>().map_err(|_| SpanError::CouldNotLoad)?),
        None => None,
    };
    let at_or_before = match at_or_before {
        Some(id) => Some(id.0.parse::<u64>().map_err(|_| SpanError::CouldNotLoad)?),
        None => None,
    };
    let mut collector = SpanCollector::new(
        conversation_id.clone(),
        after,
        at_or_before,
        since_ms,
        until_ms,
        limit,
    );
    let mut cursor: Option<Vec<u8>> = None;
    for _ in 0..SPAN_MAX_PAGES {
        let value = match next_page(cursor.as_deref()) {
            PageAnswer::Page(value) => value,
            PageAnswer::Failed | PageAnswer::PastDeadline => return Err(SpanError::CouldNotLoad),
        };
        let page = parse_span_page(&value, conversation_id);
        match collector.take(page) {
            Taken::More(next) => cursor = Some(next),
            Taken::Done => return Ok(collector.finish()),
        }
    }
    collector.out_of_pages()
}

/// One page, newest first, never marking anything read.
async fn fetch_span_page(
    client: &mut KeybaseRpcClient,
    raw_conversation_id: &[u8],
    next_cursor: Option<&[u8]>,
) -> io::Result<Value> {
    let mut pagination = vec![(Value::from("num"), Value::from(SPAN_PAGE_SIZE as i64))];
    if let Some(cursor) = next_cursor {
        pagination.push((Value::from("next"), Value::Binary(cursor.to_vec())));
    }
    client
        .call(
            CHAT_GET_THREAD_LOCAL,
            vec![Value::Map(vec![
                (
                    Value::from("conversationID"),
                    Value::Binary(raw_conversation_id.to_vec()),
                ),
                (
                    Value::from("reason"),
                    Value::from(GET_THREAD_REASON_FOREGROUND),
                ),
                (
                    Value::from("query"),
                    Value::Map(vec![(Value::from("markAsRead"), Value::from(false))]),
                ),
                (Value::from("pagination"), Value::Map(pagination)),
                (
                    Value::from("identifyBehavior"),
                    Value::from(IDENTIFY_BEHAVIOR_CHAT_GUI),
                ),
            ])],
        )
        .await
}

/// One raw message of a page, read on its own so every decision uses that
/// message's own server number and its own exploding flag.
struct SpanItem {
    /// The service's number for this item (an edit has its own, not its
    /// target's), used for the point and for ordering.
    server_id: u64,
    timestamp_ms: Option<i64>,
    /// The message as Zbase reads it; `None` for items that are never
    /// summarized (edits, reactions, deletions, link cards, unreadable ones).
    record: Option<MessageRecord>,
    exploding: bool,
}

/// A page as the span reads it.
#[derive(Default)]
struct SpanPageRead {
    items: Vec<SpanItem>,
    next_cursor: Option<Vec<u8>>,
    last: bool,
    /// The service answered offline, without a thread, or with something the
    /// read cannot vouch for: the span is not complete.
    unclear: bool,
}

/// Message kinds that carry no words of their own: an edit's new text is
/// already on the message it edits, and a reaction, deletion or link card is
/// never summarized. They still mark where the span is, by their own number.
fn never_summarized(message_type: Option<i64>) -> bool {
    matches!(
        message_type,
        Some(
            MESSAGE_TYPE_EDIT
                | MESSAGE_TYPE_REACTION
                | MESSAGE_TYPE_DELETE
                | MESSAGE_TYPE_DELETE_HISTORY
                | MESSAGE_TYPE_UNFURL
                | MESSAGE_TYPE_SEND_PAYMENT
                | MESSAGE_TYPE_REQUEST_PAYMENT
                | MESSAGE_TYPE_FLIP
                | MESSAGE_TYPE_PIN
        )
    )
}

/// Whether a valid message is exploding: ephemeral metadata in the client
/// header, or an `isEphemeral` / `etime` on the message.
fn is_exploding(valid: &Value) -> bool {
    let metadata = map_get_any(valid, &["clientHeader", "c"])
        .and_then(|header| map_get_any(header, &["em", "ephemeralMetadata"]))
        .is_some_and(|value| !matches!(value, Value::Nil));
    let flagged = map_get_any(valid, &["isEphemeral"]).and_then(as_bool) == Some(true);
    let etime = map_get_any(valid, &["etime"])
        .and_then(as_i64)
        .is_some_and(|time| time > 0);
    metadata || flagged || etime
}

fn parse_span_page(value: &Value, conversation_id: &ConversationId) -> SpanPageRead {
    let mut page = SpanPageRead::default();
    if map_get_any(value, &["offline"]).and_then(as_bool) == Some(true) {
        page.unclear = true;
        return page;
    }
    let Some(thread) = map_get_any(value, &["thread", "t"]) else {
        page.unclear = true;
        return page;
    };
    let pagination = map_get_any(thread, &["pagination", "p"]);
    if let Some(pagination) = pagination {
        page.next_cursor = map_get_any(pagination, &["next", "n"])
            .and_then(as_binary)
            .cloned();
        page.last = map_get_any(pagination, &["last", "l"])
            .and_then(as_bool)
            .unwrap_or(false);
    }
    let items: &[Value] = match map_get_any(thread, &["messages", "m"]) {
        Some(Value::Array(items)) => items,
        Some(Value::Nil) => &[],
        _ => {
            page.unclear = true;
            return page;
        }
    };
    if items.is_empty() && page.next_cursor.is_some() && !page.last {
        page.unclear = true;
    }
    // A full page with no word on whether more follow cannot be vouched for.
    if pagination.is_none() && items.len() >= SPAN_PAGE_SIZE {
        page.unclear = true;
    }
    for item in items {
        let Some(server_id) = extract_message_id_from_unboxed_message(item)
            .and_then(|id| id.0.parse::<u64>().ok())
            .filter(|id| *id > 0)
        else {
            page.unclear = true;
            continue;
        };
        let Some(valid) = extract_valid_message(item) else {
            // Only a message that is gone for good (exploded, expired, hidden)
            // is left out; one still being fetched or that failed to decrypt
            // for now means the span is not complete.
            if !matches!(
                history_envelope_disposition(item),
                EnvelopeDisposition::PermanentlyUnavailable(_)
            ) {
                page.unclear = true;
            }
            page.items.push(SpanItem {
                server_id,
                timestamp_ms: None,
                record: None,
                exploding: false,
            });
            continue;
        };
        let message_type =
            map_get_any(valid, &["messageBody", "b"]).and_then(message_type_from_message_body);
        let timestamp_ms = map_get_any(valid, &["serverHeader", "s"])
            .and_then(extract_message_timestamp_ms)
            .or_else(|| extract_message_timestamp_ms(valid));
        let record = if never_summarized(message_type) {
            None
        } else {
            span_record(valid, conversation_id, message_type)
        };
        page.items.push(SpanItem {
            server_id,
            timestamp_ms,
            record,
            exploding: is_exploding(valid),
        });
    }
    page
}

/// A message as the span sends it. What may travel is stated, not what may
/// not: the record is built from this message's own server header, client
/// header, body and sender only. Everything else the service attaches (the
/// quoted message of a reply, link cards, reactions, metadata) is never seen
/// by the parser, so its last-resort search for text in the message cannot
/// pick up another message's words. A
/// restricted bot's message is marked from the client header too, and a
/// message with nothing readable is not sent.
fn span_record(
    valid: &Value,
    conversation_id: &ConversationId,
    message_type: Option<i64>,
) -> Option<MessageRecord> {
    let reply_to = extract_reply_to_message_id(valid, map_get_any(valid, &["messageBody", "b"]));
    const ALLOWED: &[&str] = &[
        "serverHeader",
        "s",
        "clientHeader",
        "c",
        "messageBody",
        "b",
        "senderUsername",
        "su",
        "botUsername",
    ];
    let Value::Map(entries) = valid else {
        return None;
    };
    let own = Value::Map(
        entries
            .iter()
            .filter(|(key, _)| key.as_str().is_some_and(|key| ALLOWED.contains(&key)))
            .cloned()
            .collect(),
    );
    let mut record = parse_thread_message(&own, conversation_id, message_type)?;
    record.reply_to = reply_to;
    if record.bot_username.is_none()
        && map_get_any(valid, &["clientHeader", "c"])
            // Keybase's protocol names the restricted bot's id `b` in the
            // client header (chat1.MessageClientHeader.BotUID).
            .and_then(|header| map_get_any(header, &["b", "botUID", "botUid"]))
            .is_some_and(|uid| {
                !matches!(uid, Value::Nil) && as_binary(uid).is_none_or(|bytes| !bytes.is_empty())
            })
    {
        record.bot_username = Some("restricted bot".to_string());
    }
    let placeholder = record.source_text.as_deref() == Some(NON_TEXT_PLACEHOLDER_BODY);
    if placeholder && record.attachments.is_empty() && record.event.is_none() {
        return None;
    }
    Some(record)
}

enum Taken {
    More(Vec<u8>),
    Done,
}

/// Gathers pages newest first until the point, the window's start or the cap.
struct SpanCollector {
    conversation: ConversationId,
    after: Option<u64>,
    /// Newer messages than this are skipped, not counted.
    at_or_before: Option<u64>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    limit: usize,
    /// Messages taken that would be sent; only these count against the cap.
    sendable: usize,
    /// Messages in a row, so far, older than the window's start.
    older_run: usize,
    seen: HashSet<String>,
    page: SpanPage,
}

impl SpanCollector {
    fn new(
        conversation: ConversationId,
        after: Option<u64>,
        at_or_before: Option<u64>,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
        limit: usize,
    ) -> Self {
        Self {
            conversation,
            after,
            at_or_before,
            since_ms,
            until_ms,
            limit,
            sendable: 0,
            older_run: 0,
            seen: HashSet::new(),
            page: SpanPage {
                complete: true,
                ..SpanPage::default()
            },
        }
    }

    /// A time window has a start or an end; a window from the read point has
    /// neither and its times are never looked at.
    fn is_time_window(&self) -> bool {
        self.since_ms.is_some() || self.until_ms.is_some()
    }

    /// Takes one page; says whether to read the next one.
    fn take(&mut self, mut read: SpanPageRead) -> Taken {
        if read.unclear {
            self.page.complete = false;
            return Taken::Done;
        }
        read.items
            .sort_by_key(|item| std::cmp::Reverse(item.server_id));
        for item in read.items {
            // Arrived after the range a question counted: not read, not
            // counted against the cap.
            if self
                .at_or_before
                .is_some_and(|newest| item.server_id > newest)
            {
                continue;
            }
            if self.page.newest_message.is_none() {
                self.page.newest_message = Some(item.server_id);
            }
            if self.after.is_some_and(|after| item.server_id <= after) {
                return Taken::Done;
            }
            if self.is_time_window()
                && let Some(time) = item.timestamp_ms
            {
                if self.since_ms.is_some_and(|since| time < since) {
                    // Older than the window: never taken, and a long enough
                    // run of them is its start.
                    self.older_run += 1;
                    if self.older_run >= OLDER_RUN_ENDS_READ {
                        return Taken::Done;
                    }
                    continue;
                }
                self.older_run = 0;
                // Arrived after the window was chosen: not in it, not counted.
                if self.until_ms.is_some_and(|until| time >= until) {
                    continue;
                }
            }
            let Some(record) = item.record else {
                continue;
            };
            if self.is_time_window() {
                // A message whose time cannot be read is never taken into a
                // time window.
                let inside = record.timestamp_ms.is_some_and(|time| {
                    self.since_ms.is_none_or(|since| time >= since)
                        && self.until_ms.is_none_or(|until| time < until)
                });
                if !inside {
                    continue;
                }
            }
            if !self.seen.insert(record.id.0.clone()) {
                continue;
            }
            let entry = SpanEntry {
                author_username: record.author_id.0.clone(),
                exploding: item.exploding,
                record,
            };
            let sendable = would_travel(&self.conversation, &entry);
            if sendable && self.sendable >= self.limit {
                if self.is_time_window() || self.after.is_none() {
                    // Full: the newest are kept and the older ones left unread
                    // (a time window, or the whole conversation, which has no
                    // point to count a gap from).
                    self.page.older_left_out = true;
                } else {
                    // The cap stopped the read: say how big the gap is.
                    self.note_gap();
                }
                return Taken::Done;
            }
            if sendable {
                self.sendable += 1;
            }
            self.page.entries.push(entry);
        }
        match read.next_cursor {
            Some(next) if !read.last => Taken::More(next),
            _ => Taken::Done,
        }
    }

    fn note_gap(&mut self) {
        if let (Some(after), Some(newest)) = (self.after, self.page.newest_message) {
            self.page.total_about = Some(newest.saturating_sub(after) as usize);
        }
    }

    /// The page limit stopped the read before the window's start. From the
    /// point, the newest messages go with "of about N". A time window that
    /// found some of its messages sends them as the newest, with "older ones
    /// were left out"; one that found none cannot say what is in it.
    fn out_of_pages(mut self) -> Result<SpanPage, SpanError> {
        if self.after.is_some() {
            self.note_gap();
        } else if self.is_time_window() {
            if self.sendable == 0 {
                return Err(SpanError::TooFarBack);
            }
            self.page.older_left_out = true;
        } else if self.sendable > 0 {
            // The whole conversation: no point to count a gap from, so the
            // older messages are said to be left out.
            self.page.older_left_out = true;
        }
        Ok(self.finish())
    }

    /// Oldest first, as the controller reads it.
    fn finish(mut self) -> SpanPage {
        self.page.entries.reverse();
        self.page
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::message::MessageSendState;

    fn conv() -> ConversationId {
        ConversationId::new("kb_conv:test")
    }

    fn record(id: u64, time: i64) -> MessageRecord {
        MessageRecord {
            id: MessageId::new(id.to_string()),
            conversation_id: conv(),
            author_id: UserId::new("alice"),
            bot_username: None,
            reply_to: None,
            thread_root_id: None,
            timestamp_ms: Some(time),
            event: None,
            link_previews: Vec::new(),
            permalink: String::new(),
            fragments: Vec::new(),
            source_text: Some(format!("message {id}")),
            attachments: Vec::new(),
            reactions: Vec::new(),
            thread_reply_count: 0,
            send_state: MessageSendState::Sent,
            edited: None,
        }
    }

    fn item(id: u64, time: i64) -> SpanItem {
        SpanItem {
            server_id: id,
            timestamp_ms: Some(time),
            record: Some(record(id, time)),
            exploding: false,
        }
    }

    fn page(items: Vec<SpanItem>, more: bool) -> SpanPageRead {
        SpanPageRead {
            items,
            next_cursor: more.then(|| vec![1]),
            last: !more,
            unclear: false,
        }
    }

    fn collector(after: Option<u64>, since: Option<i64>, limit: usize) -> SpanCollector {
        SpanCollector::new(conv(), after, None, since, None, limit)
    }

    fn done(taken: Taken) -> bool {
        matches!(taken, Taken::Done)
    }

    fn ids(page: &SpanPage) -> Vec<String> {
        page.entries
            .iter()
            .map(|entry| entry.record.id.0.clone())
            .collect()
    }

    #[test]
    fn stops_at_the_point_and_leaves_it_out() {
        let mut collector = collector(Some(14), None, 400);
        let items = (10..=17).map(|id| item(id, id as i64)).collect();
        assert!(done(collector.take(page(items, true))));
        let page = collector.finish();
        assert_eq!(ids(&page), ["15", "16", "17"]);
        assert!(page.complete);
        assert_eq!(page.newest_message, Some(17));
        assert_eq!(page.total_about, None);
    }

    /// A re-read of an open question covers exactly the range it counted:
    /// messages newer than its newest are neither taken nor counted against
    /// the cap, and the gap is measured inside the range.
    #[test]
    fn an_upper_bound_keeps_newer_messages_out_of_the_cap() {
        let mut collector = SpanCollector::new(conv(), Some(100), Some(130), None, None, 5);
        // 200 messages arrived after the question; 130 was its newest.
        assert!(done(
            collector.take(page((101..=330).map(|id| item(id, 0)).collect(), true))
        ));
        let page = collector.finish();
        assert_eq!(ids(&page), ["126", "127", "128", "129", "130"]);
        assert_eq!(page.newest_message, Some(130));
        assert_eq!(page.total_about, Some(30));
        assert!(page.complete);
    }

    #[test]
    fn a_range_with_nothing_newer_reads_as_before() {
        let mut bounded = SpanCollector::new(conv(), Some(2), Some(9), None, None, 400);
        let mut plain = collector(Some(2), None, 400);
        for collector in [&mut bounded, &mut plain] {
            collector.take(page((1..=9).map(|id| item(id, 0)).collect(), false));
        }
        assert_eq!(ids(&bounded.finish()), ids(&plain.finish()));
    }

    #[test]
    fn carries_on_across_pages_until_the_point() {
        let mut collector = collector(Some(2), None, 400);
        assert!(!done(
            collector.take(page((6..=9).map(|id| item(id, 0)).collect(), true))
        ));
        assert!(done(
            collector.take(page((1..=5).map(|id| item(id, 0)).collect(), true))
        ));
        assert_eq!(
            ids(&collector.finish()),
            ["3", "4", "5", "6", "7", "8", "9"]
        );
    }

    #[test]
    fn the_cap_keeps_the_newest_and_says_how_big_the_gap_was() {
        let mut collector = collector(Some(100), None, 3);
        assert!(done(
            collector.take(page((101..=600).map(|id| item(id, 0)).collect(), true))
        ));
        let page = collector.finish();
        assert_eq!(ids(&page), ["598", "599", "600"]);
        assert_eq!(page.total_about, Some(500));
    }

    /// Only messages that would be sent count against the cap, so "Last 50"
    /// means 50 sent, however many joins and events sit between them.
    #[test]
    fn the_cap_counts_only_messages_that_would_be_sent() {
        let mut collector = collector(None, None, 2);
        let mut items = Vec::new();
        for id in (1..=6).rev() {
            let mut item = item(id, 0);
            if id % 2 == 0 {
                item.record.as_mut().unwrap().event = Some(ChatEvent::MemberJoined);
            }
            items.push(item);
        }
        collector.take(page(items, false));
        let page = collector.finish();
        let sent = page
            .entries
            .iter()
            .filter(|entry| would_travel(&conv(), entry))
            .count();
        assert_eq!(sent, 2);
        assert_eq!(ids(&page), ["2", "3", "4", "5", "6"]);
    }

    /// A window's read ends after a run of messages older than its start,
    /// never at the first one: a few older messages among newer ones are
    /// skipped and the newer ones after them still count.
    #[test]
    fn a_time_window_ends_after_a_run_of_older_messages() {
        let mut collector = collector(None, Some(50), 400);
        let mut items = vec![item(100, 60)];
        items.extend((0..5).map(|k| item(99 - k, 40)));
        items.push(item(90, 55));
        assert!(!done(collector.take(page(items, true))));
        let older: Vec<SpanItem> = (0..OLDER_RUN_ENDS_READ as u64)
            .map(|k| item(80 - k, 10))
            .collect();
        assert!(done(collector.take(page(older, true))));
        assert_eq!(ids(&collector.finish()), ["90", "100"]);
    }

    /// A message with no readable time is never taken into a time window.
    #[test]
    fn a_time_window_never_takes_a_message_without_a_time() {
        let mut collector = collector(None, Some(50), 400);
        let mut untimed = item(3, 0);
        untimed.timestamp_ms = None;
        untimed.record.as_mut().unwrap().timestamp_ms = None;
        assert!(done(
            collector.take(page(vec![untimed, item(2, 60)], false))
        ));
        assert_eq!(ids(&collector.finish()), ["2"]);
    }

    /// The end is exclusive, and messages at or after it are skipped without
    /// counting against the cap.
    #[test]
    fn a_time_window_leaves_out_messages_at_or_after_its_end() {
        let mut collector = SpanCollector::new(conv(), None, None, Some(50), Some(70), 2);
        let items = vec![
            item(5, 90),
            item(4, 70),
            item(3, 69),
            item(2, 60),
            item(1, 40),
        ];
        assert!(done(collector.take(page(items, false))));
        let page = collector.finish();
        assert_eq!(ids(&page), ["2", "3"]);
        assert!(!page.older_left_out);
    }

    /// The review's case: message 100 explodes, someone edits it at 420, and
    /// the edit lands on an earlier page than the original. The edit is never
    /// summarized and the original keeps its own exploding flag, so the new
    /// words never travel.
    #[test]
    fn an_edited_exploding_message_never_travels_across_pages() {
        let raw_page = |messages: Vec<Value>, more: bool| {
            let mut thread = vec![(Value::from("messages"), Value::Array(messages))];
            thread.push((
                Value::from("pagination"),
                Value::Map(vec![
                    (Value::from("next"), Value::Binary(vec![1])),
                    (Value::from("last"), Value::from(!more)),
                ]),
            ));
            Value::Map(vec![(Value::from("thread"), Value::Map(thread))])
        };
        let first = raw_page(
            vec![
                raw_message(450, 1, "hello", false, None),
                raw_message(420, 3, "secret edited", true, Some(100)),
            ],
            true,
        );
        let second = raw_page(
            vec![
                raw_message(101, 1, "older", false, None),
                raw_message(100, 1, "secret edited", true, None),
            ],
            false,
        );
        let mut collector = collector(Some(10), None, 400);
        assert!(!done(collector.take(parse_span_page(&first, &conv()))));
        assert!(done(collector.take(parse_span_page(&second, &conv()))));
        let page = collector.finish();
        assert!(page.complete);
        let sent: Vec<String> = page
            .entries
            .iter()
            .filter(|entry| would_travel(&conv(), entry))
            .map(|entry| entry.record.id.0.clone())
            .collect();
        assert_eq!(sent, ["101", "450"]);
        assert!(
            page.entries
                .iter()
                .all(|entry| entry.record.id.0 != "100" || entry.exploding)
        );
    }

    /// An edit of an old message (below the point) does not end the span:
    /// the point is compared with the edit's own number.
    #[test]
    fn an_edit_of_an_old_message_does_not_stop_the_span() {
        let raw = Value::Map(vec![(
            Value::from("thread"),
            Value::Map(vec![(
                Value::from("messages"),
                Value::Array(vec![
                    raw_message(300, 1, "new", false, None),
                    raw_message(250, 3, "fixed typo", false, Some(10)),
                    raw_message(100, 1, "still missed", false, None),
                    raw_message(50, 1, "already read", false, None),
                ]),
            )]),
        )]);
        let mut collector = collector(Some(50), None, 400);
        assert!(done(collector.take(parse_span_page(&raw, &conv()))));
        assert_eq!(ids(&collector.finish()), ["100", "300"]);
    }

    #[test]
    fn exploding_is_read_from_each_message() {
        let raw = Value::Map(vec![(
            Value::from("thread"),
            Value::Map(vec![(
                Value::from("messages"),
                Value::Array(vec![
                    raw_message(1, 1, "a", false, None),
                    raw_message(2, 1, "b", true, None),
                ]),
            )]),
        )]);
        let read = parse_span_page(&raw, &conv());
        let flags: Vec<(u64, bool)> = read
            .items
            .iter()
            .map(|item| (item.server_id, item.exploding))
            .collect();
        assert_eq!(flags, [(1, false), (2, true)]);
    }

    /// Keybase's own names (chat1.MessageClientHeader): a restricted bot's id
    /// is `b` in the client header, so such a message is marked and never
    /// sent; payments, payment requests, coin flips and pins carry no
    /// message text and are never summarized.
    #[test]
    fn restricted_bots_payments_and_flips_never_travel() {
        let with_bot = |id: i64| {
            let Value::Map(mut outer) = raw_message(id, 1, "bot-only words", false, None) else {
                unreachable!()
            };
            if let Value::Map(valid) = &mut outer[0].1 {
                for (key, value) in valid.iter_mut() {
                    if key.as_str() == Some("clientHeader") {
                        *value = Value::Map(vec![(Value::from("b"), Value::Binary(vec![7, 7, 7]))]);
                    }
                }
            }
            Value::Map(outer)
        };
        let of_kind = |id: i64, kind: i64| {
            Value::Map(vec![(
                Value::from("valid"),
                Value::Map(vec![
                    (
                        Value::from("serverHeader"),
                        Value::Map(vec![
                            (Value::from("messageID"), Value::from(id)),
                            (Value::from("messageType"), Value::from(kind)),
                        ]),
                    ),
                    (Value::from("clientHeader"), Value::Map(vec![])),
                    (
                        Value::from("messageBody"),
                        Value::Map(vec![(Value::from("messageType"), Value::from(kind))]),
                    ),
                    (Value::from("senderUsername"), Value::from("alice")),
                ]),
            )])
        };
        let raw = Value::Map(vec![(
            Value::from("thread"),
            Value::Map(vec![(
                Value::from("messages"),
                Value::Array(vec![
                    with_bot(1),
                    of_kind(2, 14),
                    of_kind(3, 15),
                    of_kind(4, 17),
                    of_kind(5, 18),
                    raw_message(6, 1, "plain", false, None),
                ]),
            )]),
        )]);
        let read = parse_span_page(&raw, &conv());
        assert!(!read.unclear);
        let bot = read.items.iter().find(|item| item.server_id == 1).unwrap();
        assert!(
            bot.record
                .as_ref()
                .is_none_or(|record| record.bot_username.is_some()),
            "a restricted bot's message is marked"
        );
        for id in 2..=5 {
            let item = read.items.iter().find(|item| item.server_id == id);
            assert!(
                item.is_none_or(|item| item.record.is_none()),
                "type of message {id} is never summarized"
            );
        }
        let plain = read.items.iter().find(|item| item.server_id == 6).unwrap();
        assert!(plain.record.is_some());
    }

    /// Offline, no thread, a page with no messages but more to come, or a
    /// message still being fetched: the span is not complete, so the panel
    /// says it could not load instead of "nothing missed".
    #[test]
    fn an_unclear_answer_is_never_a_complete_span() {
        let cases = [
            Value::Map(vec![(Value::from("offline"), Value::from(true))]),
            Value::Map(vec![]),
            Value::Map(vec![(
                Value::from("thread"),
                Value::Map(vec![
                    (Value::from("messages"), Value::Array(Vec::new())),
                    (
                        Value::from("pagination"),
                        Value::Map(vec![(Value::from("next"), Value::Binary(vec![1]))]),
                    ),
                ]),
            )]),
            Value::Map(vec![(
                Value::from("thread"),
                Value::Map(vec![(
                    Value::from("messages"),
                    Value::Array(vec![Value::Map(vec![(
                        Value::from("placeholder"),
                        Value::Map(vec![(Value::from("messageID"), Value::from(5))]),
                    )])]),
                )]),
            )]),
        ];
        for raw in cases {
            let mut collector = collector(Some(1), None, 400);
            assert!(done(collector.take(parse_span_page(&raw, &conv()))));
            assert!(!collector.finish().complete);
        }
    }

    /// An image sent as a reply, with no caption,
    /// carries the quoted message inside it. The quoted words never become
    /// the image's text; the reply is still marked as a reply.
    #[test]
    fn a_reply_never_carries_the_quoted_message_s_words() {
        let quoted = raw_message(90, 1, "secret quoted words", true, None);
        let image = Value::Map(vec![(
            Value::from("valid"),
            Value::Map(vec![
                (
                    Value::from("serverHeader"),
                    Value::Map(vec![(Value::from("messageID"), Value::from(120))]),
                ),
                (
                    Value::from("messageBody"),
                    Value::Map(vec![
                        (Value::from("messageType"), Value::from(2)),
                        (
                            Value::from("attachment"),
                            Value::Map(vec![(
                                Value::from("object"),
                                Value::Map(vec![
                                    (Value::from("filename"), Value::from("photo.jpg")),
                                    (Value::from("title"), Value::from("")),
                                ]),
                            )]),
                        ),
                    ]),
                ),
                (Value::from("senderUsername"), Value::from("alice")),
                (Value::from("replyTo"), quoted),
            ]),
        )]);
        let raw = Value::Map(vec![(
            Value::from("thread"),
            Value::Map(vec![(Value::from("messages"), Value::Array(vec![image]))]),
        )]);
        let read = parse_span_page(&raw, &conv());
        let record = read.items[0].record.as_ref().expect("the image is kept");
        let text = format!("{:?} {:?}", record.source_text, record.fragments);
        assert!(!text.contains("secret quoted words"), "{text}");
        assert_eq!(record.reply_to, Some(MessageId::new("90")));
    }

    /// A message that failed to load for now makes the span incomplete; one
    /// that exploded for good is left out.
    #[test]
    fn a_message_that_failed_for_now_is_never_skipped_silently() {
        let error = |exploded: bool| {
            let mut fields = vec![(Value::from("messageID"), Value::from(120))];
            if exploded {
                fields.push((Value::from("isEphemeral"), Value::from(true)));
                fields.push((Value::from("errType"), Value::from(4)));
                fields.push((Value::from("explodedBy"), Value::from("bob")));
            }
            Value::Map(vec![(Value::from("error"), Value::Map(fields))])
        };
        let page_with = |item: Value| {
            Value::Map(vec![(
                Value::from("thread"),
                Value::Map(vec![(Value::from("messages"), Value::Array(vec![item]))]),
            )])
        };
        assert!(parse_span_page(&page_with(error(false)), &conv()).unclear);
        assert!(!parse_span_page(&page_with(error(true)), &conv()).unclear);
    }

    /// A busy window past the cap keeps the newest and says older ones were
    /// left out.
    #[test]
    fn a_time_window_past_the_cap_says_older_ones_were_left_out() {
        let mut collector = collector(None, Some(10), 3);
        assert!(done(collector.take(page(
            (1..=8).rev().map(|id| item(id + 10, 20)).collect(),
            true,
        ))));
        let page = collector.finish();
        assert_eq!(ids(&page), ["16", "17", "18"]);
        assert!(page.complete);
        assert!(page.older_left_out);
        assert_eq!(page.total_about, None);
    }

    /// The whole conversation (no point, no times) past the cap keeps the
    /// newest and says older ones were left out.
    #[test]
    fn the_whole_conversation_past_the_cap_says_older_ones_were_left_out() {
        let mut collector = collector(None, None, 3);
        assert!(done(collector.take(page(
            (1..=8).rev().map(|id| item(id, 0)).collect(),
            true,
        ))));
        let page = collector.finish();
        assert_eq!(ids(&page), ["6", "7", "8"]);
        assert!(page.older_left_out);
    }

    #[test]
    fn running_out_of_pages_is_said() {
        let mut from_point = collector(Some(100), None, 400);
        from_point.take(page((900..=1000).map(|id| item(id, 0)).collect(), true));
        let page = from_point.out_of_pages().expect("from the point");
        assert!(page.complete);
        assert_eq!(page.total_about, Some(900));

        let mut found_some = collector(None, Some(0), 400);
        found_some.take(page_of(10));
        let page = found_some.out_of_pages().expect("some were found");
        assert!(page.complete);
        assert!(page.older_left_out);

        let mut found_none = collector(None, Some(100), 400);
        found_none.take(page_of(10));
        assert_eq!(
            found_none.out_of_pages().map(|page| page.entries.len()),
            Err(SpanError::TooFarBack)
        );
    }

    fn page_of(count: u64) -> SpanPageRead {
        page((1..=count).map(|id| item(id, 10)).collect(), true)
    }

    #[test]
    fn an_empty_last_page_finishes_the_span() {
        let mut collector = collector(Some(1), None, 400);
        assert!(done(collector.take(page(Vec::new(), false))));
        let page = collector.finish();
        assert!(page.complete);
        assert!(page.entries.is_empty());
    }

    /// A raw item as the service sends it: `kind` 1 is text, 3 an edit of
    /// `edit_of`.
    fn raw_message(id: i64, kind: i64, text: &str, exploding: bool, edit_of: Option<i64>) -> Value {
        let body = if kind == 3 {
            Value::Map(vec![
                (Value::from("messageType"), Value::from(3)),
                (
                    Value::from("edit"),
                    Value::Map(vec![
                        (Value::from("messageID"), Value::from(edit_of.unwrap_or(0))),
                        (Value::from("body"), Value::from(text)),
                    ]),
                ),
            ])
        } else {
            Value::Map(vec![
                (Value::from("messageType"), Value::from(1)),
                (
                    Value::from("text"),
                    Value::Map(vec![(Value::from("body"), Value::from(text))]),
                ),
            ])
        };
        let mut client_header = vec![];
        if exploding {
            client_header.push((
                Value::from("em"),
                Value::Map(vec![(Value::from("l"), Value::from(3600))]),
            ));
        }
        Value::Map(vec![(
            Value::from("valid"),
            Value::Map(vec![
                (
                    Value::from("serverHeader"),
                    Value::Map(vec![(Value::from("messageID"), Value::from(id))]),
                ),
                (Value::from("clientHeader"), Value::Map(client_header)),
                (Value::from("messageBody"), body),
                (Value::from("senderUsername"), Value::from("alice")),
            ]),
        )])
    }
}
