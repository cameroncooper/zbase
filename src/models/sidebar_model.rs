use crate::domain::{
    channel_details::ConversationNotificationSettings, conversation::ConversationGroup,
    ids::SidebarSectionId, route::Route,
};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarRow {
    pub label: String,
    pub team: Option<ConversationGroup>,
    pub unread_count: u32,
    pub mention_count: u32,
    pub route: Route,
    /// Newest message, for the Previews style.
    pub preview: Option<super::sidebar_preview::SidebarPreview>,
    /// Notifications are off: the row is drawn dimmed and plain unread stays quiet.
    pub muted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarSection {
    pub id: SidebarSectionId,
    pub title: String,
    pub rows: Vec<SidebarRow>,
    pub collapsed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SidebarModel {
    pub sections: Vec<SidebarSection>,
    pub recent_rows: Vec<super::recent_sidebar::RecentSidebarRow>,
    pub mode: super::settings_model::SidebarMode,
    pub style: super::settings_model::SidebarStyle,
    /// "Show unread only": list just the unread conversations and the open
    /// one. Mirrors the saved setting, so the sidebar redraws when it changes.
    pub unread_only: bool,
    pub filter: String,
    pub highlighted_route: Option<Route>,
    pub width_px: f32,
    /// What is happening in a conversation right now (typing, an unsent draft, a
    /// failed send), by conversation id. Previews show it instead of the newest message.
    pub live_previews: HashMap<String, super::sidebar_preview::PreviewLive>,
}

/// Conversation rows may represent people or a simple team's general channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarAvatar {
    Participants(Vec<super::conversation_model::AvatarParticipant>),
    Team(String),
}

impl SidebarAvatar {
    pub fn participants(&self) -> &[super::conversation_model::AvatarParticipant] {
        match self {
            Self::Participants(people) => people,
            Self::Team(_) => &[],
        }
    }
}

pub const CONVERSATIONS_SECTION_ID: &str = "dms";

impl SidebarSection {
    pub fn is_team(&self) -> bool {
        self.id.0.starts_with("group_")
    }

    pub fn is_conversations(&self) -> bool {
        self.id.0 == CONVERSATIONS_SECTION_ID
    }

    /// The rows listed: all of them, or while collapsed only those unread and
    /// the one open (`current`), so collapsing never hides news or the
    /// selection.
    pub fn visible_rows<'a>(&'a self, current: &'a Route) -> impl Iterator<Item = &'a SidebarRow> {
        self.rows
            .iter()
            .filter(move |row| !self.collapsed || row.is_unread() || &row.route == current)
    }
}

impl SidebarRow {
    /// Unread activity the row shows a badge or dot for: a mention, any
    /// direct message, or other messages unless the conversation is muted.
    pub fn is_unread(&self) -> bool {
        let direct = matches!(self.route, Route::DirectMessage { .. });
        self.mention_count > 0 || (self.unread_count > 0 && (direct || !self.muted))
    }

    pub fn full_label(&self) -> String {
        self.team.as_ref().map_or_else(
            || self.label.clone(),
            |team| format!("{} #{}", team.display_name, self.label),
        )
    }
}

/// A row's `muted` and `mention_count` for a conversation Keybase reports as
/// `muted` with `mention_count` mentions: the conversation's own notification
/// settings, when set, decide muting, and ignoring mentions drops the badge.
/// Recent and Grouped both build rows with it, so they agree on what's unread.
pub fn row_notifications(
    settings: Option<&ConversationNotificationSettings>,
    muted: bool,
    mention_count: u32,
) -> (bool, u32) {
    match settings {
        Some(settings) if settings.ignore_mentions => (settings.muted, 0),
        Some(settings) => (settings.muted, mention_count),
        None => (muted, mention_count),
    }
}

/// Separate from conversation-route keys: complex teams use this image in group headers.
pub fn team_avatar_key(team_id: &str) -> String {
    format!("sidebar-team:{team_id}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupedPosition {
    Conversations(usize),
    /// The item at this index of [`SidebarModel::teams_items`].
    Teams(usize),
}

/// One entry of Grouped mode's teams list.
#[derive(Clone, Copy, Debug)]
pub enum TeamsItem<'a> {
    Header(&'a SidebarSection),
    Row(&'a SidebarSection, &'a SidebarRow),
}

/// What Grouped mode lists while a conversation is open, in screen order: the
/// Conversations pane's rows, then each other section with its rows. The
/// panes and keyboard movement both read it, so they never disagree.
#[derive(Debug)]
pub struct GroupedListing<'a> {
    /// `None` without a Conversations section, or when "Show unread only"
    /// leaves it empty.
    pub conversations: Option<(&'a SidebarSection, Vec<&'a SidebarRow>)>,
    /// With "Show unread only" on, sections with nothing listed are left out.
    pub teams: Vec<(&'a SidebarSection, Vec<&'a SidebarRow>)>,
}

impl<'a> GroupedListing<'a> {
    /// The teams list: each section's header followed by its listed rows.
    pub fn teams_items(&self) -> impl Iterator<Item = TeamsItem<'a>> + '_ {
        self.teams.iter().flat_map(|(section, rows)| {
            std::iter::once(TeamsItem::Header(section))
                .chain(rows.iter().map(move |row| TeamsItem::Row(section, row)))
        })
    }

    /// Every listed conversation, top to bottom.
    pub fn routes(&self) -> impl Iterator<Item = &'a Route> + '_ {
        self.conversations
            .iter()
            .flat_map(|(_, rows)| rows.iter())
            .chain(self.teams.iter().flat_map(|(_, rows)| rows.iter()))
            .map(|row| &row.route)
    }

    pub fn is_empty(&self) -> bool {
        self.conversations.is_none() && self.teams.is_empty()
    }
}

impl SidebarModel {
    /// Whether `row` is listed while `current` is open: always, unless "Show
    /// unread only" is on; then only when unread or open, so the conversation
    /// being read stays put until the person moves on.
    pub fn lists(&self, row: &SidebarRow, current: &Route) -> bool {
        !self.unread_only || row.is_unread() || &row.route == current
    }

    /// Grouped mode's listing while `current` is open. Conversations come
    /// first whatever the saved section order, as on screen.
    pub fn grouped_listing<'a>(&'a self, current: &'a Route) -> GroupedListing<'a> {
        let keep = |rows: &Vec<&SidebarRow>| !self.unread_only || !rows.is_empty();
        let conversations = self
            .sections
            .iter()
            .find(|section| section.is_conversations())
            .map(|section| {
                let rows = section
                    .rows
                    .iter()
                    .filter(|row| self.lists(row, current))
                    .collect::<Vec<_>>();
                (section, rows)
            })
            .filter(|(_, rows)| keep(rows));
        let teams = self
            .sections
            .iter()
            .filter(|section| !section.is_conversations())
            .map(|section| {
                let rows = section
                    .visible_rows(current)
                    .filter(|row| self.lists(row, current))
                    .collect::<Vec<_>>();
                (section, rows)
            })
            .filter(|(_, rows)| keep(rows))
            .collect();
        GroupedListing {
            conversations,
            teams,
        }
    }

    /// Grouped mode's teams list while `current` is open: every listed
    /// section but Conversations, as its header followed by its listed rows.
    pub fn teams_items<'a>(&'a self, current: &'a Route) -> impl Iterator<Item = TeamsItem<'a>> {
        self.grouped_listing(current)
            .teams_items()
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// Where `route` is listed in Grouped mode while `current` is open;
    /// `None` when it is not listed.
    pub fn grouped_position(&self, route: &Route, current: &Route) -> Option<GroupedPosition> {
        let listing = self.grouped_listing(current);
        let conversations = listing
            .conversations
            .as_ref()
            .and_then(|(_, rows)| rows.iter().position(|row| &row.route == route));
        if let Some(index) = conversations {
            return Some(GroupedPosition::Conversations(index));
        }
        listing
            .teams_items()
            .position(|item| matches!(item, TeamsItem::Row(_, row) if &row.route == route))
            .map(GroupedPosition::Teams)
    }

    /// Recent mode's rows while `current` is open, after the text filter and
    /// "Show unread only". `recent_rows` itself stays whole for the menu bar
    /// panel and the quick switcher.
    pub fn visible_recent_rows<'a>(
        &'a self,
        current: &'a Route,
    ) -> impl Iterator<Item = &'a super::recent_sidebar::RecentSidebarRow> {
        let filter = self.filter.trim().to_lowercase();
        self.recent_rows.iter().filter(move |recent| {
            self.lists(&recent.row, current)
                && (filter.is_empty()
                    || recent.row.full_label().to_lowercase().contains(&filter)
                    || recent.secondary.to_lowercase().contains(&filter)
                    || recent.row.route.label().to_lowercase().contains(&filter))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        conversation::ConversationTeamType,
        ids::{ChannelId, WorkspaceId},
    };

    fn row(id: &str, team: Option<&str>) -> SidebarRow {
        SidebarRow {
            label: id.into(),
            team: team.map(|name| ConversationGroup {
                id: name.into(),
                display_name: name.into(),
                team_type: ConversationTeamType::Complex,
            }),
            unread_count: 1,
            mention_count: 0,
            route: Route::Channel {
                workspace_id: WorkspaceId::new("ws"),
                channel_id: ChannelId::new(id),
            },
            preview: None,
            muted: false,
        }
    }

    #[test]
    fn collapsed_sections_keep_unread_rows_and_the_open_one() {
        let mut read = row("read", Some("alpha"));
        read.unread_count = 0;
        let mut muted = row("muted", Some("alpha"));
        muted.muted = true;
        let mut mentioned = row("mentioned", Some("alpha"));
        mentioned.muted = true;
        mentioned.mention_count = 1;
        let mut open = row("open", Some("alpha"));
        open.unread_count = 0;
        let mut section = SidebarSection {
            id: SidebarSectionId::new("group_alpha"),
            title: "alpha".into(),
            rows: vec![
                read,
                row("unread", Some("alpha")),
                muted,
                mentioned,
                open.clone(),
            ],
            collapsed: false,
        };
        let labels = |section: &SidebarSection| {
            section
                .visible_rows(&open.route)
                .map(|row| row.label.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&section).len(), 5);
        section.collapsed = true;
        assert_eq!(labels(&section), ["unread", "mentioned", "open"]);
    }

    /// Conversations (alice), then alpha collapsed with a1 read and a2
    /// unread, then beta expanded with b1 and b2.
    fn grouped_sidebar() -> SidebarModel {
        let section = |id: &str, rows: Vec<SidebarRow>, collapsed: bool| SidebarSection {
            id: SidebarSectionId::new(id),
            title: id.into(),
            rows,
            collapsed,
        };
        let mut quiet = row("a1", Some("alpha"));
        quiet.unread_count = 0;
        SidebarModel {
            mode: Default::default(),
            style: Default::default(),
            unread_only: false,
            recent_rows: Vec::new(),
            sections: vec![
                section(CONVERSATIONS_SECTION_ID, vec![row("alice", None)], false),
                section("group_alpha", vec![quiet, row("a2", Some("alpha"))], true),
                section(
                    "group_beta",
                    vec![row("b1", Some("beta")), row("b2", Some("beta"))],
                    false,
                ),
            ],
            filter: String::new(),
            highlighted_route: None,
            width_px: 236.,
            live_previews: HashMap::new(),
        }
    }

    #[test]
    fn grouped_positions_count_headers_and_the_rows_shown() {
        let mut sidebar = grouped_sidebar();
        let elsewhere = Route::Preferences;
        let position = |sidebar: &SidebarModel, id: &str, current: &Route| {
            sidebar.grouped_position(&row(id, None).route, current)
        };
        assert_eq!(
            position(&sidebar, "alice", &elsewhere),
            Some(GroupedPosition::Conversations(0))
        );
        assert_eq!(position(&sidebar, "a1", &elsewhere), None);
        assert_eq!(
            position(&sidebar, "a2", &elsewhere),
            Some(GroupedPosition::Teams(1))
        );
        assert_eq!(
            position(&sidebar, "b2", &elsewhere),
            Some(GroupedPosition::Teams(4))
        );
        let a1 = row("a1", None).route;
        assert_eq!(
            position(&sidebar, "a1", &a1),
            Some(GroupedPosition::Teams(1))
        );
        sidebar.sections[1].collapsed = false;
        assert_eq!(
            position(&sidebar, "b2", &elsewhere),
            Some(GroupedPosition::Teams(5))
        );
    }

    #[test]
    fn grouped_positions_index_the_teams_list_as_listed() {
        let mut sidebar = grouped_sidebar();
        let routes = ["a1", "a2", "b1"].map(|id| row(id, None).route);
        for collapsed in [true, false] {
            sidebar.sections[1].collapsed = collapsed;
            for current in routes.iter().chain([&Route::Preferences]) {
                let items = sidebar.teams_items(current).collect::<Vec<_>>();
                assert!(matches!(items[0], TeamsItem::Header(_)));
                for (index, item) in items.iter().enumerate() {
                    if let TeamsItem::Row(_, row) = item {
                        assert_eq!(
                            sidebar.grouped_position(&row.route, current),
                            Some(GroupedPosition::Teams(index)),
                            "{} with {current:?} open",
                            row.label
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn channel_identity_is_available_without_consuming_its_visible_label() {
        let channel = row("alerts-prod-mainnet", Some("chia_network.ent_wallet"));
        assert_eq!(channel.label, "alerts-prod-mainnet");
        assert_eq!(
            channel.full_label(),
            "chia_network.ent_wallet #alerts-prod-mainnet"
        );
        assert_eq!(row("alice", None).full_label(), "alice");
    }

    use crate::{
        domain::ids::DmId,
        models::{
            AppModels,
            recent_sidebar::RecentSidebarRow,
            settings_model::{SettingsModel, SidebarMode},
        },
    };

    fn dm(id: &str) -> SidebarRow {
        SidebarRow {
            team: None,
            route: Route::DirectMessage {
                workspace_id: WorkspaceId::new("ws"),
                dm_id: DmId::new(id),
            },
            ..row(id, None)
        }
    }

    /// A page that is not a conversation, as the main window can show it.
    fn elsewhere() -> Route {
        Route::Activity {
            workspace_id: WorkspaceId::new("ws"),
        }
    }

    fn read(mut row: SidebarRow) -> SidebarRow {
        row.unread_count = 0;
        row
    }

    fn recent(row: SidebarRow) -> RecentSidebarRow {
        RecentSidebarRow {
            is_channel: row.team.is_some(),
            secondary: String::new(),
            row,
        }
    }

    /// Conversations: alice unread, bob read. alpha (expanded): a1 read, a2
    /// unread. beta: b1 and b2 read. Recent, newest first: alice, a1, bob,
    /// a2, b1, b2.
    fn filtered_sidebar(unread_only: bool) -> SidebarModel {
        let mut sidebar = grouped_sidebar();
        sidebar.unread_only = unread_only;
        sidebar.sections[0].rows = vec![dm("alice"), read(dm("bob"))];
        sidebar.sections[1].collapsed = false;
        sidebar.sections[2].rows =
            vec![read(row("b1", Some("beta"))), read(row("b2", Some("beta")))];
        sidebar.recent_rows = [
            dm("alice"),
            read(row("a1", Some("alpha"))),
            read(dm("bob")),
            row("a2", Some("alpha")),
            read(row("b1", Some("beta"))),
            read(row("b2", Some("beta"))),
        ]
        .map(recent)
        .to_vec();
        sidebar
    }

    fn recent_labels(sidebar: &SidebarModel, current: &Route) -> Vec<String> {
        sidebar
            .visible_recent_rows(current)
            .map(|recent| recent.row.label.clone())
            .collect()
    }

    /// Grouped mode as drawn: Conversations rows, then `[section]` headers
    /// each followed by their rows.
    fn grouped_labels(sidebar: &SidebarModel, current: &Route) -> Vec<String> {
        let listing = sidebar.grouped_listing(current);
        let conversations = listing
            .conversations
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|row| row.label.clone()));
        let teams = listing.teams_items().map(|item| match item {
            TeamsItem::Header(section) => format!("[{}]", section.id.0),
            TeamsItem::Row(_, row) => row.label.clone(),
        });
        conversations.chain(teams).collect()
    }

    fn route_of(sidebar: &SidebarModel, label: &str) -> Route {
        sidebar
            .recent_rows
            .iter()
            .find(|recent| recent.row.label == label)
            .map(|recent| recent.row.route.clone())
            .expect("fixture row")
    }

    #[test]
    fn unread_only_lists_only_unread_recent_rows_in_order() {
        let elsewhere = elsewhere();
        assert_eq!(
            recent_labels(&filtered_sidebar(false), &elsewhere),
            ["alice", "a1", "bob", "a2", "b1", "b2"]
        );
        assert_eq!(
            recent_labels(&filtered_sidebar(true), &elsewhere),
            ["alice", "a2"]
        );
        // The menu bar panel and quick switcher read the whole list.
        assert_eq!(filtered_sidebar(true).recent_rows.len(), 6);
    }

    #[test]
    fn unread_only_grouped_lists_conversations_first_and_drops_emptied_sections() {
        let elsewhere = elsewhere();
        assert_eq!(
            grouped_labels(&filtered_sidebar(false), &elsewhere),
            [
                "alice",
                "bob",
                "[group_alpha]",
                "a1",
                "a2",
                "[group_beta]",
                "b1",
                "b2"
            ]
        );
        let sidebar = filtered_sidebar(true);
        assert_eq!(
            grouped_labels(&sidebar, &elsewhere),
            ["alice", "[group_alpha]", "a2"]
        );
        // Nothing unread is ever left out.
        let listed = grouped_labels(&sidebar, &elsewhere);
        for row in sidebar.sections.iter().flat_map(|section| &section.rows) {
            assert_eq!(
                row.is_unread(),
                listed.contains(&row.label),
                "{}",
                row.label
            );
        }
    }

    #[test]
    fn unread_only_with_nothing_unread_lists_nothing_in_either_layout() {
        let mut sidebar = filtered_sidebar(true);
        for row in sidebar
            .sections
            .iter_mut()
            .flat_map(|section| &mut section.rows)
            .chain(sidebar.recent_rows.iter_mut().map(|recent| &mut recent.row))
        {
            row.unread_count = 0;
        }
        let elsewhere = elsewhere();
        assert!(recent_labels(&sidebar, &elsewhere).is_empty());
        assert!(sidebar.grouped_listing(&elsewhere).is_empty());
        // Teams with unread but no direct messages: the Conversations pane goes.
        sidebar.sections[1].rows[1].unread_count = 1;
        let listing = sidebar.grouped_listing(&elsewhere);
        assert!(listing.conversations.is_none());
        assert_eq!(listing.teams.len(), 1);
        // No Conversations section at all.
        sidebar.sections[1].rows[1].unread_count = 0;
        sidebar.sections.remove(0);
        assert!(sidebar.grouped_listing(&elsewhere).is_empty());
        // With the filter off the same sidebar lists everything, as before.
        sidebar.unread_only = false;
        assert_eq!(recent_labels(&sidebar, &elsewhere).len(), 6);
        assert_eq!(sidebar.grouped_listing(&elsewhere).teams.len(), 2);
    }

    #[test]
    fn unread_only_and_the_text_filter_both_apply_in_recent() {
        let mut sidebar = filtered_sidebar(false);
        sidebar.filter = "b".into();
        let elsewhere = elsewhere();
        assert_eq!(recent_labels(&sidebar, &elsewhere), ["bob", "b1", "b2"]);
        sidebar.unread_only = true;
        assert!(recent_labels(&sidebar, &elsewhere).is_empty());
        sidebar.recent_rows[4].row.unread_count = 1;
        assert_eq!(recent_labels(&sidebar, &elsewhere), ["b1"]);
    }

    #[test]
    fn collapsed_sections_list_the_same_rows_with_unread_only_on() {
        let mut sidebar = filtered_sidebar(false);
        sidebar.sections[1].collapsed = true;
        let elsewhere = elsewhere();
        let a1 = route_of(&sidebar, "a1");
        let collapsed_off = [&elsewhere, &a1].map(|current| grouped_labels(&sidebar, current));
        sidebar.unread_only = true;
        let alpha = |labels: &[String]| {
            labels
                .iter()
                .skip_while(|label| *label != "[group_alpha]")
                .take_while(|label| *label != "[group_beta]")
                .cloned()
                .collect::<Vec<_>>()
        };
        for (current, off) in [&elsewhere, &a1].into_iter().zip(&collapsed_off) {
            assert_eq!(alpha(&grouped_labels(&sidebar, current)), alpha(off));
        }
        assert_eq!(
            alpha(&grouped_labels(&sidebar, &a1)),
            ["[group_alpha]", "a1", "a2"]
        );
    }

    #[test]
    fn a_new_message_makes_a_hidden_conversation_listed() {
        let mut sidebar = filtered_sidebar(true);
        let elsewhere = elsewhere();
        assert!(!recent_labels(&sidebar, &elsewhere).contains(&"b1".to_string()));
        sidebar.recent_rows[4].row.unread_count = 1;
        sidebar.sections[2].rows[0].unread_count = 1;
        assert!(recent_labels(&sidebar, &elsewhere).contains(&"b1".to_string()));
        assert_eq!(
            grouped_labels(&sidebar, &elsewhere),
            ["alice", "[group_alpha]", "a2", "[group_beta]", "b1"]
        );
    }

    #[test]
    fn notification_settings_decide_muting_the_same_way_in_both_layouts() {
        use crate::domain::channel_details::ConversationNotificationSettings;
        let mute = ConversationNotificationSettings {
            muted: true,
            ..Default::default()
        };
        let quiet = ConversationNotificationSettings {
            ignore_mentions: true,
            ..Default::default()
        };
        assert_eq!(row_notifications(None, true, 2), (true, 2));
        assert_eq!(row_notifications(Some(&mute), false, 2), (true, 2));
        assert_eq!(row_notifications(Some(&quiet), true, 2), (false, 0));
        let listed = |route: Route, settings, mentions| {
            let (muted, mention_count) = row_notifications(settings, false, mentions);
            let mut sidebar = filtered_sidebar(true);
            let shown = SidebarRow {
                muted,
                mention_count,
                route,
                ..row("x", None)
            };
            sidebar.recent_rows = vec![recent(shown.clone())];
            sidebar.sections = vec![SidebarSection {
                id: SidebarSectionId::new("group_x"),
                title: "x".into(),
                rows: vec![shown],
                collapsed: false,
            }];
            let elsewhere = elsewhere();
            let in_recent = !recent_labels(&sidebar, &elsewhere).is_empty();
            let in_grouped = !sidebar.grouped_listing(&elsewhere).is_empty();
            assert_eq!(in_recent, in_grouped);
            in_recent
        };
        let channel = row("x", None).route;
        // A channel muted in zBase: a message alone stays hidden, a mention lists it.
        assert!(!listed(channel.clone(), Some(&mute), 0));
        assert!(listed(channel.clone(), Some(&mute), 1));
        // Ignoring mentions on a muted channel keeps even a mention quiet.
        let mute_quiet = ConversationNotificationSettings {
            ignore_mentions: true,
            ..mute
        };
        assert!(!listed(channel, Some(&mute_quiet), 1));
        // A muted direct message is listed whenever it is unread.
        assert!(listed(dm("x").route, Some(&mute), 0));
    }

    /// Recent's build applies a conversation's own settings, found under the
    /// same key Grouped's build looks them up by (the route's conversation).
    #[test]
    fn recent_rows_apply_notification_settings_by_conversation() {
        use crate::{
            domain::{
                channel_details::ConversationNotificationSettings,
                conversation::{ConversationKind, ConversationSummary},
                ids::ConversationId,
            },
            models::recent_sidebar::build_recent_rows,
        };
        let summary = |id: &str, kind: ConversationKind, mention_count| ConversationSummary {
            id: ConversationId::new(id),
            title: id.into(),
            group: (kind == ConversationKind::Channel).then(|| ConversationGroup {
                id: "alpha".into(),
                display_name: "alpha".into(),
                team_type: ConversationTeamType::Complex,
            }),
            kind,
            topic: String::new(),
            unread_count: 3,
            mention_count,
            muted: false,
            last_activity_ms: 10,
            last_message: None,
        };
        let channels = [
            summary("quiet", ConversationKind::Channel, 0),
            summary("pinged", ConversationKind::Channel, 1),
            summary("ignored", ConversationKind::Channel, 1),
        ];
        let dms = [summary("alice_example", ConversationKind::DirectMessage, 0)];
        let mute = ConversationNotificationSettings {
            muted: true,
            ..Default::default()
        };
        let notifications = HashMap::from([
            ("quiet".to_string(), mute),
            ("pinged".to_string(), mute),
            (
                "ignored".to_string(),
                ConversationNotificationSettings {
                    ignore_mentions: true,
                    ..mute
                },
            ),
            ("alice_example".to_string(), mute),
        ]);
        let build = |notifications| {
            build_recent_rows(
                &channels,
                &dms,
                &[],
                &WorkspaceId::new("ws"),
                &HashMap::new(),
                notifications,
            )
        };
        let mut sidebar = filtered_sidebar(true);
        sidebar.recent_rows = build(&notifications);
        for recent in &sidebar.recent_rows {
            let key = recent.row.route.conversation_key().expect("conversation");
            assert!(notifications.contains_key(key));
            assert!(recent.row.muted);
        }
        let mut listed = recent_labels(&sidebar, &elsewhere());
        listed.sort();
        assert_eq!(listed, ["alice_example", "pinged"]);
        // Without settings of its own every row keeps Keybase's view: all unread.
        sidebar.recent_rows = build(&HashMap::new());
        assert_eq!(recent_labels(&sidebar, &elsewhere()).len(), 4);
    }

    fn filtered_models(mode: SidebarMode) -> AppModels {
        let mut models = AppModels::empty_with_settings(SettingsModel::default());
        let sidebar = filtered_sidebar(false);
        models.sidebar.sections = sidebar.sections;
        models.sidebar.recent_rows = sidebar.recent_rows;
        models.set_sidebar_unread_only(true);
        models.set_sidebar_mode(mode);
        models.navigation.current = elsewhere();
        models.sidebar.highlighted_route = None;
        models
    }

    /// What the sidebar should draw, worked out from the contract rather than
    /// from the listing code: Recent's rows in order, or Grouped's
    /// Conversations rows then each team's rows (collapsed teams keep unread
    /// and open rows), keeping only unread and open rows when the filter is on.
    fn drawn_routes(models: &AppModels) -> Vec<Route> {
        let current = &models.navigation.current;
        let sidebar = &models.sidebar;
        let shown =
            |row: &SidebarRow| !sidebar.unread_only || row.is_unread() || &row.route == current;
        match sidebar.mode {
            SidebarMode::Recent => sidebar
                .recent_rows
                .iter()
                .map(|recent| &recent.row)
                .filter(|row| shown(row))
                .map(|row| row.route.clone())
                .collect(),
            SidebarMode::Grouped => {
                let conversations = sidebar
                    .sections
                    .iter()
                    .filter(|section| section.is_conversations())
                    .flat_map(|section| &section.rows);
                let teams = sidebar
                    .sections
                    .iter()
                    .filter(|section| !section.is_conversations())
                    .flat_map(|section| {
                        section.rows.iter().filter(|row| {
                            !section.collapsed || row.is_unread() || &row.route == current
                        })
                    });
                conversations
                    .chain(teams)
                    .filter(|row| shown(row))
                    .map(|row| row.route.clone())
                    .collect()
            }
        }
    }

    #[test]
    fn keyboard_walks_exactly_the_conversations_drawn() {
        for mode in [SidebarMode::Recent, SidebarMode::Grouped] {
            for (unread_only, collapsed) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                let mut models = filtered_models(mode);
                models.set_sidebar_unread_only(unread_only);
                models.sidebar.sections[1].collapsed = collapsed;
                for current in ["alice", "a1", "bob", "b2"]
                    .map(|label| route_of(&models.sidebar, label))
                    .into_iter()
                    .chain([elsewhere()])
                {
                    models.navigation.current = current.clone();
                    assert_eq!(
                        models.visible_sidebar_routes(),
                        drawn_routes(&models),
                        "{mode:?}, unread only {unread_only}, collapsed {collapsed}, {current:?} open"
                    );
                }
            }
        }
        // Switching layouts with the filter on keeps it on in both.
        let mut models = filtered_models(SidebarMode::Recent);
        let unread = ["alice", "a2"].map(|label| route_of(&models.sidebar, label));
        assert_eq!(models.visible_sidebar_routes(), unread);
        models.set_sidebar_mode(SidebarMode::Grouped);
        assert_eq!(models.visible_sidebar_routes(), unread);
        models.set_sidebar_mode(SidebarMode::Recent);
        assert_eq!(models.visible_sidebar_routes(), unread);
    }

    #[test]
    fn the_open_conversation_stays_listed_until_the_person_moves_on() {
        for mode in [SidebarMode::Recent, SidebarMode::Grouped] {
            let mut models = filtered_models(mode);
            let [alice, a1, a2] =
                ["alice", "a1", "a2"].map(|label| route_of(&models.sidebar, label));
            // a1 is open and has just been read.
            models.navigation.current = a1.clone();
            models.sidebar.highlighted_route = Some(a1.clone());
            assert_eq!(
                models.visible_sidebar_routes(),
                [alice.clone(), a1.clone(), a2.clone()]
            );
            // Down moves to the next row listed, skipping none.
            models.move_sidebar_highlight(1);
            assert_eq!(
                models.sidebar.highlighted_route,
                Some(a2.clone()),
                "{mode:?}"
            );
            // Once a2 is open, a1 drops off.
            models.navigation.current = a2.clone();
            assert_eq!(models.visible_sidebar_routes(), [alice.clone(), a2.clone()]);
            models.move_sidebar_highlight(-1);
            assert_eq!(models.sidebar.highlighted_route, Some(alice), "{mode:?}");
        }
    }

    #[test]
    fn a_highlight_that_is_not_listed_starts_from_the_ends() {
        for mode in [SidebarMode::Recent, SidebarMode::Grouped] {
            for unread_only in [false, true] {
                let mut models = filtered_models(mode);
                models.set_sidebar_unread_only(unread_only);
                let routes = models.visible_sidebar_routes();
                // After Activity or Search, or hidden by the filter.
                for hidden in [elsewhere(), route_of(&models.sidebar, "b1")] {
                    if routes.contains(&hidden) {
                        continue;
                    }
                    models.sidebar.highlighted_route = Some(hidden.clone());
                    models.move_sidebar_highlight(1);
                    assert_eq!(models.sidebar.highlighted_route.as_ref(), routes.first());
                    models.sidebar.highlighted_route = Some(hidden);
                    models.move_sidebar_highlight(-1);
                    assert_eq!(models.sidebar.highlighted_route.as_ref(), routes.last());
                }
            }
        }
    }

    #[test]
    fn conversations_lead_the_grouped_listing_whatever_the_saved_order() {
        let mut models = filtered_models(SidebarMode::Grouped);
        let conversations = models.sidebar.sections.remove(0);
        models.sidebar.sections.push(conversations);
        let elsewhere = elsewhere();
        assert_eq!(
            grouped_labels(&models.sidebar, &elsewhere),
            ["alice", "[group_alpha]", "a2"]
        );
        assert_eq!(
            models.visible_sidebar_routes()[0],
            route_of(&models.sidebar, "alice")
        );
        models.set_sidebar_unread_only(false);
        assert_eq!(
            grouped_labels(&models.sidebar, &elsewhere)[..2],
            ["alice", "bob"]
        );
    }

    /// A badge update from Keybase reaches the listing with no action by the
    /// person: through the store, into Recent's rows and Grouped's rows.
    #[test]
    fn a_badge_update_lists_a_hidden_conversation_at_once() {
        use crate::{
            domain::{
                backend::{AccountId, BackendId, ProviderConversationRef},
                conversation::{ConversationBadgeCounts, ConversationKind, ConversationSummary},
                ids::ConversationId,
            },
            models::recent_sidebar::build_recent_rows,
            state::{
                AppStore,
                bindings::ConversationBinding,
                event::{BackendEvent, BootstrapPayload, BootstrapSource},
                state::UiState,
            },
        };
        let backend_id = BackendId::new("keybase");
        let id = ConversationId::new("kb_conv:dm-alice");
        let summary = ConversationSummary {
            id: id.clone(),
            title: "alice_example".into(),
            kind: ConversationKind::DirectMessage,
            topic: String::new(),
            group: None,
            unread_count: 0,
            mention_count: 0,
            muted: false,
            last_activity_ms: 10,
            last_message: None,
        };
        let mut store = AppStore::new(UiState::default());
        store.dispatch_backend(BackendEvent::BootstrapLoaded {
            source: BootstrapSource::Server,
            account_id: AccountId::new("account"),
            payload: BootstrapPayload {
                direct_messages: vec![summary],
                conversation_bindings: vec![ConversationBinding {
                    conversation_id: id.clone(),
                    backend_id: backend_id.clone(),
                    account_id: AccountId::new("account"),
                    provider_conversation_ref: ProviderConversationRef::new(&id.0),
                }],
                ..BootstrapPayload::default()
            },
        });
        let listed = |store: &AppStore| {
            let snapshot = store.snapshot();
            let workspace_id = WorkspaceId::new("ws");
            let mut sidebar = filtered_sidebar(true);
            sidebar.recent_rows = build_recent_rows(
                &snapshot.workspace.channels,
                &snapshot.workspace.direct_messages,
                &[],
                &workspace_id,
                &HashMap::new(),
                &HashMap::new(),
            );
            // Grouped's rows, as the window copies them from the store.
            sidebar.sections = vec![SidebarSection {
                id: SidebarSectionId::new(CONVERSATIONS_SECTION_ID),
                title: "Conversations".into(),
                rows: snapshot
                    .sidebar
                    .sections
                    .iter()
                    .flat_map(|section| &section.rows)
                    .filter_map(|row| {
                        Some(SidebarRow {
                            label: row.label.clone(),
                            team: None,
                            unread_count: row.unread_count,
                            mention_count: row.mention_count,
                            route: row.route.clone()?,
                            preview: None,
                            muted: false,
                        })
                    })
                    .collect(),
                collapsed: false,
            }];
            let elsewhere = elsewhere();
            let in_recent = sidebar.visible_recent_rows(&elsewhere).count();
            let in_grouped = sidebar.grouped_listing(&elsewhere).routes().count();
            (in_recent, in_grouped)
        };
        assert_eq!(listed(&store), (0, 0));
        store.dispatch_backend(BackendEvent::ConversationBadgesUpdated {
            backend_id,
            counts: HashMap::from([(
                id,
                ConversationBadgeCounts {
                    unread_count: 1,
                    badge_count: 1,
                },
            )]),
            complete: true,
        });
        assert_eq!(listed(&store), (1, 1));
    }
}
