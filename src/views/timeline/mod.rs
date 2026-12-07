use crate::domain::github_pr::GithubLinkPreview;
use crate::views::typography;
pub(crate) mod layout_anchor;
use crate::util::emoji_aliases::{normalize_emoji_alias, standard_emoji_for_alias};
mod reply_context;
use super::quick_react_placement::{BUTTON_SIZE, HoverGeometry, toolbar_size};
use crate::{
    domain::{
        affinity::Affinity,
        attachment::{AttachmentKind, AttachmentSource},
        ids::{MessageId, UserId},
        message::{BroadcastKind, LinkPreview, MessageFragment, MessageSendState},
    },
    models::overlay_model::{ReactionGlyph, ReactionHoverContent},
    models::timeline_model::{
        EventSpan, InlineEmojiRender, MessageReactionRender, MessageRow, QuickReactRecent,
        SystemEventIcon, ThreadSummary, TimelineModel, TimelineRow,
    },
    state::state::UploadProgress,
    util::formatting::{
        compact_date_label, message_full_timestamp, message_time_label, message_timestamp_label,
    },
    views::{
        CUSTOM_EMOJI_EMOJI_ONLY_SIZE_PX, CUSTOM_EMOJI_INLINE_SIZE_PX,
        CUSTOM_EMOJI_REACTION_SIZE_PX, accent, accent_soft, activity_icon,
        app_window::{AppWindow, video_preview_cache_key},
        arrow_left_icon, arrow_right_icon, attachment_display_label, attachment_header_row,
        attachment_image_source, attachment_lightbox_source,
        avatar::{Avatar, default_avatar_background},
        border, clipboard_icon, copy_icon, danger, display_image_source, format_duration_ms,
        github_pr_preview::render_github_pr_preview,
        github_stack_preview::render_github_stack_preview,
        glass_surface_dark, hash_icon,
        inline_markdown::{InlineMarkdownConfig, apply_inline_markdown, remap_source_byte_range},
        link, media_frame, mono_font_family, mono_font_size, new_messages, panel_alt_bg, panel_bg,
        pencil_icon, pin_icon, play_icon, plus_icon,
        scaled_image::Fit,
        selectable_text::{
            InlineAttachment, LinkRange, SelectableText, StyledRange, resolve_selectable_text,
            resolve_selectable_text_inline, resolve_selectable_text_with_attachments,
        },
        shell_border, sliders_icon, subtle_surface, text_primary, text_secondary, thread_icon,
        tint, trash_icon,
        truncated_line::{Segment, TruncatedLine},
        warning, warning_soft,
    },
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Bounds, Context, Entity, FontWeight, ImageSource, InteractiveElement, IntoElement,
    LayoutId, ListState, ObjectFit, ParentElement, Pixels, RenderImage, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Window, canvas, deferred, div, img, list, px,
    relative, rgb, svg,
};
pub(crate) use reply_context::message_excerpt;
use reply_context::{ReplyContext, cached_reply_context};
use std::{borrow::Cow, collections::HashMap, sync::Arc};

#[derive(Clone)]
struct HoveredMessageBoundsReporter {
    owner: gpui_kit::WeakEntity<AppWindow>,
    message_id: crate::domain::ids::MessageId,
    is_thread: bool,
}

impl gpui_kit::IntoElement for HoveredMessageBoundsReporter {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl gpui_kit::Element for HoveredMessageBoundsReporter {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui_kit::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui_kit::GlobalElementId>,
        _inspector_id: Option<&gpui_kit::InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui_kit::App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = gpui_kit::Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, std::iter::empty(), cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui_kit::GlobalElementId>,
        _inspector_id: Option<&gpui_kit::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut gpui_kit::App,
    ) -> Self::PrepaintState {
        let viewport = window.viewport_size();
        let viewport_size = gpui_kit::size(f32::from(viewport.width), f32::from(viewport.height));
        let owner = self.owner.clone();
        let message_id = self.message_id.clone();
        let is_thread = self.is_thread;
        let bounds = Bounds::new(
            gpui_kit::point(f32::from(bounds.origin.x), f32::from(bounds.origin.y)),
            gpui_kit::size(f32::from(bounds.size.width), f32::from(bounds.size.height)),
        );
        let _ = owner.update(cx, |this, cx| {
            this.record_hovered_message_layout(message_id, is_thread, bounds, viewport_size, cx);
        });
    }

    fn paint(
        &mut self,
        _id: Option<&gpui_kit::GlobalElementId>,
        _inspector_id: Option<&gpui_kit::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        _window: &mut Window,
        _cx: &mut gpui_kit::App,
    ) {
    }
}

#[derive(Default)]
pub struct TimelineList;

const ROW_RENDER_CACHE_MAX_ENTRIES: usize = 512;

pub const QUICK_REACT_EMOJI: &[(&str, &str)] = &[
    ("+1", "\u{1F44D}"),
    ("heart", "\u{2764}\u{FE0F}"),
    ("joy", "\u{1F602}"),
    ("tada", "\u{1F389}"),
    ("eyes", "\u{1F440}"),
];

#[derive(Default)]
pub(crate) struct TimelineRowRenderCache {
    entries: HashMap<usize, TimelineRowRenderCacheEntry>,
    use_tick: u64,
}

struct TimelineRowRenderCacheEntry {
    row_ptr: usize,
    last_used_tick: u64,
    memo: MessageRenderMemo,
}

struct MessageRenderMemo {
    text_segments: Vec<Option<Vec<InlineTextSegment>>>,
    sorted_reactions: Vec<MessageReactionRender>,
    reply_context: Option<ReplyContext>,
}

impl TimelineRowRenderCache {
    pub(crate) fn invalidate(&mut self) {
        self.entries.clear();
        self.use_tick = 0;
    }

    fn memo_for_message<'a>(
        &'a mut self,
        row_index: usize,
        row: &TimelineRow,
        message: &crate::domain::message::MessageRecord,
        timeline: &TimelineModel,
    ) -> &'a MessageRenderMemo {
        self.use_tick = self.use_tick.wrapping_add(1);
        let row_ptr = row as *const TimelineRow as usize;
        let tick = self.use_tick;

        let needs_rebuild = self
            .entries
            .get(&row_index)
            .is_none_or(|entry| entry.row_ptr != row_ptr);

        if needs_rebuild {
            self.entries.insert(
                row_index,
                TimelineRowRenderCacheEntry {
                    row_ptr,
                    last_used_tick: tick,
                    memo: MessageRenderMemo::build(message, timeline),
                },
            );
            self.evict_lru_if_needed();
        }

        let entry = self
            .entries
            .get_mut(&row_index)
            .expect("timeline row render cache entry exists");
        entry.last_used_tick = tick;
        &entry.memo
    }

    fn drop_row(&mut self, row_index: usize) {
        self.entries.remove(&row_index);
    }

    fn evict_lru_if_needed(&mut self) {
        while self.entries.len() > ROW_RENDER_CACHE_MAX_ENTRIES {
            let Some((&oldest_index, _)) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used_tick)
            else {
                break;
            };
            self.entries.remove(&oldest_index);
        }
    }
}

impl MessageRenderMemo {
    fn build(message: &crate::domain::message::MessageRecord, timeline: &TimelineModel) -> Self {
        let text_segments = message
            .fragments
            .iter()
            .map(|fragment| match fragment {
                MessageFragment::Text(text) => Some(inline_text_segments(text)),
                _ => None,
            })
            .collect();

        let mut sorted_reactions = timeline
            .reaction_index
            .get(&message.id)
            .cloned()
            .unwrap_or_default();
        sorted_reactions.sort_by(|left, right| left.emoji.cmp(&right.emoji));

        Self {
            text_segments,
            sorted_reactions,
            reply_context: cached_reply_context(message, timeline),
        }
    }
}

impl TimelineList {
    pub fn render(
        &self,
        timeline: &TimelineModel,
        list_state: &ListState,
        reduced_motion: bool,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        div()
            .flex_1()
            .min_h(px(0.))
            .id("timeline-scroll")
            .flex()
            .flex_col()
            .gap_1()
            .overflow_hidden()
            .child({
                let owner = cx.weak_entity();
                div()
                    .relative()
                    .size_full()
                    .min_h(px(0.))
                    // Anchor before the list remeasures rows, while bottom-distance
                    // still describes the previous layout. This also covers async
                    // preview/image growth with an unchanged viewport.
                    .child(
                        canvas(
                            move |_, _, cx| {
                                let _ = owner.update(cx, |this, _| {
                                    this.anchor_timeline_before_layout();
                                });
                            },
                            |_, _, _, _| (),
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .child(
                        gpui_kit::base::ScrollBounce::new(
                            gpui_kit::SharedString::from(format!(
                                "timeline-bounce-{}",
                                timeline.conversation_id.0
                            )),
                            list_state,
                            list(
                                list_state.clone(),
                                cx.processor(|this, ix: usize, _window, cx| {
                                    this.render_timeline_row_virtualized(ix, cx)
                                }),
                            )
                            .h_full()
                            .w_full(),
                        )
                        .enabled(
                            gpui_kit::base::ScrollBounce::enabled_by_default() && !reduced_motion,
                        )
                        .on_scroll({
                            let owner = cx.weak_entity();
                            move |window, cx| {
                                let _ =
                                    owner.update(cx, |this, cx| this.timeline_scrolled(window, cx));
                            }
                        }),
                    )
            })
            .into_any_element()
    }

    pub(crate) fn render_row(
        timeline: &TimelineModel,
        row: &TimelineRow,
        video_render_cache: &HashMap<String, Arc<RenderImage>>,
        code_highlight_cache: &mut crate::views::code_highlight::CodeHighlightCache,
        selectable_texts: &mut HashMap<String, Entity<SelectableText>>,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        Self::render_row_inner(
            timeline,
            row,
            None,
            true,
            false,
            None,
            None,
            false,
            video_render_cache,
            code_highlight_cache,
            selectable_texts,
            cx,
        )
    }

    pub(crate) fn render_thread_row(
        timeline: &TimelineModel,
        row: &TimelineRow,
        thread_media_max_width: f32,
        video_render_cache: &HashMap<String, Arc<RenderImage>>,
        code_highlight_cache: &mut crate::views::code_highlight::CodeHighlightCache,
        selectable_texts: &mut HashMap<String, Entity<SelectableText>>,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        Self::render_row_inner(
            timeline,
            row,
            None,
            false,
            true,
            Some(thread_media_max_width),
            None,
            false,
            video_render_cache,
            code_highlight_cache,
            selectable_texts,
            cx,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the explicit inputs of this existing view API."
    )]
    pub(crate) fn render_row_cached(
        timeline: &TimelineModel,
        row_index: usize,
        row: &TimelineRow,
        row_render_cache: &mut TimelineRowRenderCache,
        find_query: Option<&str>,
        compact: bool,
        video_render_cache: &HashMap<String, Arc<RenderImage>>,
        code_highlight_cache: &mut crate::views::code_highlight::CodeHighlightCache,
        selectable_texts: &mut HashMap<String, Entity<SelectableText>>,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        if let TimelineRow::Message(message_row) = row {
            let message_memo =
                row_render_cache.memo_for_message(row_index, row, &message_row.message, timeline);
            return Self::render_row_inner(
                timeline,
                row,
                Some(message_memo),
                true,
                false,
                None,
                find_query,
                compact,
                video_render_cache,
                code_highlight_cache,
                selectable_texts,
                cx,
            );
        }

        row_render_cache.drop_row(row_index);
        Self::render_row_inner(
            timeline,
            row,
            None,
            true,
            false,
            None,
            find_query,
            compact,
            video_render_cache,
            code_highlight_cache,
            selectable_texts,
            cx,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the explicit inputs of this existing view API."
    )]
    fn render_row_inner(
        timeline: &TimelineModel,
        row: &TimelineRow,
        message_memo: Option<&MessageRenderMemo>,
        show_thread_reply_badge: bool,
        is_thread: bool,
        thread_media_max_width: Option<f32>,
        find_query: Option<&str>,
        compact: bool,
        video_render_cache: &HashMap<String, Arc<RenderImage>>,
        code_highlight_cache: &mut crate::views::code_highlight::CodeHighlightCache,
        selectable_texts: &mut HashMap<String, Entity<SelectableText>>,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        let row_element = match row {
            TimelineRow::DateDivider(label) => day_divider(label, compact),
            TimelineRow::UnreadDivider(label) => new_messages_divider(label, compact),
            TimelineRow::SystemEvent(row) => {
                let row_identity = format!("{:p}", row);
                let icon = match row.icon {
                    SystemEventIcon::Join => arrow_right_icon(text_secondary()),
                    SystemEventIcon::Leave => arrow_left_icon(text_secondary()),
                    SystemEventIcon::Add => plus_icon(text_secondary()),
                    SystemEventIcon::Remove => activity_icon(text_secondary()),
                    SystemEventIcon::Pin => pin_icon(text_secondary()),
                    SystemEventIcon::Description => hash_icon(text_secondary()),
                    SystemEventIcon::Settings => sliders_icon(text_secondary()),
                    SystemEventIcon::Info => activity_icon(text_secondary()),
                };
                let span_elements: Vec<AnyElement> = row
                    .spans
                    .iter()
                    .enumerate()
                    .map(|(span_idx, span)| match span {
                        EventSpan::Actor(name) => div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(name.clone())
                            .into_any_element(),
                        EventSpan::Text(text) => div().child(text.clone()).into_any_element(),
                        EventSpan::ChannelLink {
                            channel_name,
                            team_name,
                            conv_id,
                        } => {
                            let label = format!("#{channel_name}");
                            let name = channel_name.clone();
                            let team = team_name.clone();
                            let target_conv_id = conv_id.clone();
                            div()
                                .id(SharedString::from(format!(
                                    "channel-link-{row_identity}-{span_idx}-{channel_name}"
                                )))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(accent()))
                                .cursor(gpui_kit::CursorStyle::PointingHand)
                                .flex()
                                .items_center()
                                .hover(|s| s.underline())
                                .on_mouse_move(cx.listener(|this, _, _, cx| {
                                    this.clear_hovered_message_immediate(cx);
                                    cx.stop_propagation();
                                }))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.navigate_to_channel_link(
                                        &name,
                                        team.as_deref(),
                                        target_conv_id.as_ref(),
                                        window,
                                        cx,
                                    );
                                    cx.stop_propagation();
                                }))
                                .child(label)
                                .into_any_element()
                        }
                        EventSpan::UserLink(user_id) => {
                            let label = user_id.0.clone();
                            let uid = user_id.clone();
                            div()
                                .id(SharedString::from(format!(
                                    "user-link-{row_identity}-{span_idx}-{}",
                                    user_id.0
                                )))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(accent()))
                                .cursor(gpui_kit::CursorStyle::PointingHand)
                                .hover(|s| s.underline())
                                .on_mouse_move(cx.listener(|this, _, _, cx| {
                                    this.clear_hovered_message_immediate(cx);
                                    cx.stop_propagation();
                                }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_user_profile_card(uid.clone(), cx);
                                    cx.stop_propagation();
                                }))
                                .child(label)
                                .into_any_element()
                        }
                    })
                    .collect();
                div()
                    .w_full()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_1()
                    .px_4()
                    .child(icon)
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_0p5()
                            .text_size(typography::caption())
                            .text_color(rgb(text_secondary()))
                            .children(span_elements),
                    )
                    .into_any_element()
            }
            TimelineRow::LoadingIndicator(label) => div()
                .w_full()
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap_2()
                .py_1()
                .px_4()
                .text_size(typography::caption())
                .text_color(rgb(text_secondary()))
                .child(activity_icon(accent()))
                .child(label.clone())
                .into_any_element(),
            TimelineRow::Message(message_row) => {
                let is_last_message = timeline
                    .rows
                    .iter()
                    .rev()
                    .find_map(|r| {
                        if let TimelineRow::Message(m) = r {
                            Some(&m.message.id)
                        } else {
                            None
                        }
                    })
                    .is_some_and(|last_id| last_id == &message_row.message.id);
                Self::render_message_row(
                    timeline,
                    message_row,
                    message_memo,
                    show_thread_reply_badge,
                    is_thread,
                    thread_media_max_width,
                    is_last_message,
                    find_query,
                    video_render_cache,
                    code_highlight_cache,
                    selectable_texts,
                    cx,
                )
            }
        };

        div()
            .w_full()
            .min_w(px(0.))
            .child(row_element)
            .into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the explicit inputs of this existing view API."
    )]
    fn render_message_row(
        timeline: &TimelineModel,
        row: &MessageRow,
        message_memo: Option<&MessageRenderMemo>,
        show_thread_reply_badge: bool,
        is_thread: bool,
        thread_media_max_width: Option<f32>,
        is_last_message: bool,
        find_query: Option<&str>,
        video_render_cache: &HashMap<String, Arc<RenderImage>>,
        code_highlight_cache: &mut crate::views::code_highlight::CodeHighlightCache,
        selectable_texts: &mut HashMap<String, Entity<SelectableText>>,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        // Day dividers carry the date in the main timeline; the thread pane has none.
        let timestamp = if is_thread {
            message_timestamp_label(row.message.timestamp_ms)
        } else {
            message_time_label(row.message.timestamp_ms)
        };
        let author_user_id = row.author.id.clone();
        let is_hovered = timeline
            .hovered_message_id
            .as_ref()
            .is_some_and(|id| id == &row.message.id)
            && timeline.hovered_message_is_thread == Some(is_thread);
        let is_main_thread_reply = !is_thread && row.message.reply_to.is_some();
        let show_header = row.show_header || is_main_thread_reply || is_thread;
        let sending = row.message.send_state == MessageSendState::Pending
            && !timeline.upload_progress.contains_key(&row.message.id);
        let mut content = div().flex_1().min_w(px(0.)).flex().flex_col().gap_0p5();

        if show_header {
            let is_you = timeline
                .current_user_id
                .as_ref()
                .is_some_and(|current_user_id| {
                    current_user_id.0.eq_ignore_ascii_case(&row.author.id.0)
                });
            // The tooltip carries the name the header leaves out.
            let shown_name = row.author.shown_name().to_string();
            let author_tooltip = [
                row.author.other_name(),
                (row.author.affinity == Affinity::Positive && !is_you)
                    .then(|| format!("You follow {shown_name}")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            let mut header_children = vec![
                div()
                    .id(SharedString::from(format!(
                        "timeline-author-name-{}",
                        row.message.id.0
                    )))
                    .when(!author_tooltip.is_empty(), |name| {
                        name.tooltip(crate::views::tooltip::TextTooltip::single_line(
                            author_tooltip,
                        ))
                    })
                    .on_click(cx.listener({
                        let author_user_id = author_user_id.clone();
                        move |this, _, _, cx| {
                            this.open_user_profile_card(author_user_id.clone(), cx);
                        }
                    }))
                    .on_mouse_move(hold_message_hover(&row.message.id, is_thread, cx))
                    .cursor(gpui_kit::CursorStyle::PointingHand)
                    .text_size(typography::body())
                    // Bold, so each turn is anchored by its name rather than
                    // by whitespace alone.
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(text_primary()))
                    .child(shown_name.clone())
                    .into_any_element(),
            ];
            if timeline.bot_user_ids.contains(&row.author.id) {
                header_children.push(crate::views::badge(
                    "Bot",
                    crate::views::panel_alt_bg(),
                    text_secondary(),
                ));
            }
            if !is_you
                && let Some(marker) = crate::views::identity_marker(
                    SharedString::from(format!("timeline-author-identity-{}", row.message.id.0)),
                    row.author.affinity,
                    &shown_name,
                    false,
                )
            {
                header_children.push(marker);
            }
            header_children.push(
                div()
                    .id(SharedString::from(format!(
                        "timeline-timestamp-{}-{}",
                        row.message.id.0, is_thread
                    )))
                    .text_size(typography::caption())
                    .text_color(rgb(text_secondary()))
                    .when_some(
                        row.message.timestamp_ms.and_then(message_full_timestamp),
                        |label, full| {
                            let edited_at = row
                                .message
                                .edited
                                .as_ref()
                                .and_then(|edit| edit.edited_at_ms)
                                .map(|edited_ms| message_time_label(Some(edited_ms)));
                            let tooltip = match edited_at {
                                Some(edited_at) => format!("{full} · Edited {edited_at}"),
                                None => full,
                            };
                            label.tooltip(crate::views::tooltip::TextTooltip::single_line(tooltip))
                        },
                    )
                    .child(timestamp)
                    .into_any_element(),
            );
            if sending {
                header_children.push(pending_clock(&row.message.id.0));
            }
            content = content.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    // Tighter than the default, so the name sits close to the
                    // message under it.
                    .line_height(typography::font_px(18.))
                    .children(header_children),
            );
        }

        if let Some(username) = &row.message.bot_username {
            content = content.child(
                div()
                    .text_xs()
                    .text_color(rgb(text_secondary()))
                    .child(format!("Shared with @{username}")),
            );
        }

        if !is_thread && let Some(reply_to_id) = &row.message.reply_to {
            let thread_target = row
                .message
                .thread_root_id
                .clone()
                .unwrap_or_else(|| reply_to_id.clone());

            let reply_context = message_memo
                .map(|memo| memo.reply_context.clone())
                .unwrap_or_else(|| cached_reply_context(&row.message, timeline));
            let reply_indicator = render_reply_quote(
                &row.message.id.0,
                reply_context,
                cx.listener(move |this, _, window, cx| {
                    this.open_thread(thread_target.clone(), window, cx);
                }),
                hold_message_hover(&row.message.id, is_thread, cx),
            );

            content = content.child(reply_indicator);
        }

        let is_highlighted = timeline.highlighted_message_id.as_ref() == Some(&row.message.id)
            || timeline.editing_message_id.as_ref() == Some(&row.message.id);
        let hover_geometry = (|| {
            if !is_hovered {
                return None;
            }
            Some(HoverGeometry {
                container: timeline.hovered_message_bounds?,
                viewport: timeline.hovered_message_viewport_size?,
                has_header: show_header,
                is_last_message,
            })
        })();
        content = content.child(Self::render_message(
            &row.message,
            is_highlighted,
            find_query,
            &timeline.affinity_index,
            timeline.current_user_id.as_ref(),
            &timeline.emoji_index,
            &timeline.emoji_source_index,
            &timeline.reaction_index,
            show_thread_reply_badge,
            timeline.thread_summaries.get(&row.message.id),
            (timeline.clipped_thread_root_id.as_ref() == Some(&row.message.id))
                .then_some(row.author.shown_name()),
            is_thread,
            thread_media_max_width,
            is_last_message,
            hover_geometry,
            row.message.edited.is_some(),
            video_render_cache,
            message_memo,
            timeline.quick_react_recent.as_ref(),
            timeline.upload_progress.get(&row.message.id).copied(),
            code_highlight_cache,
            selectable_texts,
            cx,
        ));

        let hover_msg_id = row.message.id.clone();
        let row_wrapper = if show_header {
            let hover_msg_id_for_anchor = row.message.id.clone();
            let right_click_msg_id = row.message.id.clone();
            div()
                .id(SharedString::from(format!(
                    "timeline-row-{}",
                    row.message.id.0
                )))
                .on_mouse_move(
                    cx.listener(move |this, _: &gpui_kit::MouseMoveEvent, _, cx| {
                        this.clear_reaction_hover_tooltip(cx);
                        this.set_hovered_message(hover_msg_id_for_anchor.clone(), is_thread, cx);
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_down(
                    gpui_kit::MouseButton::Right,
                    cx.listener(move |this, _: &gpui_kit::MouseDownEvent, _, cx| {
                        this.set_hovered_message(right_click_msg_id.clone(), is_thread, cx);
                        cx.stop_propagation();
                    }),
                )
                .w_full()
                .min_w(px(0.))
                .px_4()
                .flex()
                .gap(px(AVATAR_TEXT_GAP_PX))
                .items_start()
                // A new author block: air above the name separates one turn
                // from the last; the bold name does the rest.
                .pt(px(TURN_GAP_PX))
                .when(
                    is_hovered
                        && !is_highlighted
                        && timeline.open_thread_root_id.as_ref() != Some(&row.message.id),
                    |d| d.bg(tint(panel_alt_bg(), 0.25)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "timeline-author-avatar-{}",
                            row.message.id.0
                        )))
                        .cursor(gpui_kit::CursorStyle::PointingHand)
                        .on_mouse_move(hold_message_hover(&row.message.id, is_thread, cx))
                        .on_click(cx.listener({
                            let author_user_id = author_user_id.clone();
                            move |this, _, _, cx| {
                                this.open_user_profile_card(author_user_id.clone(), cx);
                            }
                        }))
                        .flex_shrink_0()
                        // Just above the cap height of the author name: a flat
                        // edge level with the glyphs reads as sitting too low.
                        .mt(px(2.))
                        .child(Avatar::render(
                            &row.author.display_name,
                            row.author.avatar_asset.as_deref(),
                            32.,
                            default_avatar_background(&row.author.display_name),
                            text_primary(),
                        )),
                )
                .child(content)
        } else {
            let hover_msg_id_for_anchor = hover_msg_id;
            let right_click_msg_id = row.message.id.clone();
            div()
                .id(SharedString::from(format!(
                    "timeline-row-{}",
                    row.message.id.0
                )))
                .on_mouse_move(
                    cx.listener(move |this, _: &gpui_kit::MouseMoveEvent, _, cx| {
                        this.clear_reaction_hover_tooltip(cx);
                        this.set_hovered_message(hover_msg_id_for_anchor.clone(), is_thread, cx);
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_down(
                    gpui_kit::MouseButton::Right,
                    cx.listener(move |this, _: &gpui_kit::MouseDownEvent, _, cx| {
                        this.set_hovered_message(right_click_msg_id.clone(), is_thread, cx);
                        cx.stop_propagation();
                    }),
                )
                .w_full()
                .min_w(px(0.))
                .px_4()
                .flex()
                .gap(px(AVATAR_TEXT_GAP_PX))
                .items_start()
                .when(
                    is_hovered
                        && !is_highlighted
                        && timeline.open_thread_root_id.as_ref() != Some(&row.message.id),
                    |d| d.bg(tint(panel_alt_bg(), 0.25)),
                )
                // A continuation has no time to sit beside, so its clock sits
                // in the avatar column, level with the first line.
                .child(
                    div()
                        .w(px(32.))
                        .flex_shrink_0()
                        .flex()
                        .justify_end()
                        .pt(px(5.))
                        .when(sending, |gutter| {
                            gutter.child(pending_clock(&row.message.id.0))
                        }),
                )
                .child(content)
        };
        // The root of the thread open in the right pane stays marked, so the
        // pane's context is visible in the channel too.
        let open_thread_parent =
            !is_thread && timeline.open_thread_root_id.as_ref() == Some(&row.message.id);
        row_wrapper
            .when(open_thread_parent, |row| {
                row.relative()
                    .bg(tint(
                        accent(),
                        if crate::views::is_dark_theme() {
                            0.14
                        } else {
                            0.08
                        },
                    ))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(2.))
                            .bg(rgb(accent())),
                    )
            })
            .into_any_element()
    }

    fn mention_colors_for_user(
        affinity_index: &HashMap<UserId, Affinity>,
        current_user_id: Option<&UserId>,
        user_id: &UserId,
    ) -> (u32, u32) {
        super::mention_colors_for_user(affinity_index, current_user_id, user_id)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the explicit inputs of this existing view API."
    )]
    fn render_message(
        message: &crate::domain::message::MessageRecord,
        highlighted: bool,
        find_query: Option<&str>,
        affinity_index: &HashMap<UserId, Affinity>,
        current_user_id: Option<&UserId>,
        emoji_index: &HashMap<String, InlineEmojiRender>,
        emoji_source_index: &HashMap<String, InlineEmojiRender>,
        reaction_index: &HashMap<crate::domain::ids::MessageId, Vec<MessageReactionRender>>,
        show_thread_reply_badge: bool,
        thread_summary: Option<&ThreadSummary>,
        clipped_parent_author: Option<&str>,
        is_thread: bool,
        thread_media_max_width: Option<f32>,
        _is_last_message: bool,
        hover_geometry: Option<HoverGeometry>,
        show_edited_badge: bool,
        video_render_cache: &HashMap<String, Arc<RenderImage>>,
        message_memo: Option<&MessageRenderMemo>,
        quick_react_recent: Option<&QuickReactRecent>,
        upload_progress: Option<UploadProgress>,
        code_highlight_cache: &mut crate::views::code_highlight::CodeHighlightCache,
        selectable_texts: &mut HashMap<String, Entity<SelectableText>>,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        let image_attachment_message = !message.attachments.is_empty()
            && message
                .attachments
                .iter()
                .all(|attachment| attachment.kind == AttachmentKind::Image);

        let media_link_only_message = !image_attachment_message
            && crate::views::is_media_link_only_message(&message.fragments, &message.link_previews);
        // "(edited)" follows the last line of text when the message ends in text;
        // otherwise it gets a line of its own under the content.
        let edited_inline = show_edited_badge
            && !image_attachment_message
            && !media_link_only_message
            && message.fragments.last().is_some_and(is_inline_fragment)
            && !message_is_emoji_only(&message.fragments, !message.attachments.is_empty());

        div()
            .id(SharedString::from(format!(
                "timeline-message-{}",
                message.id.0
            )))
            .w_full()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .items_start()
            .gap_0p5()
            .when(highlighted, |container| {
                container.rounded_md().bg(tint(accent_soft(), 0.55))
            })
            // Pending text fades in place, still readable; a clock by the time
            // says why. An uploading attachment shows its progress bar at full
            // strength instead.
            .when(
                message.send_state == MessageSendState::Pending && upload_progress.is_none(),
                |container| container.opacity(PENDING_MESSAGE_OPACITY),
            )
            .pb_0p5()
            .relative()
            .child({
                let message_id_for_bounds = message.id.clone();
                let owner = cx.weak_entity();
                div()
                    .absolute()
                    .inset_0()
                    .child(HoveredMessageBoundsReporter {
                        owner,
                        message_id: message_id_for_bounds,
                        is_thread,
                    })
            })
            .child({
                if image_attachment_message || media_link_only_message {
                    div().into_any_element()
                } else {
                    div()
                        .w_full()
                        .min_w(px(0.))
                        .child(Self::render_message_fragments(
                            message,
                            edited_inline,
                            find_query,
                            affinity_index,
                            current_user_id,
                            emoji_index,
                            emoji_source_index,
                            message_memo,
                            code_highlight_cache,
                            selectable_texts,
                            cx,
                        ))
                        .into_any_element()
                }
            })
            .when(!message.link_previews.is_empty(), |container| {
                let link_preview_max_width = thread_media_max_width.unwrap_or(360.0);
                let link_preview_max_height = if thread_media_max_width.is_some() {
                    220.0
                } else {
                    300.0
                };
                container.child(Self::render_link_previews(
                    message.id.clone(),
                    &message.id.0,
                    &message.link_previews,
                    message.attachments.is_empty() && message.thread_reply_count == 0,
                    link_preview_max_width,
                    link_preview_max_height,
                    video_render_cache,
                    is_thread,
                    cx,
                ))
            })
            .when(!message.attachments.is_empty(), |container| {
                let caption_text = if image_attachment_message && !message.fragments.is_empty() {
                    Self::message_caption_text(message)
                } else {
                    None
                };
                container.child(
                    div().flex().flex_col().gap_1().children(
                        message
                            .attachments
                            .iter()
                            .enumerate()
                            .map(|(index, attachment)| {
                                let attachment_label = attachment_display_label(attachment);

                                let has_inline_preview = matches!(
                                    attachment.kind,
                                    AttachmentKind::Image | AttachmentKind::Video
                                ) && attachment_image_source(attachment).is_some();
                                let header = {
                                    let base = match upload_progress {
                                        Some(progress) => crate::views::attachment_upload_row(
                                            attachment, progress,
                                        ),
                                        None if has_inline_preview => {
                                            attachment_header_row(attachment)
                                        }
                                        None => crate::views::attachment_file_row(attachment),
                                    };
                                    if upload_progress.is_some() {
                                        base
                                    } else {
                                    crate::views::app_window::downloads::row(
                                        attachment, format!("timeline-download-{}-{index}", message.id.0), base, cx,
                                    )
                                    }
                                };
                                let mut card = div()
                                    .id(SharedString::from(format!(
                                        "timeline-attachment-{}-{index}",
                                        message.id.0
                                    )))
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(header);

                                if attachment.kind == AttachmentKind::Image
                                    && let Some(media_source) = attachment_image_source(attachment)
                                {
                                    let (max_width, max_height) =
                                        if let Some(thread_max_width) = thread_media_max_width {
                                            (thread_max_width, 220.0)
                                        } else if show_thread_reply_badge {
                                            (360.0, 300.0)
                                        } else {
                                            (280.0, 240.0)
                                        };
                                    let preview_width = attachment
                                        .preview
                                        .as_ref()
                                        .and_then(|preview| preview.width)
                                        .or(attachment.width);
                                    let preview_height = attachment
                                        .preview
                                        .as_ref()
                                        .and_then(|preview| preview.height)
                                        .or(attachment.height);
                                    let (media_width, media_height) = Self::media_frame_size(
                                        preview_width,
                                        preview_height,
                                        max_width,
                                        max_height,
                                    );
                                    let lightbox_source = attachment_lightbox_source(attachment);
                                    let lightbox_caption = caption_text.clone();
                                    let lightbox_width = attachment.width.or(preview_width);
                                    let lightbox_height = attachment.height.or(preview_height);
                                    card = card.child(
                                        media_frame(
                                            SharedString::from(format!(
                                                "timeline-attachment-image-{}-{index}",
                                                message.id.0
                                            )),
                                            media_width,
                                            media_height,
                                        )
                                            .when_some(lightbox_source, |thumb, lightbox_source| {
                                                let caption_text = lightbox_caption.clone();
                                                let hover_message_id = message.id.clone();
                                                thumb
                                                    .cursor(gpui_kit::CursorStyle::PointingHand)
                                                    .on_mouse_move(cx.listener(
                                                        move |this, _: &gpui_kit::MouseMoveEvent, _, cx| {
                                                                                                                        this.clear_reaction_hover_tooltip(cx);
                                                            this.set_hovered_message(hover_message_id.clone(), is_thread, cx);
                                                        cx.stop_propagation();
                                                        },
                                                    ))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.open_image_lightbox(
                                                            lightbox_source.clone(),
                                                            caption_text.clone(),
                                                            lightbox_width,
                                                            lightbox_height,
                                                            cx,
                                                        );
                                                    }))
                                            })
                                            .child(
                                                img(display_image_source(
                                                    attachment,
                                                    media_source,
                                                    media_width,
                                                    media_height,
                                                    Fit::Contain,
                                                ))
                                                    .id(SharedString::from(format!(
                                                        "timeline-img-{}-{index}",
                                                        message.id.0
                                                    )))
                                                    .w(px(media_width))
                                                    .h(px(media_height))
                                                    .rounded_md()
                                                    .object_fit(ObjectFit::Contain)
                                                    .flex_shrink_0()
                                                    .min_w(px(16.))
                                                    .min_h(px(16.))
                                                    .with_fallback({
                                                        let label = attachment_label.clone();
                                                        move || {
                                                            div()
                                                                .text_size(typography::caption())
                                                                .text_color(rgb(text_secondary()))
                                                                .child(label.clone())
                                                                .into_any_element()
                                                        }
                                                    }),
                                            ),
                                    );
                                    if let Some(ref caption) = caption_text {
                                        card = card.child(
                                            div()
                                                .text_size(typography::caption())
                                                .text_color(rgb(text_secondary()))
                                                .child(caption.clone()),
                                        );
                                    }
                                } else if attachment.kind == AttachmentKind::Video
                                    && let Some(thumb_source) = attachment_image_source(attachment)
                                {
                                    let (max_width, max_height) =
                                        if let Some(thread_max_width) = thread_media_max_width {
                                            (thread_max_width, 220.0)
                                        } else if show_thread_reply_badge {
                                            (360.0, 300.0)
                                        } else {
                                            (280.0, 240.0)
                                        };
                                    let preview_width = attachment
                                        .preview
                                        .as_ref()
                                        .and_then(|p| p.width)
                                        .or(attachment.width);
                                    let preview_height = attachment
                                        .preview
                                        .as_ref()
                                        .and_then(|p| p.height)
                                        .or(attachment.height);
                                    let (media_width, media_height) = Self::media_frame_size(
                                        preview_width,
                                        preview_height,
                                        max_width,
                                        max_height,
                                    );
                                    let video_path =
                                        attachment.source.as_ref().and_then(|s| match s {
                                            AttachmentSource::LocalPath(p) => Some(p.clone()),
                                            _ => None,
                                        });
                                    let duration_label =
                                        attachment.duration_ms.map(format_duration_ms);
                                    card = card.child(
                                        media_frame(
                                            SharedString::from(format!(
                                                "timeline-attachment-video-{}-{index}",
                                                message.id.0
                                            )),
                                            media_width,
                                            media_height,
                                        )
                                        .relative()
                                            .rounded_md()
                                            .overflow_hidden()
                                            .flex_shrink_0()
                                            .cursor(gpui_kit::CursorStyle::PointingHand)
                                            .on_mouse_move(cx.listener({
                                                let hover_message_id = message.id.clone();
                                                move |this, _: &gpui_kit::MouseMoveEvent, _, cx| {
                                                                                                        this.clear_reaction_hover_tooltip(cx);
                                                    this.set_hovered_message(hover_message_id.clone(), is_thread, cx);
                                                cx.stop_propagation();
                                                }
                                            }))
                                            .when_some(video_path, |el, path| {
                                                el.on_click(cx.listener(move |_, _, _, cx| {
                                                    AppWindow::open_video_in_native_player(&path, cx);
                                                }))
                                            })
                                            .child(
                                                img(display_image_source(
                                                    attachment,
                                                    thumb_source,
                                                    media_width,
                                                    media_height,
                                                    Fit::Cover,
                                                ))
                                                .size_full()
                                                .object_fit(ObjectFit::Cover),
                                            )
                                            .child(
                                                div()
                                                    .absolute()
                                                    .inset_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .bg(tint(0x000000, 0.3))
                                                    .child(
                                                        div()
                                                            .w(px(40.))
                                                            .h(px(40.))
                                                            .rounded_full()
                                                            .bg(tint(0x000000, 0.5))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(play_icon(0xFFFFFF)),
                                                    ),
                                            )
                                            .when_some(duration_label, |el, label| {
                                                el.child(
                                                    div()
                                                        .absolute()
                                                        .bottom_1()
                                                        .right_1()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded_sm()
                                                        .bg(tint(0x000000, 0.6))
                                                        .text_size(typography::caption())
                                                        .text_color(rgb(0xFFFFFF))
                                                        .child(label),
                                                )
                                            }),
                                    );
                                }

                                card.into_any_element()
                            }),
                    ),
                )
            })
            .when(show_edited_badge && !edited_inline, |container| {
                container.child(
                    div()
                        .text_size(typography::caption())
                        .text_color(rgb(text_secondary()))
                        .child(EDITED_LABEL.trim_start()),
                )
            })
            .child({
                let has_reactions = reaction_index
                    .get(&message.id)
                    .is_some_and(|reactions| !reactions.is_empty());

                let reaction_chips: Vec<AnyElement> = if has_reactions {
                    let reactions: Cow<'_, [MessageReactionRender]> =
                        if let Some(memo) = message_memo {
                            Cow::Borrowed(&memo.sorted_reactions)
                        } else {
                            let mut reactions =
                                reaction_index.get(&message.id).cloned().unwrap_or_default();
                            reactions.sort_by(|left, right| left.emoji.cmp(&right.emoji));
                            Cow::Owned(reactions)
                        };
                    reactions
                        .iter()
                        .cloned()
                        .enumerate()
                        .map(|(reaction_index, reaction)| {
                            let message_id = message.id.clone();
                            let reaction_emoji = reaction.emoji.clone();
                            let alias = reaction.emoji.trim_matches(':').to_ascii_lowercase();
                            let resolved = Self::resolved_emoji_render(
                                &alias,
                                reaction.source_ref.as_ref(),
                                emoji_index,
                                emoji_source_index,
                            );
                            let reaction_chip_id = SharedString::from(format!(
                                "reaction-chip-{}-{}-{}",
                                message.id.0,
                                reaction_index,
                                normalize_emoji_alias(&reaction.emoji)
                            ));
                            let hover_content = reaction_hover_content(
                                &reaction,
                                reaction_tooltip_glyph(resolved, &alias),
                                current_user_id,
                            );

                            let emoji_element: AnyElement = if let Some(render) = resolved {
                                if let Some(unicode) = &render.unicode {
                                    reaction_glyph(unicode.clone())
                                } else if let Some(asset_path) = &render.asset_path {
                                    div()
                                        .w(px(CUSTOM_EMOJI_REACTION_SIZE_PX))
                                        .h(px(CUSTOM_EMOJI_REACTION_SIZE_PX))
                                        .flex_shrink_0()
                                        .rounded_sm()
                                        .overflow_hidden()
                                        .child(
                                            img(ImageSource::from(std::path::PathBuf::from(
                                                crate::views::normalize_local_source_path(
                                                    asset_path,
                                                ),
                                            )))
                                            .w(px(CUSTOM_EMOJI_REACTION_SIZE_PX))
                                            .h(px(CUSTOM_EMOJI_REACTION_SIZE_PX))
                                            .object_fit(ObjectFit::Contain)
                                            .with_fallback({
                                                let alias = reaction.emoji.clone();
                                                move || {
                                                    div()
                                                        .text_size(typography::caption())
                                                        .child(alias.clone())
                                                        .into_any_element()
                                                }
                                            }),
                                        )
                                        .into_any_element()
                                } else {
                                    div()
                                        .text_size(typography::caption())
                                        .child(reaction.emoji.clone())
                                        .into_any_element()
                                }
                            } else if let Some(standard) = standard_reaction_unicode(&alias) {
                                reaction_glyph(standard.to_string())
                            } else {
                                div()
                                    .text_size(typography::caption())
                                    .child(reaction.emoji.clone())
                                    .into_any_element()
                            };

                            // A soft tile with the avatars' rounded-square shape;
                            // your own reaction is tinted with the accent.
                            let mine = reaction.reacted_by_me;
                            let chip = div()
                                .min_h(typography::font_px(REACTION_TILE_PX))
                                // The count's digit carries its own side bearing.
                                .pl(px(8.))
                                .pr(px(6.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(if mine {
                                    tint(accent(), 0.35)
                                } else {
                                    gpui_kit::transparent_black()
                                })
                                .bg(if mine {
                                    tint(accent(), 0.14)
                                } else {
                                    tint(text_primary(), 0.06)
                                })
                                .hover(move |chip| {
                                    chip.bg(if mine {
                                        tint(accent(), 0.22)
                                    } else {
                                        tint(text_primary(), 0.1)
                                    })
                                })
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .child(emoji_element)
                                .child(
                                    div()
                                        .text_size(typography::caption())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(if mine {
                                            accent()
                                        } else {
                                            text_primary()
                                        }))
                                        .child(format!("{}", reaction.count)),
                                );
                            let chip_with_hover = div()
                                .id(reaction_chip_id)
                                .cursor(gpui_kit::CursorStyle::PointingHand)
                                .on_mouse_move(cx.listener({
                                    let hover_content = hover_content.clone();
                                    let hovered_message_id = message.id.clone();
                                    move |this, event: &gpui_kit::MouseMoveEvent, _, cx| {
                                        let cursor_x: f32 = event.position.x.into();
                                        let cursor_y: f32 = event.position.y.into();
                                        this.set_hovered_message(
                                            hovered_message_id.clone(),
                                            is_thread,
                                            cx,
                                        );
                                        if let Some(hover_content) = hover_content.as_ref() {
                                            this.show_reaction_hover_tooltip(
                                                hover_content.clone(),
                                                cursor_x,
                                                cursor_y,
                                                cx,
                                            );
                                        } else {
                                            this.clear_reaction_hover_tooltip(cx);
                                        }
                                        cx.stop_propagation();
                                    }
                                }))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_reaction(
                                        message_id.clone(),
                                        reaction_emoji.clone(),
                                        cx,
                                    );
                                }))
                                .child(chip);
                            chip_with_hover.into_any_element()
                        })
                        .collect()
                } else {
                    Vec::new()
                };

                if has_reactions {
                    let message_id_for_add = message.id.clone();
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .pt_1()
                        .children(reaction_chips)
                        // While the message is hovered, a matching tile adds one more.
                        .when(hover_geometry.is_some(), |row| {
                            row.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "reaction-add-{}",
                                        message.id.0
                                    )))
                                    .tooltip(crate::views::tooltip::TextTooltip::single_line(
                                        "Add reaction".to_string(),
                                    ))
                                    .size(px(REACTION_TILE_PX))
                                    .rounded(px(6.))
                                    .bg(tint(text_primary(), 0.06))
                                    .hover(|tile| tile.bg(tint(text_primary(), 0.1)))
                                    .cursor(gpui_kit::CursorStyle::PointingHand)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(plus_icon(text_secondary()))
                                    // The window's click-away clears hover on
                                    // mouse down, which would unmount this tile
                                    // before the click lands.
                                    .on_mouse_down(
                                        gpui_kit::MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.cancel_hover_clear();
                                            cx.stop_propagation();
                                        }),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.clear_hovered_message_immediate(cx);
                                        this.react_to_message(message_id_for_add.clone(), cx);
                                    })),
                            )
                        })
                        .into_any_element()
                } else {
                    div().into_any_element()
                }
            })
            .when_some(hover_geometry, |container, geometry| container.child({
                let quick_react_buttons: Vec<AnyElement> = QUICK_REACT_EMOJI
                    .iter()
                    .map(|(alias, unicode)| {
                        let msg_id = message.id.clone();
                        let unicode_str = unicode.to_string();
                        div()
                            .id(SharedString::from(format!(
                                "quick-react-{alias}-{}",
                                message.id.0
                            )))
                            .tooltip(crate::views::tooltip::TextTooltip::single_line(format!(
                                ":{alias}:"
                            )))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.clear_hovered_message_immediate(cx);
                                this.quick_react(msg_id.clone(), unicode_str.clone(), cx);
                            }))
                            .w(px(BUTTON_SIZE))
                            .h(px(BUTTON_SIZE))
                            .rounded_md()
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(subtle_surface()))
                            .cursor(gpui_kit::CursorStyle::PointingHand)
                            .text_size(typography::body())
                            .child(unicode.to_string())
                            .into_any_element()
                    })
                    .collect();

                let recent_react_button: Option<AnyElement> =
                    quick_react_recent.and_then(|recent| {
                        let msg_id = message.id.clone();
                        if let Some(unicode) = &recent.unicode {
                            let emoji_text = unicode.clone();
                            Some(
                                div()
                                    .id(SharedString::from(format!(
                                        "quick-react-recent-{}",
                                        message.id.0
                                    )))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.clear_hovered_message_immediate(cx);
                                        this.quick_react(msg_id.clone(), emoji_text.clone(), cx);
                                    }))
                                    .w(px(BUTTON_SIZE))
                                    .h(px(BUTTON_SIZE))
                                    .rounded_md()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(subtle_surface()))
                                    .cursor(gpui_kit::CursorStyle::PointingHand)
                                    .text_size(typography::body())
                                    .child(unicode.clone())
                                    .into_any_element(),
                            )
                        } else if let Some(asset_path) = &recent.asset_path {
                            let emoji_alias = format!(":{}:", recent.alias);
                            let path = asset_path.clone();
                            Some(
                                div()
                                    .id(SharedString::from(format!(
                                        "quick-react-recent-{}",
                                        message.id.0
                                    )))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.clear_hovered_message_immediate(cx);
                                        this.quick_react(msg_id.clone(), emoji_alias.clone(), cx);
                                    }))
                                    .w(px(BUTTON_SIZE))
                                    .h(px(BUTTON_SIZE))
                                    .rounded_md()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(subtle_surface()))
                                    .cursor(gpui_kit::CursorStyle::PointingHand)
                                    .child(img(SharedString::from(path)).w(px(18.)).h(px(18.)))
                                    .into_any_element(),
                            )
                        } else {
                            None
                        }
                    });

                let message_id_for_picker = message.id.clone();
                let message_id_for_thread_btn = message.id.clone();
                let message_id_for_copy_link_btn = message.id.clone();
                let message_id_for_copy_text_btn = message.id.clone();
                let message_id_for_delete_btn = message.id.clone();
                let message_id_for_edit_btn = message.id.clone();
                let is_own_message = current_user_id
                    .is_some_and(|id| id.0.eq_ignore_ascii_case(&message.author_id.0));
                // Edits happen in the main composer, so the thread pane offers delete only.
                let can_edit = is_own_message && !is_thread && message.event.is_none();
                let toolbar_size = toolbar_size(
                    QUICK_REACT_EMOJI.len(),
                    recent_react_button.is_some(),
                    usize::from(is_own_message) + usize::from(can_edit),
                );
                let inline_toolbar = div()
                    .w(px(toolbar_size.width)).h(px(toolbar_size.height))
                    .flex()
                    .items_center()
                    .rounded_md()
                    .bg(rgb(panel_bg()))
                    .border_1()
                    .border_color(shell_border())
                    .px_0p5()
                    .py_0p5()
                    .gap_0p5()
                    .children(quick_react_buttons)
                    .when_some(recent_react_button, |d, btn| {
                        d.child(
                            div()
                                .w(px(1.))
                                .h(px(16.))
                                .bg(shell_border())
                                .flex_shrink_0(),
                        )
                        .child(btn)
                    })
                    .child(Self::toolbar_icon_button(
                        "message-react-more",
                        &message.id.0,
                        "Add reaction",
                        plus_icon(text_secondary()),
                        cx.listener(move |this, _, _, cx| {
                            this.clear_hovered_message_immediate(cx);
                            this.react_to_message(message_id_for_picker.clone(), cx);
                        }),
                    ))
                    .child(
                        div()
                            .w(px(1.))
                            .h(px(16.))
                            .bg(shell_border())
                            .flex_shrink_0(),
                    )
                    .child(Self::toolbar_icon_button(
                        "message-thread",
                        &message.id.0,
                        "Reply in thread",
                        thread_icon(text_secondary()),
                        cx.listener(move |this, _, window, cx| {
                            this.clear_hovered_message_immediate(cx);
                            this.open_thread(message_id_for_thread_btn.clone(), window, cx);
                        }),
                    ))
                    .child(Self::toolbar_icon_button(
                        "message-copy-link",
                        &message.id.0,
                        "Copy link",
                        copy_icon(text_secondary()),
                        cx.listener(move |this, _, _, cx| {
                            this.clear_hovered_message_immediate(cx);
                            this.copy_message_link(message_id_for_copy_link_btn.clone(), cx);
                        }),
                    ))
                    .child(Self::toolbar_icon_button(
                        "message-copy-text",
                        &message.id.0,
                        "Copy text",
                        clipboard_icon(text_secondary()),
                        cx.listener(move |this, _, _, cx| {
                            this.clear_hovered_message_immediate(cx);
                            this.copy_message_text(message_id_for_copy_text_btn.clone(), cx);
                        }),
                    ))
                    .when(can_edit, |toolbar| {
                        toolbar.child(Self::toolbar_icon_button(
                            "message-edit",
                            &message.id.0,
                            "Edit",
                            pencil_icon(text_secondary()),
                            cx.listener(move |this, _, window, cx| {
                                this.clear_hovered_message_immediate(cx);
                                this.edit_message(message_id_for_edit_btn.clone(), window, cx);
                            }),
                        ))
                    })
                    .when(is_own_message, |toolbar| {
                        toolbar.child(Self::toolbar_icon_button(
                            "message-delete",
                            &message.id.0,
                            "Delete",
                            trash_icon(danger()),
                            cx.listener(move |this, _, _, cx| {
                                this.clear_hovered_message_immediate(cx);
                                this.delete_message(message_id_for_delete_btn.clone(), cx);
                            }),
                        ))
                    });

                let any_text_selected = selectable_texts.values().any(|entity| entity.read(cx).has_selection());
                let placement = (!any_text_selected).then(|| geometry.local_placement(toolbar_size)).flatten();
                if let Some(position) = placement {
                    let toolbar_wrapper = div().absolute().left(px(position.x)).top(px(position.y))
                        .block_mouse_except_scroll()
                        .on_mouse_down(gpui_kit::MouseButton::Left, cx.listener(|this, _, _, cx| {
                            this.cancel_hover_clear(); cx.stop_propagation();
                        }))
                        .on_mouse_move(cx.listener(|this, _, _, cx| {
                            this.cancel_hover_clear(); cx.stop_propagation();
                        }))
                        .child(inline_toolbar);
                    div().absolute().inset_0()
                        .child(deferred(toolbar_wrapper).priority(10))
                        .into_any_element()
                } else {
                    // Even an empty in-flow child adds the message column's gap.
                    div().absolute().into_any_element()
                }
            }))
            .when(
                show_thread_reply_badge && message.thread_reply_count > 0,
                |container| {
                    let thread_root_id = message.id.clone();
                    // In a row so the hover target hugs its content.
                    container.child(
                        div().flex().min_w(px(0.)).child(
                            thread_summary_row(
                                &message.id.0,
                                message.thread_reply_count,
                                thread_summary,
                                clipped_parent_author,
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_thread(thread_root_id.clone(), window, cx);
                            }))
                            .on_mouse_move(hold_message_hover(&message.id, is_thread, cx)),
                        ),
                    )
                },
            )
            .child(Self::render_send_state(
                &message.id,
                &message.send_state,
                is_thread,
                cx,
            ))
            .into_any_element()
    }

    fn message_caption_text(message: &crate::domain::message::MessageRecord) -> Option<String> {
        let caption = message
            .fragments
            .iter()
            .map(|fragment| match fragment {
                MessageFragment::Text(text)
                | MessageFragment::Code { text, .. }
                | MessageFragment::Quote(text) => text.clone(),
                MessageFragment::InlineCode(text) => format!("`{text}`"),
                MessageFragment::Emoji { alias, .. } => format!(":{alias}:"),
                MessageFragment::Mention(user_id) => format!("@{}", user_id.0),
                MessageFragment::ChannelMention { name } => format!("#{name}"),
                MessageFragment::BroadcastMention(BroadcastKind::Here) => "@here".to_string(),
                MessageFragment::BroadcastMention(BroadcastKind::All) => "@channel".to_string(),
                MessageFragment::Link { display, .. } => display.clone(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let caption = caption.trim();
        (!caption.is_empty()).then(|| caption.to_string())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the explicit inputs of this existing view API."
    )]
    fn render_message_fragments(
        message: &crate::domain::message::MessageRecord,
        edited_inline: bool,
        find_query: Option<&str>,
        affinity_index: &HashMap<UserId, Affinity>,
        current_user_id: Option<&UserId>,
        emoji_index: &HashMap<String, InlineEmojiRender>,
        emoji_source_index: &HashMap<String, InlineEmojiRender>,
        message_memo: Option<&MessageRenderMemo>,
        code_highlight_cache: &mut crate::views::code_highlight::CodeHighlightCache,
        selectable_texts: &mut HashMap<String, Entity<SelectableText>>,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        if message.fragments.is_empty() {
            return div().into_any_element();
        }
        let emoji_only = message_is_emoji_only(&message.fragments, !message.attachments.is_empty());
        let inline_layout = message.fragments.iter().all(|fragment| {
            matches!(
                fragment,
                MessageFragment::Text(_)
                    | MessageFragment::InlineCode(_)
                    | MessageFragment::Emoji { .. }
                    | MessageFragment::Mention(_)
                    | MessageFragment::ChannelMention { .. }
                    | MessageFragment::BroadcastMention(_)
                    | MessageFragment::Link { .. }
            )
        });
        if inline_layout {
            return Self::render_inline_fragments(
                &message.id.0,
                format!("timeline-{}-inline", message.id.0),
                &message.fragments,
                message_memo,
                affinity_index,
                current_user_id,
                emoji_index,
                emoji_source_index,
                emoji_only,
                find_query,
                edited_inline,
                selectable_texts,
                cx,
            );
        }

        let mut rendered: Vec<AnyElement> = Vec::new();
        let mut inline_group: Vec<MessageFragment> = Vec::new();
        let mut group_ix = 0usize;

        for (index, fragment) in message.fragments.iter().enumerate() {
            let is_inline_fragment = matches!(
                fragment,
                MessageFragment::Text(_)
                    | MessageFragment::InlineCode(_)
                    | MessageFragment::Emoji { .. }
                    | MessageFragment::Mention(_)
                    | MessageFragment::ChannelMention { .. }
                    | MessageFragment::BroadcastMention(_)
                    | MessageFragment::Link { .. }
            );

            if is_inline_fragment {
                inline_group.push(fragment.clone());
                continue;
            }

            if !inline_group.is_empty() {
                let key = format!("timeline-{}-inline-group-{}", message.id.0, group_ix);
                rendered.push(Self::render_inline_fragments(
                    &message.id.0,
                    key,
                    &inline_group,
                    None,
                    affinity_index,
                    current_user_id,
                    emoji_index,
                    emoji_source_index,
                    emoji_only,
                    find_query,
                    false,
                    selectable_texts,
                    cx,
                ));
                inline_group.clear();
                group_ix = group_ix.saturating_add(1);
            }

            let precomputed_segments = message_memo
                .and_then(|memo| memo.text_segments.get(index))
                .and_then(|segments| segments.as_deref());
            rendered.push(Self::render_fragment(
                &message.id.0,
                index,
                fragment,
                false,
                affinity_index,
                current_user_id,
                emoji_index,
                emoji_source_index,
                emoji_only,
                find_query,
                code_highlight_cache,
                precomputed_segments,
                selectable_texts,
                cx,
            ));
        }
        if !inline_group.is_empty() {
            let key = format!("timeline-{}-inline-group-{}", message.id.0, group_ix);
            rendered.push(Self::render_inline_fragments(
                &message.id.0,
                key,
                &inline_group,
                None,
                affinity_index,
                current_user_id,
                emoji_index,
                emoji_source_index,
                emoji_only,
                find_query,
                edited_inline,
                selectable_texts,
                cx,
            ));
        }
        div()
            .w_full()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .items_start()
            .gap_0p5()
            .children(rendered)
            .into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the explicit inputs of this existing view API."
    )]
    fn render_link_previews(
        message_id: MessageId,
        message_key: &str,
        previews: &[LinkPreview],
        tight_bottom_spacing: bool,
        media_max_width: f32,
        media_max_height: f32,
        video_render_cache: &HashMap<String, Arc<RenderImage>>,
        is_thread: bool,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        const MAX_VISIBLE: usize = 3;
        let hidden = previews.len().saturating_sub(MAX_VISIBLE);
        let visible = previews
            .iter()
            .take(MAX_VISIBLE)
            .cloned()
            .collect::<Vec<_>>();
        let message_id = message_id.clone();
        div()
            .flex()
            .flex_col()
            .w_full()
            .min_w(px(0.))
            .items_start()
            .gap_1()
            .pt_1()
            .when(!tight_bottom_spacing, |container| container.pb_0p5())
            .children(
                visible
                    .into_iter()
                    .enumerate()
                    .map(move |(index, preview)| {
                        let message_id = message_id.clone();
                        let url = preview.url.clone();
                        let element_id = SharedString::from(format!(
                            "timeline-link-preview-{message_key}-{index}"
                        ));
                        let image_element_id = SharedString::from(format!(
                            "timeline-link-preview-image-{message_key}-{index}"
                        ));
                        let is_giphy = {
                            let lower = preview.url.to_ascii_lowercase();
                            lower.contains("giphy.com") || lower.contains("gph.is")
                        };

                        if let Some(quote) = preview.chat_message.as_ref() {
                            let group = SharedString::from(format!(
                                "timeline-chat-quote-{message_key}-{index}"
                            ));
                            return crate::views::chat_message_preview::render_chat_message_preview(
                                quote, group,
                            )
                            .id(element_id)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_url_or_deep_link(&url, window, cx);
                            }))
                            .on_mouse_move(cx.listener(
                                move |this, _: &gpui_kit::MouseMoveEvent, _, cx| {
                                    this.clear_reaction_hover_tooltip(cx);
                                    this.set_hovered_message(message_id.clone(), is_thread, cx);
                                    cx.stop_propagation();
                                },
                            ))
                            .cursor(gpui_kit::CursorStyle::PointingHand)
                            .into_any_element();
                        }

                        if let Some(github) = preview.github.as_ref() {
                            let card = match github {
                                GithubLinkPreview::Pull(pr_preview) => {
                                    render_github_pr_preview(pr_preview)
                                }
                                GithubLinkPreview::Stack(stack_preview) => {
                                    render_github_stack_preview(stack_preview, |pr_url| {
                                        cx.listener(
                                            move |this, _: &gpui_kit::ClickEvent, window, cx| {
                                                this.open_url_or_deep_link(&pr_url, window, cx);
                                                cx.stop_propagation();
                                            },
                                        )
                                    })
                                }
                            };
                            return card
                                .id(element_id)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_url_or_deep_link(&url, window, cx);
                                }))
                                .on_mouse_move(cx.listener(
                                    move |this, _: &gpui_kit::MouseMoveEvent, _, cx| {
                                        this.clear_reaction_hover_tooltip(cx);
                                        this.set_hovered_message(message_id.clone(), is_thread, cx);
                                        cx.stop_propagation();
                                    },
                                ))
                                .cursor(gpui_kit::CursorStyle::PointingHand)
                                .into_any_element();
                        }

                        if preview.is_media {
                            let toggle_message_id = message_id.clone();
                            let toggle_url = preview.url.clone();
                            let toggle_collapsed =
                                cx.listener(move |this, _: &gpui_kit::ClickEvent, _, cx| {
                                    this.toggle_link_preview_collapsed(
                                        &toggle_message_id,
                                        &toggle_url,
                                        cx,
                                    );
                                    cx.stop_propagation();
                                });
                            if preview.collapsed {
                                let label = if is_giphy {
                                    "GIPHY".to_string()
                                } else {
                                    preview.site.clone().unwrap_or_else(|| "media".to_string())
                                };
                                return div()
                                    .id(element_id)
                                    .on_click(toggle_collapsed)
                                    .on_mouse_move(cx.listener(
                                        move |this, _: &gpui_kit::MouseMoveEvent, _, cx| {
                                            this.clear_reaction_hover_tooltip(cx);
                                            this.set_hovered_message(
                                                message_id.clone(),
                                                is_thread,
                                                cx,
                                            );
                                            cx.stop_propagation();
                                        },
                                    ))
                                    .cursor(gpui_kit::CursorStyle::PointingHand)
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_size(typography::caption())
                                    .text_color(rgb(text_secondary()))
                                    .child(media_disclosure_icon(true))
                                    .child(label)
                                    .into_any_element();
                            }
                            let collapse_group = SharedString::from(format!(
                                "timeline-link-preview-media-{message_key}-{index}"
                            ));
                            let collapse_button_id = SharedString::from(format!(
                                "timeline-link-preview-collapse-{message_key}-{index}"
                            ));
                            // A GIPHY link without a thumbnail is still downloading its GIF.
                            let media_source = preview
                                .thumbnail_asset
                                .clone()
                                .or_else(|| (!is_giphy).then(|| preview.url.clone()));
                            let (media_width, media_height) = Self::media_frame_size(
                                preview.media_width,
                                preview.media_height,
                                media_max_width,
                                media_max_height,
                            );
                            return div()
                                .id(element_id)
                                .group(collapse_group.clone())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_url_or_deep_link(&url, window, cx);
                                }))
                                .on_mouse_move(cx.listener(
                                    move |this, _: &gpui_kit::MouseMoveEvent, _, cx| {
                                        this.clear_reaction_hover_tooltip(cx);
                                        this.set_hovered_message(message_id.clone(), is_thread, cx);
                                        cx.stop_propagation();
                                    },
                                ))
                                .cursor(gpui_kit::CursorStyle::PointingHand)
                                .rounded_md()
                                .overflow_hidden()
                                .w(px(media_width))
                                .h(px(media_height))
                                .relative()
                                .child({
                                    let decoded_video = if preview.is_video {
                                        let key_url = preview
                                            .video_url
                                            .as_deref()
                                            .unwrap_or(preview.url.as_str());
                                        let cache_key = video_preview_cache_key(key_url);
                                        video_render_cache.get(&cache_key).cloned()
                                    } else {
                                        None
                                    };
                                    if let Some(render_image) = decoded_video {
                                        img(ImageSource::Render(render_image))
                                            .id(image_element_id.clone())
                                            .w(px(media_width))
                                            .h(px(media_height))
                                            .rounded_md()
                                            .object_fit(ObjectFit::Contain)
                                            .flex_shrink_0()
                                            .min_w(px(16.))
                                            .min_h(px(16.))
                                            .into_any_element()
                                    } else if let Some(media_source) = media_source {
                                        img(crate::views::link_preview_image_source(&media_source))
                                            .id(image_element_id.clone())
                                            .w(px(media_width))
                                            .h(px(media_height))
                                            .rounded_md()
                                            .object_fit(ObjectFit::Contain)
                                            .flex_shrink_0()
                                            .min_w(px(16.))
                                            .min_h(px(16.))
                                            .with_fallback({
                                                let site = preview
                                                    .site
                                                    .clone()
                                                    .unwrap_or_else(|| "media".to_string());
                                                move || {
                                                    div()
                                                        .text_size(typography::caption())
                                                        .text_color(rgb(text_secondary()))
                                                        .child(site.clone())
                                                        .into_any_element()
                                                }
                                            })
                                            .into_any_element()
                                    } else {
                                        div()
                                            .w(px(media_width))
                                            .h(px(media_height))
                                            .rounded_md()
                                            .bg(subtle_surface())
                                            .into_any_element()
                                    }
                                })
                                .when(preview.is_video, |container| {
                                    let key_url = preview
                                        .video_url
                                        .as_deref()
                                        .unwrap_or(preview.url.as_str());
                                    let cache_key = video_preview_cache_key(key_url);
                                    let has_decoded_video =
                                        video_render_cache.contains_key(&cache_key);
                                    if has_decoded_video {
                                        container
                                    } else {
                                        container.child(
                                            div()
                                                .absolute()
                                                .right_1()
                                                .bottom_1()
                                                .px_1p5()
                                                .py_0p5()
                                                .rounded_sm()
                                                .bg(glass_surface_dark())
                                                .border_1()
                                                .border_color(shell_border())
                                                .text_size(typography::caption())
                                                .text_color(rgb(text_primary()))
                                                .child("video"),
                                        )
                                    }
                                })
                                .child(
                                    div()
                                        .id(collapse_button_id)
                                        .absolute()
                                        .top_1()
                                        .right_1()
                                        .size(px(22.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_sm()
                                        .bg(glass_surface_dark())
                                        .border_1()
                                        .border_color(shell_border())
                                        .opacity(0.)
                                        .group_hover(collapse_group, |style| style.opacity(1.))
                                        .cursor(gpui_kit::CursorStyle::PointingHand)
                                        .tooltip(crate::views::tooltip::TextTooltip::single_line(
                                            "Collapse".to_string(),
                                        ))
                                        .on_click(toggle_collapsed)
                                        .child(media_disclosure_icon(false)),
                                )
                                .into_any_element();
                        }

                        let site = preview.site.clone().unwrap_or_else(|| "link".to_string());
                        // The message already shows the URL, so a card without a title has none.
                        let title = preview
                            .title
                            .clone()
                            .filter(|value| !value.trim().is_empty())
                            .or_else(|| is_giphy.then(|| "GIPHY".to_string()));
                        let thumbnail = preview.thumbnail_asset.clone();
                        div()
                            .id(element_id)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_url_or_deep_link(&url, window, cx);
                            }))
                            .on_mouse_move(cx.listener(
                                move |this, _: &gpui_kit::MouseMoveEvent, _, cx| {
                                    this.clear_reaction_hover_tooltip(cx);
                                    this.set_hovered_message(message_id.clone(), is_thread, cx);
                                    cx.stop_propagation();
                                },
                            ))
                            .cursor(gpui_kit::CursorStyle::PointingHand)
                            .border_l_2()
                            .border_color(rgb(accent()))
                            .pl_2()
                            .py_0p5()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_size(typography::caption())
                                    .text_color(rgb(text_secondary()))
                                    .child(site),
                            )
                            .when_some(title, |container, title| {
                                container.child(
                                    div()
                                        .text_size(typography::body())
                                        .text_color(rgb(text_primary()))
                                        .child(title),
                                )
                            })
                            .when_some(thumbnail, |container, thumb_path| {
                                let max_thumb_height = media_max_height.min(200.0);
                                let (tw, th) = if let (Some(w), Some(h)) =
                                    (preview.media_width, preview.media_height)
                                    && w > 0
                                    && h > 0
                                {
                                    let w = w as f32;
                                    let h = h as f32;
                                    let scale =
                                        (media_max_width / w).min(max_thumb_height / h).min(1.0);
                                    (w * scale, h * scale)
                                } else {
                                    (media_max_width, max_thumb_height)
                                };
                                container.child(
                                    img(ImageSource::from(std::path::PathBuf::from(thumb_path)))
                                        .id(image_element_id)
                                        .mt_0p5()
                                        .w(px(tw))
                                        .h(px(th))
                                        .rounded_md()
                                        .object_fit(ObjectFit::Contain),
                                )
                            })
                            .into_any_element()
                    }),
            )
            .when(hidden > 0, |container| {
                container.child(
                    div()
                        .text_size(typography::caption())
                        .text_color(rgb(text_secondary()))
                        .child(format!("+{} more links", hidden)),
                )
            })
            .into_any_element()
    }

    fn media_frame_size(
        width: Option<u32>,
        height: Option<u32>,
        max_width: f32,
        max_height: f32,
    ) -> (f32, f32) {
        let mut width = width.unwrap_or(320) as f32;
        let mut height = height.unwrap_or(200) as f32;
        if width <= 1.0 || height <= 1.0 {
            return (max_width.min(320.0), max_height.min(200.0));
        }
        let scale = (max_width / width).min(max_height / height).min(1.0);
        width *= scale;
        height *= scale;
        let min_width = max_width.clamp(1.0, 120.0);
        let min_height = max_height.clamp(1.0, 90.0);
        (width.max(min_width), height.max(min_height))
    }

    fn toolbar_icon_button(
        prefix: &str,
        message_key: &str,
        label: &str,
        icon: AnyElement,
        listener: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    ) -> AnyElement {
        div()
            .id(SharedString::from(format!("{prefix}-{message_key}")))
            .tooltip(crate::views::tooltip::TextTooltip::single_line(
                label.to_string(),
            ))
            .on_click(listener)
            .w(px(BUTTON_SIZE))
            .h(px(BUTTON_SIZE))
            .rounded_md()
            .flex()
            .items_center()
            .justify_center()
            .hover(|s| s.bg(subtle_surface()))
            .child(icon)
            .into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the explicit inputs of this existing view API."
    )]
    fn render_inline_fragments(
        _message_key: &str,
        render_key: String,
        fragments: &[MessageFragment],
        message_memo: Option<&MessageRenderMemo>,
        affinity_index: &HashMap<UserId, Affinity>,
        current_user_id: Option<&UserId>,
        emoji_index: &HashMap<String, InlineEmojiRender>,
        emoji_source_index: &HashMap<String, InlineEmojiRender>,
        emoji_only: bool,
        find_query: Option<&str>,
        edited_suffix: bool,
        selectable_texts: &mut HashMap<String, Entity<SelectableText>>,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        let mut combined = String::new();
        let mut link_ranges = Vec::new();
        let mut styled_ranges = Vec::new();
        let mut inline_attachments = Vec::new();

        for (index, fragment) in fragments.iter().enumerate() {
            match fragment {
                MessageFragment::Text(text) => {
                    let segments: Cow<'_, [InlineTextSegment]> = if let Some(segments) =
                        message_memo
                            .and_then(|memo| memo.text_segments.get(index))
                            .and_then(|segments| segments.as_deref())
                    {
                        Cow::Borrowed(segments)
                    } else {
                        Cow::Owned(inline_text_segments(text))
                    };

                    for segment in segments.iter() {
                        match segment {
                            InlineTextSegment::Text(value) => combined.push_str(value),
                            InlineTextSegment::InlineCode(code) => {
                                Self::push_inline_code_span(
                                    &mut combined,
                                    &mut styled_ranges,
                                    code,
                                );
                            }
                            InlineTextSegment::Link(url) => {
                                let start = combined.len();
                                combined.push_str(url);
                                link_ranges.push(LinkRange {
                                    byte_range: start..combined.len(),
                                    url: url.clone(),
                                });
                            }
                        }
                    }
                }
                MessageFragment::InlineCode(code) => {
                    Self::push_inline_code_span(&mut combined, &mut styled_ranges, code);
                }
                MessageFragment::Emoji { alias, source_ref } => {
                    if let Some(render) = Self::resolved_emoji_render(
                        alias,
                        source_ref.as_ref(),
                        emoji_index,
                        emoji_source_index,
                    ) {
                        if let Some(unicode) = render.unicode.as_ref() {
                            combined.push_str(unicode);
                            continue;
                        }
                        if let Some(asset_path) = render.asset_path.as_ref() {
                            Self::push_inline_asset_emoji_attachment(
                                &mut combined,
                                &mut inline_attachments,
                                alias,
                                asset_path,
                                emoji_only,
                            );
                            continue;
                        }
                    }
                    combined.push_str(&Self::inline_emoji_text(
                        alias,
                        source_ref.as_ref(),
                        emoji_index,
                        emoji_source_index,
                    ));
                }
                MessageFragment::Mention(user_id) => {
                    let label = format!("@{}", user_id.0);
                    let start = combined.len();
                    let (foreground, background) =
                        Self::mention_colors_for_user(affinity_index, current_user_id, user_id);
                    Self::push_styled_span(
                        &mut combined,
                        &mut styled_ranges,
                        &label,
                        foreground,
                        background,
                    );
                    link_ranges.push(LinkRange {
                        byte_range: start..combined.len(),
                        url: format!("zbase-mention:{}", user_id.0),
                    });
                }
                MessageFragment::ChannelMention { name } => {
                    let label = format!("#{name}");
                    let start = combined.len();
                    Self::push_styled_span(
                        &mut combined,
                        &mut styled_ranges,
                        &label,
                        accent(),
                        accent_soft(),
                    );
                    link_ranges.push(LinkRange {
                        byte_range: start..combined.len(),
                        url: format!("zbase-channel:{name}"),
                    });
                }
                MessageFragment::BroadcastMention(BroadcastKind::Here) => {
                    Self::push_styled_span(
                        &mut combined,
                        &mut styled_ranges,
                        "@here",
                        warning(),
                        warning_soft(),
                    );
                }
                MessageFragment::BroadcastMention(BroadcastKind::All) => {
                    Self::push_styled_span(
                        &mut combined,
                        &mut styled_ranges,
                        "@channel",
                        warning(),
                        warning_soft(),
                    );
                }
                MessageFragment::Link { url, display } => {
                    let start = combined.len();
                    combined.push_str(display);
                    link_ranges.push(LinkRange {
                        byte_range: start..combined.len(),
                        url: url.clone(),
                    });
                }
                MessageFragment::Code { text, .. } | MessageFragment::Quote(text) => {
                    combined.push_str(text);
                }
            }
        }
        Self::append_find_query_highlight_ranges(&combined, find_query, &mut styled_ranges);

        let mut parsed = apply_inline_markdown(
            &combined,
            &link_ranges,
            &styled_ranges,
            InlineMarkdownConfig {
                spoiler_foreground: Some(text_secondary()),
                spoiler_background: Some(panel_alt_bg()),
            },
        );
        if edited_suffix {
            append_edited_annotation(&mut parsed.text, &mut parsed.styled_ranges);
        }
        let remapped_inline_attachments = inline_attachments
            .into_iter()
            .filter_map(|attachment| {
                remap_source_byte_range(
                    &parsed.source_to_output_mapping,
                    combined.len(),
                    &attachment.byte_range,
                )
                .map(|byte_range| InlineAttachment {
                    byte_range,
                    ..attachment
                })
            })
            .collect::<Vec<_>>();

        div()
            .w_full()
            .min_w(px(0.))
            .text_color(rgb(text_primary()))
            .when(emoji_only, |container| {
                container.text_size(px(48.)).line_height(px(52.))
            })
            .when(!emoji_only, |container| {
                container
                    .text_size(typography::body())
                    .line_height(typography::font_px(22.))
            })
            .child(resolve_selectable_text_with_attachments(
                selectable_texts,
                render_key,
                parsed.text,
                parsed.link_ranges,
                parsed.styled_ranges,
                remapped_inline_attachments,
                cx,
            ))
            .into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the explicit inputs of this existing view API."
    )]
    fn render_inline_fragments_with_asset_emojis(
        message_key: &str,
        fragments: &[MessageFragment],
        message_memo: Option<&MessageRenderMemo>,
        affinity_index: &HashMap<UserId, Affinity>,
        current_user_id: Option<&UserId>,
        emoji_index: &HashMap<String, InlineEmojiRender>,
        emoji_source_index: &HashMap<String, InlineEmojiRender>,
        emoji_only: bool,
        selectable_texts: &mut HashMap<String, Entity<SelectableText>>,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        let mut combined = String::new();
        let mut link_ranges = Vec::new();
        let mut styled_ranges = Vec::new();
        let mut asset_emojis: Vec<AnyElement> = Vec::new();

        for (index, fragment) in fragments.iter().enumerate() {
            if Self::fragment_requires_asset_emoji_box(fragment, emoji_index, emoji_source_index) {
                let MessageFragment::Emoji { alias, source_ref } = fragment else {
                    continue;
                };
                if let Some(render) = Self::resolved_emoji_render(
                    alias,
                    source_ref.as_ref(),
                    emoji_index,
                    emoji_source_index,
                ) && let Some(asset_path) = render.asset_path.as_ref()
                {
                    let size = custom_emoji_size_px(emoji_only);
                    asset_emojis.push(
                        div()
                            .w(px(size))
                            .h(px(size))
                            .flex_shrink_0()
                            .overflow_hidden()
                            .child(
                                img(ImageSource::from(std::path::PathBuf::from(
                                    crate::views::normalize_local_source_path(asset_path),
                                )))
                                .w(px(size))
                                .h(px(size))
                                .object_fit(ObjectFit::Contain)
                                .with_fallback({
                                    let alias = alias.clone();
                                    move || {
                                        div()
                                            .text_size(typography::body())
                                            .line_height(typography::font_px(22.))
                                            .child(format!(":{alias}:"))
                                            .into_any_element()
                                    }
                                }),
                            )
                            .into_any_element(),
                    );
                }
                continue;
            }

            match fragment {
                MessageFragment::Text(text) => {
                    let segments: Cow<'_, [InlineTextSegment]> = if let Some(segments) =
                        message_memo
                            .and_then(|memo| memo.text_segments.get(index))
                            .and_then(|segments| segments.as_deref())
                    {
                        Cow::Borrowed(segments)
                    } else {
                        Cow::Owned(inline_text_segments(text))
                    };
                    for segment in segments.iter() {
                        match segment {
                            InlineTextSegment::Text(value) => combined.push_str(value),
                            InlineTextSegment::InlineCode(code) => {
                                Self::push_inline_code_span(
                                    &mut combined,
                                    &mut styled_ranges,
                                    code,
                                );
                            }
                            InlineTextSegment::Link(url) => {
                                let start = combined.len();
                                combined.push_str(url);
                                link_ranges.push(LinkRange {
                                    byte_range: start..combined.len(),
                                    url: url.clone(),
                                });
                            }
                        }
                    }
                }
                MessageFragment::InlineCode(code) => {
                    Self::push_inline_code_span(&mut combined, &mut styled_ranges, code);
                }
                MessageFragment::Emoji { alias, source_ref } => {
                    combined.push_str(&Self::inline_emoji_text(
                        alias,
                        source_ref.as_ref(),
                        emoji_index,
                        emoji_source_index,
                    ));
                }
                MessageFragment::Mention(user_id) => {
                    let label = format!("@{}", user_id.0);
                    let start = combined.len();
                    let (foreground, background) =
                        Self::mention_colors_for_user(affinity_index, current_user_id, user_id);
                    Self::push_styled_span(
                        &mut combined,
                        &mut styled_ranges,
                        &label,
                        foreground,
                        background,
                    );
                    link_ranges.push(LinkRange {
                        byte_range: start..combined.len(),
                        url: format!("zbase-mention:{}", user_id.0),
                    });
                }
                MessageFragment::ChannelMention { name } => {
                    let label = format!("#{name}");
                    Self::push_styled_span(
                        &mut combined,
                        &mut styled_ranges,
                        &label,
                        accent(),
                        accent_soft(),
                    );
                }
                MessageFragment::BroadcastMention(BroadcastKind::Here) => {
                    Self::push_styled_span(
                        &mut combined,
                        &mut styled_ranges,
                        "@here",
                        warning(),
                        warning_soft(),
                    );
                }
                MessageFragment::BroadcastMention(BroadcastKind::All) => {
                    Self::push_styled_span(
                        &mut combined,
                        &mut styled_ranges,
                        "@channel",
                        warning(),
                        warning_soft(),
                    );
                }
                MessageFragment::Link { url, display } => {
                    let start = combined.len();
                    combined.push_str(display);
                    link_ranges.push(LinkRange {
                        byte_range: start..combined.len(),
                        url: url.clone(),
                    });
                }
                MessageFragment::Code { text, .. } | MessageFragment::Quote(text) => {
                    combined.push_str(text);
                }
            }
        }

        let parsed = apply_inline_markdown(
            &combined,
            &link_ranges,
            &styled_ranges,
            InlineMarkdownConfig {
                spoiler_foreground: Some(text_secondary()),
                spoiler_background: Some(panel_alt_bg()),
            },
        );

        let has_text = !parsed.text.is_empty();

        if asset_emojis.is_empty() {
            div()
                .w_full()
                .min_w(px(0.))
                .text_color(rgb(text_primary()))
                .when(emoji_only, |container| {
                    container.text_size(px(48.)).line_height(px(52.))
                })
                .when(!emoji_only, |container| {
                    container
                        .text_size(typography::body())
                        .line_height(typography::font_px(22.))
                })
                .child(resolve_selectable_text(
                    selectable_texts,
                    format!("timeline-{message_key}-inline-hybrid"),
                    parsed.text,
                    parsed.link_ranges,
                    parsed.styled_ranges,
                    cx,
                ))
                .into_any_element()
        } else if !has_text {
            div()
                .flex()
                .items_center()
                .gap_1()
                .children(asset_emojis)
                .into_any_element()
        } else {
            let text_el = div()
                .flex_1()
                .min_w(px(0.))
                .text_color(rgb(text_primary()))
                .when(emoji_only, |container| {
                    container.text_size(px(48.)).line_height(px(52.))
                })
                .when(!emoji_only, |container| {
                    container
                        .text_size(typography::body())
                        .line_height(typography::font_px(22.))
                })
                .child(resolve_selectable_text(
                    selectable_texts,
                    format!("timeline-{message_key}-inline-hybrid"),
                    parsed.text,
                    parsed.link_ranges,
                    parsed.styled_ranges,
                    cx,
                ))
                .into_any_element();

            let mut children = Vec::with_capacity(1 + asset_emojis.len());
            children.push(text_el);
            children.extend(asset_emojis);
            div()
                .flex()
                .items_end()
                .children(children)
                .into_any_element()
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the explicit inputs of this existing view API."
    )]
    fn render_fragment(
        message_key: &str,
        index: usize,
        fragment: &MessageFragment,
        compact_inline: bool,
        affinity_index: &HashMap<UserId, Affinity>,
        current_user_id: Option<&UserId>,
        emoji_index: &HashMap<String, InlineEmojiRender>,
        emoji_source_index: &HashMap<String, InlineEmojiRender>,
        emoji_only: bool,
        find_query: Option<&str>,
        code_highlight_cache: &mut crate::views::code_highlight::CodeHighlightCache,
        precomputed_segments: Option<&[InlineTextSegment]>,
        selectable_texts: &mut HashMap<String, Entity<SelectableText>>,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        match fragment {
            MessageFragment::Text(text) => {
                let segments: Cow<'_, [InlineTextSegment]> =
                    if let Some(segments) = precomputed_segments {
                        Cow::Borrowed(segments)
                    } else {
                        Cow::Owned(inline_text_segments(text))
                    };

                if emoji_only {
                    return div()
                        .text_size(px(48.))
                        .line_height(px(52.))
                        .child(text.clone())
                        .into_any_element();
                }

                {
                    let mut combined = String::new();
                    let mut link_ranges: Vec<LinkRange> = Vec::new();
                    let mut styled_ranges: Vec<StyledRange> = Vec::new();

                    for segment in segments.iter() {
                        match segment {
                            InlineTextSegment::Text(value) => combined.push_str(value),
                            InlineTextSegment::InlineCode(code) => {
                                Self::push_inline_code_span(
                                    &mut combined,
                                    &mut styled_ranges,
                                    code,
                                );
                            }
                            InlineTextSegment::Link(url) => {
                                let start = combined.len();
                                combined.push_str(url);
                                link_ranges.push(LinkRange {
                                    byte_range: start..combined.len(),
                                    url: url.clone(),
                                });
                            }
                        }
                    }

                    Self::append_find_query_highlight_ranges(
                        &combined,
                        find_query,
                        &mut styled_ranges,
                    );
                    let parsed = apply_inline_markdown(
                        &combined,
                        &link_ranges,
                        &styled_ranges,
                        InlineMarkdownConfig {
                            spoiler_foreground: Some(text_secondary()),
                            spoiler_background: Some(panel_alt_bg()),
                        },
                    );

                    let selectable = if compact_inline {
                        resolve_selectable_text_inline(
                            selectable_texts,
                            format!("timeline-{message_key}-text-{index}"),
                            parsed.text,
                            parsed.link_ranges,
                            parsed.styled_ranges,
                            cx,
                        )
                    } else {
                        resolve_selectable_text(
                            selectable_texts,
                            format!("timeline-{message_key}-text-{index}"),
                            parsed.text,
                            parsed.link_ranges,
                            parsed.styled_ranges,
                            cx,
                        )
                    };
                    div()
                        .when(!compact_inline, |container| {
                            container.w_full().min_w(px(0.))
                        })
                        .when(compact_inline, |container| container.flex_1().min_w(px(0.)))
                        .text_size(typography::body())
                        .line_height(typography::font_px(22.))
                        .text_color(rgb(text_primary()))
                        .child(selectable)
                        .into_any_element()
                }
            }
            MessageFragment::InlineCode(code) => {
                let mut styled_ranges = Vec::new();
                Self::append_find_query_highlight_ranges(code, find_query, &mut styled_ranges);
                let selectable = if compact_inline {
                    resolve_selectable_text_inline(
                        selectable_texts,
                        format!("timeline-{message_key}-inline-code-{index}"),
                        code.clone(),
                        Vec::new(),
                        styled_ranges.clone(),
                        cx,
                    )
                } else {
                    resolve_selectable_text(
                        selectable_texts,
                        format!("timeline-{message_key}-inline-code-{index}"),
                        code.clone(),
                        Vec::new(),
                        styled_ranges,
                        cx,
                    )
                };
                div()
                    .px_1()
                    .py_0p5()
                    .rounded_sm()
                    .bg(rgb(crate::views::inline_code_background()))
                    .text_size(typography::body())
                    .font_family(mono_font_family())
                    .text_size(crate::views::inline_code_font_size())
                    .line_height(typography::font_px(22.))
                    .text_color(rgb(crate::views::inline_code_foreground()))
                    .child(selectable)
                    .into_any_element()
            }
            MessageFragment::Emoji { alias, source_ref } => {
                if let Some(render) = Self::resolved_emoji_render(
                    alias,
                    source_ref.as_ref(),
                    emoji_index,
                    emoji_source_index,
                ) {
                    if let Some(unicode) = render.unicode.as_ref() {
                        return div()
                            .text_color(rgb(text_primary()))
                            .when(emoji_only, |container| {
                                container.text_size(px(48.)).line_height(px(52.))
                            })
                            .when(!emoji_only, |container| {
                                container
                                    .text_size(typography::body())
                                    .line_height(typography::font_px(22.))
                            })
                            .child(unicode.clone())
                            .into_any_element();
                    }
                    if let Some(asset_path) = render.asset_path.as_ref() {
                        let size = custom_emoji_size_px(emoji_only);
                        return div()
                            .w(px(size))
                            .h(px(size))
                            .flex_shrink_0()
                            .overflow_hidden()
                            .child(
                                img(ImageSource::from(std::path::PathBuf::from(
                                    crate::views::normalize_local_source_path(asset_path),
                                )))
                                .w(px(size))
                                .h(px(size))
                                .object_fit(ObjectFit::Contain)
                                .with_fallback({
                                    let alias = alias.clone();
                                    move || {
                                        div()
                                            .text_color(rgb(text_primary()))
                                            .when(emoji_only, |container| {
                                                container.text_size(px(48.)).line_height(px(52.))
                                            })
                                            .when(!emoji_only, |container| {
                                                container
                                                    .text_size(typography::body())
                                                    .line_height(typography::font_px(22.))
                                            })
                                            .child(format!(":{alias}:"))
                                            .into_any_element()
                                    }
                                }),
                            )
                            .into_any_element();
                    }
                }
                if let Some(unicode) = standard_emoji_for_alias(alias) {
                    return div()
                        .text_color(rgb(text_primary()))
                        .when(emoji_only, |container| {
                            container.text_size(px(48.)).line_height(px(52.))
                        })
                        .when(!emoji_only, |container| {
                            container
                                .text_size(typography::body())
                                .line_height(typography::font_px(22.))
                        })
                        .child(unicode.to_string())
                        .into_any_element();
                }
                div()
                    .when(!compact_inline, |container| {
                        container.w_full().min_w(px(0.))
                    })
                    .text_color(rgb(text_primary()))
                    .when(emoji_only, |container| {
                        container.text_size(px(48.)).line_height(px(52.))
                    })
                    .when(!emoji_only, |container| {
                        container
                            .text_size(typography::body())
                            .line_height(typography::font_px(22.))
                    })
                    .child(format!(":{alias}:"))
                    .into_any_element()
            }
            MessageFragment::Mention(user_id) => {
                let label = format!("@{}", user_id.0);
                let (foreground, background) =
                    Self::mention_colors_for_user(affinity_index, current_user_id, user_id);
                Self::render_linked_styled_fragment_text(
                    message_key,
                    index,
                    &label,
                    format!("zbase-mention:{}", user_id.0),
                    foreground,
                    background,
                    compact_inline,
                    selectable_texts,
                    cx,
                )
            }
            MessageFragment::ChannelMention { name } => {
                let label = format!("#{name}");
                Self::render_linked_styled_fragment_text(
                    message_key,
                    index,
                    &label,
                    format!("zbase-channel:{name}"),
                    accent(),
                    accent_soft(),
                    compact_inline,
                    selectable_texts,
                    cx,
                )
            }
            MessageFragment::BroadcastMention(BroadcastKind::Here) => {
                Self::render_styled_fragment_text(
                    message_key,
                    index,
                    "@here".to_string(),
                    warning(),
                    warning_soft(),
                    compact_inline,
                    selectable_texts,
                    cx,
                )
            }
            MessageFragment::BroadcastMention(BroadcastKind::All) => {
                Self::render_styled_fragment_text(
                    message_key,
                    index,
                    "@channel".to_string(),
                    warning(),
                    warning_soft(),
                    compact_inline,
                    selectable_texts,
                    cx,
                )
            }
            MessageFragment::Link { url, display } => {
                let selectable = if compact_inline {
                    resolve_selectable_text_inline(
                        selectable_texts,
                        format!("timeline-{message_key}-link-{index}"),
                        display.clone(),
                        vec![LinkRange {
                            byte_range: 0..display.len(),
                            url: url.clone(),
                        }],
                        Vec::new(),
                        cx,
                    )
                } else {
                    resolve_selectable_text(
                        selectable_texts,
                        format!("timeline-{message_key}-link-{index}"),
                        display.clone(),
                        vec![LinkRange {
                            byte_range: 0..display.len(),
                            url: url.clone(),
                        }],
                        Vec::new(),
                        cx,
                    )
                };
                div()
                    .when(!compact_inline, |container| {
                        container.w_full().min_w(px(0.))
                    })
                    .when(compact_inline, |container| container.flex_1().min_w(px(0.)))
                    .text_size(typography::body())
                    .line_height(typography::font_px(22.))
                    .text_color(rgb(text_primary()))
                    .child(selectable)
                    .into_any_element()
            }
            MessageFragment::Code { text: code, lang } => {
                let theme = crate::views::current_theme();
                let mut styled_ranges = Vec::new();
                if let Some(resolved_lang) =
                    crate::views::code_highlight::resolve_language(lang.as_deref(), code)
                {
                    let key =
                        crate::views::code_highlight::highlight_key(theme, resolved_lang, code);
                    if let Some(cached) = code_highlight_cache.get_for_render(&key, code) {
                        styled_ranges = (*cached).clone();
                    } else if code_highlight_cache.mark_inflight(key) {
                        let code = code.clone();
                        cx.spawn(
                            move |this: gpui_kit::WeakEntity<AppWindow>,
                                  cx: &mut gpui_kit::AsyncApp| {
                                let mut async_app = cx.clone();
                                let background = cx.background_executor().clone();
                                async move {
                                    let ranges = background
                                        .spawn(async move {
                                            crate::views::code_highlight::highlight(
                                                &code,
                                                resolved_lang,
                                                theme,
                                            )
                                        })
                                        .await;
                                    let _ = this.update(&mut async_app, move |this, cx| {
                                        this.code_highlight_cache.insert(key, ranges);
                                        cx.notify();
                                    });
                                }
                            },
                        )
                        .detach();
                    }
                }

                div()
                    // Measure and paint at the same width so wrapped lines stay
                    // inside the block's background, including the final line.
                    .w_full()
                    .min_w(px(0.))
                    .rounded_md()
                    .bg(rgb(panel_alt_bg()))
                    .px_2()
                    .py_1()
                    .text_size(typography::body())
                    .font_family(mono_font_family())
                    .text_size(mono_font_size())
                    .child(resolve_selectable_text(
                        selectable_texts,
                        format!("timeline-{message_key}-code-{index}"),
                        code.clone(),
                        Vec::new(),
                        styled_ranges,
                        cx,
                    ))
                    .into_any_element()
            }
            MessageFragment::Quote(quote) => div()
                .w_full()
                .min_w(px(0.))
                .relative()
                .pl_3()
                .pb_1()
                .text_size(typography::body())
                .text_color(rgb(text_secondary()))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(2.))
                        .rounded_full()
                        .bg(rgb(text_primary())),
                )
                .child(resolve_selectable_text(
                    selectable_texts,
                    format!("timeline-{message_key}-quote-{index}"),
                    quote.clone(),
                    Vec::new(),
                    Vec::new(),
                    cx,
                ))
                .into_any_element(),
        }
    }

    fn render_send_state(
        message_id: &crate::domain::ids::MessageId,
        send_state: &MessageSendState,
        is_thread: bool,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        match send_state {
            // Pending messages are faded in place instead of adding a row.
            MessageSendState::Sent | MessageSendState::Pending => div().into_any_element(),
            MessageSendState::Failed => {
                let retry_message_id = message_id.clone();
                let delete_message_id = message_id.clone();
                div()
                    .pt(px(2.))
                    // Clear of the next message.
                    .pb(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(typography::font_px(12.))
                    .line_height(typography::font_px(16.))
                    .child(crate::views::icon_asset(
                        "assets/icons/alert-triangle.svg",
                        12.,
                        danger(),
                    ))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(danger()))
                            .child("Not sent"),
                    )
                    .child(div().text_color(rgb(text_secondary())).child("·"))
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "timeline-message-retry-{}",
                                message_id.0
                            )))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(link()))
                            .cursor(gpui_kit::CursorStyle::PointingHand)
                            .hover(|style| style.underline())
                            .tooltip(crate::views::tooltip::TextTooltip::single_line(
                                "Send this message again".to_string(),
                            ))
                            .on_mouse_move(hold_message_hover(message_id, is_thread, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.retry_failed_message_send(retry_message_id.clone(), cx);
                            }))
                            .child("Retry"),
                    )
                    .child(div().text_color(rgb(text_secondary())).child("·"))
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "timeline-message-discard-{}",
                                message_id.0
                            )))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(text_secondary()))
                            .cursor(gpui_kit::CursorStyle::PointingHand)
                            .hover(|style| style.underline().text_color(rgb(text_primary())))
                            .tooltip(crate::views::tooltip::TextTooltip::single_line(
                                "Remove this unsent message".to_string(),
                            ))
                            .on_mouse_move(hold_message_hover(message_id, is_thread, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.discard_failed_message(delete_message_id.clone(), cx);
                            }))
                            .child("Delete"),
                    )
                    .into_any_element()
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the explicit inputs of this existing view API."
    )]
    fn render_styled_fragment_text(
        message_key: &str,
        index: usize,
        value: String,
        foreground: u32,
        background: u32,
        compact_inline: bool,
        selectable_texts: &mut HashMap<String, Entity<SelectableText>>,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        let mut styled_ranges = Vec::new();
        if !value.is_empty() {
            styled_ranges.push(StyledRange {
                byte_range: 0..value.len(),
                color: Some(foreground),
                background_color: Some(background),
                bold: true,
                italic: false,
                monospace: false,
                strikethrough: false,
                meta: false,
            });
        }
        let selectable = if compact_inline {
            resolve_selectable_text_inline(
                selectable_texts,
                format!("timeline-{message_key}-styled-{index}"),
                value,
                Vec::new(),
                styled_ranges,
                cx,
            )
        } else {
            resolve_selectable_text(
                selectable_texts,
                format!("timeline-{message_key}-styled-{index}"),
                value,
                Vec::new(),
                styled_ranges,
                cx,
            )
        };
        div()
            .when(!compact_inline, |container| {
                container.w_full().min_w(px(0.))
            })
            .when(compact_inline, |container| container.flex_1().min_w(px(0.)))
            .text_size(typography::body())
            .line_height(typography::font_px(22.))
            .text_color(rgb(text_primary()))
            .child(selectable)
            .into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep the explicit inputs of this existing view API."
    )]
    fn render_linked_styled_fragment_text(
        message_key: &str,
        index: usize,
        value: &str,
        url: String,
        foreground: u32,
        background: u32,
        compact_inline: bool,
        selectable_texts: &mut HashMap<String, Entity<SelectableText>>,
        cx: &mut Context<AppWindow>,
    ) -> AnyElement {
        let link_ranges = if value.is_empty() {
            Vec::new()
        } else {
            vec![LinkRange {
                byte_range: 0..value.len(),
                url,
            }]
        };
        let mut styled_ranges = Vec::new();
        if !value.is_empty() {
            styled_ranges.push(StyledRange {
                byte_range: 0..value.len(),
                color: Some(foreground),
                background_color: Some(background),
                bold: true,
                italic: false,
                monospace: false,
                strikethrough: false,
                meta: false,
            });
        }
        let selectable = if compact_inline {
            resolve_selectable_text_inline(
                selectable_texts,
                format!("timeline-{message_key}-channel-{index}"),
                value.to_string(),
                link_ranges,
                styled_ranges,
                cx,
            )
        } else {
            resolve_selectable_text(
                selectable_texts,
                format!("timeline-{message_key}-channel-{index}"),
                value.to_string(),
                link_ranges,
                styled_ranges,
                cx,
            )
        };
        div()
            .when(!compact_inline, |container| {
                container.w_full().min_w(px(0.))
            })
            .when(compact_inline, |container| container.flex_1().min_w(px(0.)))
            .text_size(typography::body())
            .line_height(typography::font_px(22.))
            .text_color(rgb(text_primary()))
            .child(selectable)
            .into_any_element()
    }

    fn append_find_query_highlight_ranges(
        combined: &str,
        find_query: Option<&str>,
        styled_ranges: &mut Vec<StyledRange>,
    ) {
        let Some(query) = find_query.map(str::trim).filter(|value| !value.is_empty()) else {
            return;
        };
        let haystack = combined.to_ascii_lowercase();
        let needle = query.to_ascii_lowercase();
        if needle.is_empty() {
            return;
        }
        let mut search_from = 0usize;
        while let Some(relative_start) = haystack[search_from..].find(&needle) {
            let start = search_from + relative_start;
            let end = start + needle.len();
            if start < end && end <= combined.len() {
                styled_ranges.push(StyledRange {
                    byte_range: start..end,
                    color: None,
                    background_color: Some(warning_soft()),
                    bold: false,
                    italic: false,
                    monospace: false,
                    strikethrough: false,
                    meta: false,
                });
            }
            search_from = end;
            if search_from >= haystack.len() {
                break;
            }
        }
    }

    fn push_styled_span(
        combined: &mut String,
        styled_ranges: &mut Vec<StyledRange>,
        text: &str,
        foreground: u32,
        background: u32,
    ) {
        let start = combined.len();
        combined.push_str(text);
        let end = combined.len();
        if start < end {
            styled_ranges.push(StyledRange {
                byte_range: start..end,
                color: Some(foreground),
                background_color: Some(background),
                bold: true,
                italic: false,
                monospace: false,
                strikethrough: false,
                meta: false,
            });
        }
    }

    fn push_inline_code_span(
        combined: &mut String,
        styled_ranges: &mut Vec<StyledRange>,
        code: &str,
    ) {
        let start = combined.len();
        combined.push_str(code);
        let end = combined.len();
        if start < end {
            styled_ranges.push(StyledRange::inline_code(start..end));
        }
    }

    fn inline_attachment_placeholder(_emoji_only: bool) -> &'static str {
        "\u{2003}"
    }

    fn push_inline_asset_emoji_attachment(
        combined: &mut String,
        inline_attachments: &mut Vec<InlineAttachment>,
        alias: &str,
        asset_path: &str,
        emoji_only: bool,
    ) {
        let start = combined.len();
        combined.push_str(Self::inline_attachment_placeholder(emoji_only));
        let end = combined.len();
        if start < end {
            inline_attachments.push(InlineAttachment {
                byte_range: start..end,
                source: asset_path.to_string(),
                fallback_text: format!(":{alias}:"),
                size_px: custom_emoji_size_px(emoji_only).round() as u16,
            });
        }
    }

    fn resolved_emoji_render<'a>(
        alias: &str,
        source_ref: Option<&crate::domain::message::EmojiSourceRef>,
        emoji_index: &'a HashMap<String, InlineEmojiRender>,
        emoji_source_index: &'a HashMap<String, InlineEmojiRender>,
    ) -> Option<&'a InlineEmojiRender> {
        if let Some(source_ref) = source_ref
            && let Some(render) = emoji_source_index.get(&source_ref.cache_key())
        {
            return Some(render);
        }
        let key = alias.to_ascii_lowercase();
        emoji_index.get(&key)
    }

    fn inline_emoji_text(
        alias: &str,
        source_ref: Option<&crate::domain::message::EmojiSourceRef>,
        emoji_index: &HashMap<String, InlineEmojiRender>,
        emoji_source_index: &HashMap<String, InlineEmojiRender>,
    ) -> String {
        if let Some(unicode) =
            Self::resolved_emoji_render(alias, source_ref, emoji_index, emoji_source_index)
                .and_then(|render| render.unicode.clone())
        {
            return unicode;
        }
        if let Some(unicode) = standard_emoji_for_alias(alias) {
            return unicode.to_string();
        }
        format!(":{alias}:")
    }

    fn fragment_requires_asset_emoji_box(
        fragment: &MessageFragment,
        emoji_index: &HashMap<String, InlineEmojiRender>,
        emoji_source_index: &HashMap<String, InlineEmojiRender>,
    ) -> bool {
        let MessageFragment::Emoji { alias, source_ref } = fragment else {
            return false;
        };
        Self::resolved_emoji_render(alias, source_ref.as_ref(), emoji_index, emoji_source_index)
            .map(|render| render.unicode.is_none() && render.asset_path.is_some())
            .unwrap_or(false)
    }
}

#[derive(Clone)]
enum InlineTextSegment {
    Text(String),
    InlineCode(String),
    Link(String),
}

fn inline_text_segments(text: &str) -> Vec<InlineTextSegment> {
    let chars = text.chars().collect::<Vec<_>>();
    if chars.is_empty() {
        return vec![InlineTextSegment::Text(String::new())];
    }

    let mut segments = Vec::new();
    let mut current_text = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '`' {
            let start = index + 1;
            if let Some(end) = chars[start..].iter().position(|&ch| ch == '`') {
                let end = start + end;
                if end > start {
                    if !current_text.is_empty() {
                        segments.push(InlineTextSegment::Text(std::mem::take(&mut current_text)));
                    }
                    let code: String = chars[start..end].iter().collect();
                    segments.push(InlineTextSegment::InlineCode(code));
                    index = end + 1;
                    continue;
                }
            }
        }

        if let Some(url_len) = detect_url(&chars, index) {
            if !current_text.is_empty() {
                segments.push(InlineTextSegment::Text(std::mem::take(&mut current_text)));
            }
            let url: String = chars[index..index + url_len].iter().collect();
            segments.push(InlineTextSegment::Link(url));
            index += url_len;
            continue;
        }

        current_text.push(chars[index]);
        index += 1;
    }

    if !current_text.is_empty() {
        segments.push(InlineTextSegment::Text(current_text));
    }
    if segments.is_empty() {
        segments.push(InlineTextSegment::Text(text.to_string()));
    }
    segments
}

const EDITED_LABEL: &str = " (edited)";
/// Padding above a message that starts a new author block.
const TURN_GAP_PX: f32 = 8.;
/// Between the avatar column and the message text.
const AVATAR_TEXT_GAP_PX: f32 = 10.;
/// Height of a reaction tile and side of the add-reaction tile.
const REACTION_TILE_PX: f32 = 24.;

/// A Unicode reaction emoji, the size of a custom one, so it fills its tile.
/// Color emoji carry wide side bearings; centring the glyph in a box as wide
/// as it looks keeps the tile's padding honest.
fn reaction_glyph(emoji: String) -> AnyElement {
    div()
        .w(px(CUSTOM_EMOJI_REACTION_SIZE_PX))
        .text_center()
        .text_size(px(CUSTOM_EMOJI_REACTION_SIZE_PX))
        .line_height(px(CUSTOM_EMOJI_REACTION_SIZE_PX))
        .child(emoji)
        .into_any_element()
}

fn is_inline_fragment(fragment: &MessageFragment) -> bool {
    matches!(
        fragment,
        MessageFragment::Text(_)
            | MessageFragment::InlineCode(_)
            | MessageFragment::Emoji { .. }
            | MessageFragment::Mention(_)
            | MessageFragment::ChannelMention { .. }
            | MessageFragment::BroadcastMention(_)
            | MessageFragment::Link { .. }
    )
}

/// Appends the small secondary "(edited)" annotation after a message's last run.
/// It is drawn at the inline-code size and left out of copied text.
fn append_edited_annotation(text: &mut String, styled_ranges: &mut Vec<StyledRange>) {
    let start = text.len();
    text.push_str(EDITED_LABEL);
    styled_ranges.push(StyledRange {
        byte_range: start..text.len(),
        color: Some(text_secondary()),
        background_color: None,
        bold: false,
        italic: false,
        monospace: false,
        strikethrough: false,
        meta: true,
    });
}

/// Mouse-move handler for a control inside a message that shows its own
/// tooltip: the message stays hovered, and the event stops here.
fn hold_message_hover(
    message_id: &crate::domain::ids::MessageId,
    is_thread: bool,
    cx: &mut Context<AppWindow>,
) -> impl Fn(&gpui_kit::MouseMoveEvent, &mut Window, &mut gpui_kit::App) + 'static {
    let message_id = message_id.clone();
    cx.listener(move |this, _: &gpui_kit::MouseMoveEvent, _, cx| {
        this.set_hovered_message(message_id.clone(), is_thread, cx);
        cx.stop_propagation();
    })
}

/// Quote bar above a reply: who it answers and one line of what they said.
/// Clicking opens the thread.
fn render_reply_quote(
    message_key: &str,
    context: Option<ReplyContext>,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
    on_mouse_move: impl Fn(&gpui_kit::MouseMoveEvent, &mut Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let group = SharedString::from(format!("reply-quote-{message_key}"));
    div()
        .id(SharedString::from(format!("reply-indicator-{message_key}")))
        .group(group.clone())
        .w_full()
        .min_w(px(0.))
        .mt(px(2.))
        .mb(px(2.))
        .pl(px(8.))
        .line_height(typography::font_px(18.))
        .border_l_2()
        .border_color(tint(text_secondary(), 0.55))
        .group_hover(group, |style| style.border_color(rgb(accent())))
        .cursor(gpui_kit::CursorStyle::PointingHand)
        .on_click(on_click)
        .on_mouse_move(on_mouse_move)
        .text_size(typography::caption())
        .text_color(rgb(text_secondary()))
        .child(TruncatedLine::new(match context {
            Some(ReplyContext { author, excerpt }) => vec![
                Segment {
                    text: author,
                    color: rgb(text_primary()).into(),
                    weight: FontWeight::SEMIBOLD,
                },
                Segment {
                    text: if excerpt.is_empty() {
                        String::new()
                    } else {
                        format!("\u{2002}{excerpt}")
                    },
                    color: rgb(text_secondary()).into(),
                    weight: FontWeight::NORMAL,
                },
            ],
            None => vec![Segment {
                text: "Reply in thread".to_string(),
                color: rgb(text_secondary()).into(),
                weight: FontWeight::NORMAL,
            }],
        }))
        .into_any_element()
}

fn hairline(color: u32) -> gpui_kit::Div {
    div().flex_1().min_w(px(16.)).h(px(1.)).bg(rgb(color))
}

/// Centered day label on a hairline ("Yesterday", "Tuesday, Nov 4").
fn day_divider(label: &str, compact: bool) -> AnyElement {
    div()
        .w_full()
        .px_4()
        // The author block below brings its own TURN_GAP_PX, so the rule sits
        // centred between the last message and the next name.
        .pt(px(if compact { 8. } else { 14. }))
        .pb(px(if compact { 2. } else { 8. }))
        .flex()
        .items_center()
        .gap_3()
        .child(hairline(border()))
        .child(
            div()
                .flex_shrink_0()
                .text_size(typography::caption())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(text_secondary()))
                .child(label.to_string()),
        )
        .child(hairline(border()))
        .into_any_element()
}

/// Full-width rule where unread messages begin, labelled at the trailing edge so
/// it never reads as another day divider.
fn new_messages_divider(label: &str, compact: bool) -> AnyElement {
    div()
        .w_full()
        .px_4()
        // Balanced against the TURN_GAP_PX the first unread author block adds.
        .pt(px(if compact { 6. } else { 10. }))
        .pb(px(if compact { 2. } else { 4. }))
        .flex()
        .items_center()
        .gap_2()
        // The label carries the signal; the rule only marks the boundary.
        .child(hairline(new_messages()).bg(tint(new_messages(), 0.4)))
        .child(
            div()
                .flex_shrink_0()
                .text_size(typography::font_px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(new_messages()))
                .child(label.to_string()),
        )
        .into_any_element()
}

/// "2 replies", or "2 replies to Alice Johnson" while the parent's author line
/// is scrolled out of view above the summary.
fn thread_summary_label(reply_count: u32, clipped_parent_author: Option<&str>) -> String {
    let noun = if reply_count == 1 { "reply" } else { "replies" };
    match clipped_parent_author
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        Some(author) => format!("{reply_count} {noun} to {author}"),
        None => format!("{reply_count} {noun}"),
    }
}

/// Opacity of a message body while it is being sent: faded, still readable.
const PENDING_MESSAGE_OPACITY: f32 = 0.7;

/// 12px clock by a message still being sent; hover says so.
fn pending_clock(message_id: &str) -> AnyElement {
    div()
        .id(SharedString::from(format!("timeline-sending-{message_id}")))
        .flex_shrink_0()
        .size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .tooltip(crate::views::tooltip::TextTooltip::single_line(
            "Sending…".to_string(),
        ))
        .child(crate::views::icon_asset(
            "assets/icons/clock.svg",
            12.,
            text_secondary(),
        ))
        .into_any_element()
}

/// Summary under a thread root in the channel: the repliers' faces, "2 replies"
/// and when the last one arrived. The whole row is one 24px target.
fn thread_summary_row(
    message_id: &str,
    reply_count: u32,
    summary: Option<&ThreadSummary>,
    clipped_parent_author: Option<&str>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let group = SharedString::from(format!("timeline-thread-summary-{message_id}"));
    let repliers = summary.map_or(&[][..], |summary| summary.repliers.as_slice());
    let last_reply = summary
        .and_then(|summary| summary.last_reply_ms)
        .map(|timestamp_ms| format!("Last reply {}", compact_date_label(Some(timestamp_ms))));
    div()
        .id(group.clone())
        .group(group.clone())
        .min_h(typography::font_px(24.))
        // Outset so the faces line up with the message text above.
        .ml(px(-4.))
        .pl(px(4.))
        .pr(px(8.))
        .max_w_full()
        .rounded(px(6.))
        .flex()
        .items_center()
        .gap(px(6.))
        .cursor(gpui_kit::CursorStyle::PointingHand)
        .hover(|style| style.bg(tint(text_primary(), 0.06)))
        .when(repliers.is_empty(), |row| row.child(thread_icon(link())))
        .when(!repliers.is_empty(), |row| {
            row.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .children(repliers.iter().map(|replier| {
                        Avatar::render(
                            &replier.display_name,
                            replier.avatar_asset.as_deref(),
                            20.,
                            default_avatar_background(&replier.display_name),
                            text_primary(),
                        )
                    })),
            )
        })
        .child(
            div()
                .flex_shrink_0()
                .text_size(typography::font_px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(link()))
                .child(thread_summary_label(reply_count, clipped_parent_author)),
        )
        .when_some(last_reply, |row, last_reply| {
            row.child(
                div()
                    .flex_shrink_0()
                    .text_size(typography::font_px(12.))
                    .text_color(rgb(text_secondary()))
                    .child(last_reply),
            )
        })
        .child(
            div()
                .flex_shrink_0()
                .text_size(typography::font_px(12.))
                .text_color(gpui_kit::transparent_black())
                .group_hover(group, |style| style.text_color(rgb(text_secondary())))
                .child("View thread"),
        )
}

/// Rule under a thread's root message: "2 replies" leading a hairline that runs
/// to the pane's right inset.
pub(crate) fn thread_replies_divider(reply_count: usize) -> AnyElement {
    div()
        // The pane's 16px inset on both sides, like its rows and the composer.
        .px_4()
        .pt_3()
        .pb_2()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .flex_shrink_0()
                .text_size(typography::caption())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(text_secondary()))
                .child(format!(
                    "{reply_count} {}",
                    if reply_count == 1 { "reply" } else { "replies" }
                )),
        )
        .child(hairline(border()))
        .into_any_element()
}

/// The emoji a reaction tooltip draws large: the same one as its chip.
fn reaction_tooltip_glyph(resolved: Option<&InlineEmojiRender>, alias: &str) -> ReactionGlyph {
    match resolved {
        Some(render) => match (&render.unicode, &render.asset_path) {
            (Some(unicode), _) => ReactionGlyph::Unicode(unicode.clone()),
            (None, Some(asset_path)) => {
                ReactionGlyph::Image(crate::views::normalize_local_source_path(asset_path))
            }
            (None, None) => ReactionGlyph::Missing,
        },
        None => standard_reaction_unicode(alias)
            .map(|unicode| ReactionGlyph::Unicode(unicode.to_string()))
            .unwrap_or(ReactionGlyph::Missing),
    }
}

/// A standard reaction's emoji, named by shortcode (`+1`) or sent as the
/// character itself (`👍`), as the quick-react bar does.
fn standard_reaction_unicode(alias: &str) -> Option<&'static str> {
    standard_emoji_for_alias(alias).or_else(|| emojis::get(alias.trim()).map(emojis::Emoji::as_str))
}

fn reaction_hover_content(
    reaction: &MessageReactionRender,
    glyph: ReactionGlyph,
    current_user_id: Option<&UserId>,
) -> Option<ReactionHoverContent> {
    let names = reaction_actor_names(reaction, current_user_id)?;
    Some(ReactionHoverContent { glyph, names })
}

/// "You, Alice Johnson and Sam Rivera": you first, then everyone else by the
/// name the app shows for them, with the rest counted past eight.
fn reaction_actor_names(
    reaction: &MessageReactionRender,
    current_user_id: Option<&UserId>,
) -> Option<String> {
    const MAX_NAMES: usize = 8;
    let is_me =
        |user_id: &str| current_user_id.is_some_and(|me| me.0.eq_ignore_ascii_case(user_id));
    let mut names = reaction
        .actors
        .iter()
        .filter(|actor| !is_me(&actor.user_id))
        .map(|actor| {
            crate::domain::user::shown_name(&actor.user_id, &actor.display_name).to_string()
        })
        .collect::<Vec<_>>();
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    if reaction.actors.iter().any(|actor| is_me(&actor.user_id)) {
        names.insert(0, "You".to_string());
    }
    let others = names.len().saturating_sub(MAX_NAMES);
    names.truncate(MAX_NAMES);
    if others > 0 {
        names.push(format!(
            "{others} {}",
            if others == 1 { "other" } else { "others" }
        ));
    }
    match names.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
    }
}

/// The chevron on a media preview: right while collapsed, down while shown.
fn media_disclosure_icon(collapsed: bool) -> AnyElement {
    svg()
        .path(if collapsed {
            "assets/icons/chevron-right.svg"
        } else {
            "assets/icons/chevron-down.svg"
        })
        .size(px(14.))
        .flex_shrink_0()
        .text_color(rgb(if collapsed {
            text_secondary()
        } else {
            text_primary()
        }))
        .into_any_element()
}

fn is_emoji_only(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut has_emoji = false;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if ch.is_ascii_alphanumeric() || ch.is_ascii_punctuation() {
            return false;
        }
        has_emoji = true;
    }
    has_emoji
}

fn message_is_emoji_only(fragments: &[MessageFragment], has_attachments: bool) -> bool {
    !fragments.is_empty()
        && !has_attachments
        && fragments.iter().all(|fragment| match fragment {
            MessageFragment::Emoji { .. } => true,
            MessageFragment::Text(text) => is_emoji_only(text),
            _ => false,
        })
}

fn custom_emoji_size_px(emoji_only: bool) -> f32 {
    if emoji_only {
        CUSTOM_EMOJI_EMOJI_ONLY_SIZE_PX
    } else {
        CUSTOM_EMOJI_INLINE_SIZE_PX
    }
}

fn detect_url(chars: &[char], start: usize) -> Option<usize> {
    const HTTPS_PREFIX: [char; 8] = ['h', 't', 't', 'p', 's', ':', '/', '/'];
    const HTTP_PREFIX: [char; 7] = ['h', 't', 't', 'p', ':', '/', '/'];
    const KEYBASE_PREFIX: [char; 10] = ['k', 'e', 'y', 'b', 'a', 's', 'e', ':', '/', '/'];

    let (prefix_len, min_required_end) = if has_prefix(chars, start, &HTTPS_PREFIX) {
        (HTTPS_PREFIX.len(), start + HTTPS_PREFIX.len())
    } else if has_prefix(chars, start, &HTTP_PREFIX) {
        (HTTP_PREFIX.len(), start + HTTP_PREFIX.len())
    } else if has_prefix(chars, start, &KEYBASE_PREFIX) {
        (KEYBASE_PREFIX.len(), start + KEYBASE_PREFIX.len() + 2)
    } else {
        return None;
    };

    let mut end = start + prefix_len;
    while end < chars.len() && !chars[end].is_whitespace() {
        end += 1;
    }

    while end > start && matches!(chars[end - 1], '.' | ',' | ')' | ']' | ';') {
        end -= 1;
    }

    if end > min_required_end {
        Some(end - start)
    } else {
        None
    }
}

fn has_prefix(chars: &[char], start: usize, prefix: &[char]) -> bool {
    if start + prefix.len() > chars.len() {
        return false;
    }

    chars[start..start + prefix.len()]
        .iter()
        .zip(prefix.iter())
        .all(|(left, right)| left == right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_summary_names_the_parent_only_when_it_is_out_of_view() {
        assert_eq!(thread_summary_label(2, None), "2 replies");
        assert_eq!(thread_summary_label(1, None), "1 reply");
        assert_eq!(
            thread_summary_label(2, Some("Alice Johnson")),
            "2 replies to Alice Johnson"
        );
        assert_eq!(thread_summary_label(2, Some("  ")), "2 replies");
    }

    #[test]
    fn keybase_alert_emoji_renders_without_custom_assets_and_preserves_custom_precedence() {
        let mut index = HashMap::new();
        let sources = HashMap::new();
        assert_eq!(
            TimelineList::inline_emoji_text("large_green_circle", None, &index, &sources),
            "🟢"
        );
        index.insert(
            "large_green_circle".into(),
            InlineEmojiRender {
                alias: "large_green_circle".into(),
                unicode: Some("✅".into()),
                asset_path: None,
            },
        );
        assert_eq!(
            TimelineList::inline_emoji_text("large_green_circle", None, &index, &sources),
            "✅",
            "conversation-specific emoji still take precedence over standard aliases"
        );
    }

    #[test]
    fn standard_emoji_alias_resolves_cldr_name_variant() {
        assert_eq!(
            standard_emoji_for_alias("rolling_on_the_floor_laughing"),
            Some("🤣")
        );
    }

    #[test]
    fn inline_text_segments_preserves_shortcodes_in_text() {
        let segments = inline_text_segments("it is funny :rolling_on_the_floor_laughing:");
        let rendered = segments
            .into_iter()
            .map(|segment| match segment {
                InlineTextSegment::Text(text) => text,
                InlineTextSegment::InlineCode(text) => text,
                InlineTextSegment::Link(text) => text,
            })
            .collect::<String>();
        assert_eq!(
            rendered,
            "it is funny :rolling_on_the_floor_laughing:".to_string()
        );
    }

    fn reaction_by(actors: &[(&str, &str)]) -> MessageReactionRender {
        MessageReactionRender {
            emoji: ":thumbsup:".to_string(),
            source_ref: None,
            count: actors.len(),
            actors: actors
                .iter()
                .map(
                    |(user_id, display_name)| crate::models::timeline_model::ReactionActorRender {
                        user_id: user_id.to_string(),
                        display_name: display_name.to_string(),
                    },
                )
                .collect(),
            reacted_by_me: false,
        }
    }

    #[test]
    fn reaction_tooltip_lists_you_first_then_shown_names() {
        let me = UserId::new("robin");
        let reaction = reaction_by(&[
            ("sam", "Sam Rivera"),
            ("robin", "Robin Ellis"),
            ("alice", "Alice Johnson"),
            ("bob", ""),
        ]);
        assert_eq!(
            reaction_actor_names(&reaction, Some(&me)).as_deref(),
            Some("You, Alice Johnson, bob and Sam Rivera")
        );
        assert_eq!(
            reaction_actor_names(&reaction_by(&[("alice", "Alice Johnson")]), Some(&me)).as_deref(),
            Some("Alice Johnson")
        );
        assert_eq!(reaction_actor_names(&reaction_by(&[]), Some(&me)), None);
        let content = reaction_hover_content(
            &reaction_by(&[("robin", "Robin Ellis")]),
            ReactionGlyph::Missing,
            Some(&me),
        )
        .expect("one actor");
        assert_eq!(content.names, "You");
    }

    #[test]
    fn reaction_tooltip_draws_emoji_sent_as_the_character_itself() {
        assert_eq!(
            reaction_tooltip_glyph(None, "👍"),
            ReactionGlyph::Unicode("👍".to_string())
        );
        assert_eq!(
            reaction_tooltip_glyph(None, "+1"),
            ReactionGlyph::Unicode("👍".to_string())
        );
        assert_eq!(
            reaction_tooltip_glyph(None, "team_specific_unknown_emoji"),
            ReactionGlyph::Missing
        );
    }

    #[test]
    fn reaction_tooltip_counts_people_past_eight() {
        let actors = (0..11)
            .map(|index| (format!("user{index:02}"), String::new()))
            .collect::<Vec<_>>();
        let actors = actors
            .iter()
            .map(|(user_id, name)| (user_id.as_str(), name.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            reaction_actor_names(&reaction_by(&actors), None).as_deref(),
            Some("user00, user01, user02, user03, user04, user05, user06, user07 and 3 others")
        );
    }

    #[test]
    fn inline_emoji_prefers_source_ref_render_over_alias_index() {
        let source_ref = crate::domain::message::EmojiSourceRef {
            backend_id: crate::domain::backend::BackendId::new("keybase"),
            ref_key: "emoji:conv=abcd:msg=42".to_string(),
        };
        let mut emoji_index = HashMap::new();
        emoji_index.insert(
            "nice".to_string(),
            InlineEmojiRender {
                alias: "nice".to_string(),
                unicode: Some("🙂".to_string()),
                asset_path: None,
            },
        );
        let mut emoji_source_index = HashMap::new();
        emoji_source_index.insert(
            source_ref.cache_key(),
            InlineEmojiRender {
                alias: "nice".to_string(),
                unicode: Some("😎".to_string()),
                asset_path: None,
            },
        );

        let rendered = TimelineList::inline_emoji_text(
            "nice",
            Some(&source_ref),
            &emoji_index,
            &emoji_source_index,
        );

        assert_eq!(rendered, "😎");
    }

    #[test]
    fn message_is_emoji_only_requires_no_attachments() {
        let fragments = vec![MessageFragment::Emoji {
            alias: "sbx".to_string(),
            source_ref: None,
        }];
        assert!(message_is_emoji_only(&fragments, false));
        assert!(!message_is_emoji_only(&fragments, true));
    }

    #[test]
    fn custom_emoji_size_uses_emoji_only_constant() {
        assert_eq!(custom_emoji_size_px(false), CUSTOM_EMOJI_INLINE_SIZE_PX);
        assert_eq!(custom_emoji_size_px(true), CUSTOM_EMOJI_EMOJI_ONLY_SIZE_PX);
    }
}
