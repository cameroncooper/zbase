//! Demo-only startup wiring: store seeding, scene selection and theme override.
//! Compiled only with `--features demo-fixtures` (and in tests).
use crate::{
    domain::backend::AccountId,
    domain::ids::ConversationId,
    models::{
        AppModels, demo,
        settings_model::{SidebarStyle, ThemeMode},
    },
    services::backends::demo::DemoBackend,
    state::{
        AppStore,
        action::UiAction,
        event::{BackendEvent, BootstrapPayload, BootstrapSource},
    },
};

pub const ENV_DEMO_SCENE: &str = "ZBASE_DEMO_SCENE";
pub const ENV_DEMO_THEME: &str = "ZBASE_DEMO_THEME";
pub const ENV_DEMO_SIDEBAR_STYLE: &str = "ZBASE_DEMO_SIDEBAR_STYLE";
pub const ENV_DEMO_UNREAD_ONLY: &str = "ZBASE_DEMO_UNREAD_ONLY";
pub const ENV_DEMO_SIDEBAR_WIDTH: &str = "ZBASE_DEMO_SIDEBAR_WIDTH";

/// A UI state the demo build can open into, for repeatable screenshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoScene {
    Chat,
    /// Chat with the sidebar in Grouped (teams and DMs) mode.
    ChatGrouped,
    TeamDetails,
    /// Chat with the Previews sidebar style (latest message under each row).
    ChatPreviews,
    /// Previews sidebar style in Grouped mode.
    ChatPreviewsGrouped,
    /// Grouped mode with the team that holds the open channel collapsed.
    ChatGroupedCollapsed,
    /// Recent mode with "Show unread only" on.
    ChatUnreadOnly,
    /// Grouped mode with "Show unread only" on.
    ChatGroupedUnreadOnly,
    /// "Show unread only" on with every conversation read, on the Activity
    /// page so no open conversation stays listed.
    ChatUnreadOnlyEmpty,
    /// The same in Grouped mode.
    ChatGroupedUnreadOnlyEmpty,
    /// Grouped with "Show unread only" on, direct messages and simple teams
    /// read and team channels unread: the Conversations pane goes.
    ChatGroupedUnreadOnlyTeams,
    /// Previews with live preview lines: someone typing, a draft, a failed send.
    ChatPreviewsLive,
    /// The menu under your name in the sidebar footer.
    IdentityMenu,
    /// The sidebar order pop-up on the list's label.
    OrderMenu,
    /// Send-state feedback: a pending, a failed and an uploading message.
    ChatStates,
    Bots,
    BotDetails,
    BotAccess,
    BotUnrestricted,
    BotAdd,
    BotAddReview,
    BotRemove,
    BotCommands,
    DmDetails,
    BotsDm,
    FeaturedZoom,
    FeaturedZoomReview,
    Thread,
    ThreadEmpty,
    Profile,
    Preferences,
    PreferencesCatchUp,
    /// Settings with Catch me up on and Claude Code not installed.
    PreferencesCatchUpNotInstalled,
    /// Settings with Catch me up on and Claude Code installed, not signed in.
    PreferencesCatchUpNotSignedIn,
    /// Settings with Catch me up on and both question switches on.
    PreferencesCatchUpQuestions,
    QuickSwitcher,
    QuickSwitcherSearch,
    Search,
    SearchEmpty,
    Dm,
    Members,
    Details,
    DetailsDropdown,
    FilesMedia,
    FilesDocuments,
    FilesEmpty,
    /// Members pane with a filter that matches nobody.
    MembersFilterEmpty,
    NewChat,
    /// Chat while the Keybase service connection is lost.
    Offline,
    /// Chat in a window that is not key: neutral selection, no focus ring.
    Inactive,
    /// The composer's format menu open over a draft with a word selected.
    ComposerFormat,
    /// The @mention list over a two-line draft, highlight wrapped to its last
    /// row so the list has scrolled.
    ComposerAutocomplete,
    ReactionTooltip,
    ReactionTooltipLong,
    /// Catch me up: a ready summary of #general's three missed messages.
    CatchUp,
    /// Catch me up: the confirm step before anything is sent.
    CatchUpConfirm,
    /// Catch me up: the messages are being gathered.
    CatchUpGathering,
    /// Catch me up: the summary is being written.
    CatchUpLoading,
    /// Catch me up: the service could not be reached.
    CatchUpFailed,
    /// Catch me up: Claude Code turns out to be signed out.
    CatchUpNotSignedIn,
    /// Catch me up in the Alice DM after reading: nothing new, and the window menu.
    CatchUpCaughtUp,
    /// Catch me up on fictional Spanish lines in #design.
    CatchUpSpanish,
    /// Catch me up: a summary of the last hour.
    CatchUpWindowHour,
    /// Catch me up: a summary since last night.
    CatchUpWindowNight,
    /// Catch me up: a summary of the last 24 hours.
    CatchUpWindowDay,
    /// Catch me up: a summary of a custom range.
    CatchUpWindowCustom,
    /// Catch me up: the window menu open.
    CatchUpMenu,
    /// Catch me up: the custom range's start and end fields.
    CatchUpPicker,
    /// Catch me up: a custom range whose end is before its start.
    CatchUpPickerRefused,
    /// Catch me up: a window with more than 1,000 messages, cut to the newest
    /// 1,000.
    CatchUpOverCap,
    /// Catch me up: a summary with a TL;DR in its tinted box above the bullets.
    CatchUpTldr,
    /// Catch me up: a long answer, shortened (TL;DR to its first sentence,
    /// bullets to 120 words, a bullet saying nothing was addressed dropped).
    CatchUpLongAnswer,
    /// Catch me up: the right-hand panel dragged wide (640 points).
    CatchUpPaneWide,
    /// Catch me up: the right-hand panel at its narrowest (280 points).
    CatchUpPaneNarrow,
    /// Catch me up: the panel's edge focused, with its focus ring.
    CatchUpEdgeFocused,
    /// Catch me up: a summary made with questions on, with its suggested
    /// questions and the question box.
    CatchUpSuggestions,
    /// Catch me up: one question answered with web search on (the amber
    /// "Searched for" strip and "Further reading").
    CatchUpAnswerSearch,
    /// Catch me up: one question answered with web search off.
    CatchUpAnswerNoSearch,
    /// Catch me up: ten questions asked, the box at its limit.
    CatchUpQuestionLimit,
    /// Catch me up: a summary with the questions switch off.
    CatchUpQuestionsOff,
}

impl DemoScene {
    pub const ALL: [Self; 80] = [
        Self::Chat,
        Self::ChatGrouped,
        Self::TeamDetails,
        Self::ChatPreviews,
        Self::ChatPreviewsGrouped,
        Self::ChatGroupedCollapsed,
        Self::ChatUnreadOnly,
        Self::ChatGroupedUnreadOnly,
        Self::ChatUnreadOnlyEmpty,
        Self::ChatGroupedUnreadOnlyEmpty,
        Self::ChatGroupedUnreadOnlyTeams,
        Self::ChatPreviewsLive,
        Self::IdentityMenu,
        Self::OrderMenu,
        Self::ChatStates,
        Self::Bots,
        Self::BotDetails,
        Self::BotAccess,
        Self::BotUnrestricted,
        Self::BotAdd,
        Self::BotAddReview,
        Self::BotRemove,
        Self::BotCommands,
        Self::DmDetails,
        Self::BotsDm,
        Self::FeaturedZoom,
        Self::FeaturedZoomReview,
        Self::Thread,
        Self::ThreadEmpty,
        Self::Profile,
        Self::Preferences,
        Self::PreferencesCatchUp,
        Self::PreferencesCatchUpNotInstalled,
        Self::PreferencesCatchUpNotSignedIn,
        Self::PreferencesCatchUpQuestions,
        Self::QuickSwitcher,
        Self::QuickSwitcherSearch,
        Self::Search,
        Self::SearchEmpty,
        Self::Dm,
        Self::Members,
        Self::Details,
        Self::DetailsDropdown,
        Self::FilesMedia,
        Self::FilesDocuments,
        Self::FilesEmpty,
        Self::MembersFilterEmpty,
        Self::NewChat,
        Self::Offline,
        Self::Inactive,
        Self::ComposerFormat,
        Self::ComposerAutocomplete,
        Self::ReactionTooltip,
        Self::ReactionTooltipLong,
        Self::CatchUp,
        Self::CatchUpConfirm,
        Self::CatchUpGathering,
        Self::CatchUpLoading,
        Self::CatchUpFailed,
        Self::CatchUpNotSignedIn,
        Self::CatchUpCaughtUp,
        Self::CatchUpSpanish,
        Self::CatchUpWindowHour,
        Self::CatchUpWindowNight,
        Self::CatchUpWindowDay,
        Self::CatchUpWindowCustom,
        Self::CatchUpMenu,
        Self::CatchUpPicker,
        Self::CatchUpPickerRefused,
        Self::CatchUpOverCap,
        Self::CatchUpTldr,
        Self::CatchUpLongAnswer,
        Self::CatchUpPaneWide,
        Self::CatchUpPaneNarrow,
        Self::CatchUpEdgeFocused,
        Self::CatchUpSuggestions,
        Self::CatchUpAnswerSearch,
        Self::CatchUpAnswerNoSearch,
        Self::CatchUpQuestionLimit,
        Self::CatchUpQuestionsOff,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::ChatGrouped => "chat-grouped",
            Self::TeamDetails => "team-details",
            Self::ChatPreviews => "chat-previews",
            Self::ChatPreviewsGrouped => "chat-previews-grouped",
            Self::ChatGroupedCollapsed => "chat-grouped-collapsed",
            Self::ChatUnreadOnly => "chat-unread-only",
            Self::ChatGroupedUnreadOnly => "chat-grouped-unread-only",
            Self::ChatUnreadOnlyEmpty => "chat-unread-only-empty",
            Self::ChatGroupedUnreadOnlyEmpty => "chat-grouped-unread-only-empty",
            Self::ChatGroupedUnreadOnlyTeams => "chat-grouped-unread-only-teams",
            Self::ChatPreviewsLive => "chat-previews-live",
            Self::IdentityMenu => "identity-menu",
            Self::OrderMenu => "order-menu",
            Self::ChatStates => "chat-states",
            Self::Bots => "bots",
            Self::BotDetails => "bot-details",
            Self::BotAccess => "bot-access",
            Self::BotUnrestricted => "bot-unrestricted",
            Self::BotAdd => "bot-add",
            Self::BotAddReview => "bot-add-review",
            Self::BotRemove => "bot-remove",
            Self::BotCommands => "bot-commands",
            Self::DmDetails => "dm-details",
            Self::BotsDm => "bots-dm",
            Self::FeaturedZoom => "featured-zoom",
            Self::FeaturedZoomReview => "featured-zoom-review",
            Self::Thread => "thread",
            Self::ThreadEmpty => "thread-empty",
            Self::Profile => "profile",
            Self::Preferences => "preferences",
            Self::PreferencesCatchUp => "preferences-catch-up",
            Self::PreferencesCatchUpNotInstalled => "preferences-catch-up-not-installed",
            Self::PreferencesCatchUpNotSignedIn => "preferences-catch-up-not-signed-in",
            Self::PreferencesCatchUpQuestions => "preferences-catch-up-questions",
            Self::QuickSwitcher => "quick-switcher",
            Self::QuickSwitcherSearch => "quick-switcher-search",
            Self::Search => "search",
            Self::SearchEmpty => "search-empty",
            Self::Dm => "dm",
            Self::Members => "members",
            Self::Details => "details",
            Self::DetailsDropdown => "details-dropdown",
            Self::FilesMedia => "files-media",
            Self::FilesDocuments => "files-documents",
            Self::FilesEmpty => "files-empty",
            Self::MembersFilterEmpty => "members-filter-empty",
            Self::NewChat => "new-chat",
            Self::Offline => "offline",
            Self::Inactive => "inactive",
            Self::ComposerFormat => "composer-format",
            Self::ComposerAutocomplete => "composer-autocomplete",
            Self::ReactionTooltip => "reaction-tooltip",
            Self::ReactionTooltipLong => "reaction-tooltip-long",
            Self::CatchUp => "catch-up",
            Self::CatchUpConfirm => "catch-up-confirm",
            Self::CatchUpGathering => "catch-up-gathering",
            Self::CatchUpLoading => "catch-up-loading",
            Self::CatchUpFailed => "catch-up-failed",
            Self::CatchUpNotSignedIn => "catch-up-not-signed-in",
            Self::CatchUpCaughtUp => "catch-up-caught-up",
            Self::CatchUpSpanish => "catch-up-spanish",
            Self::CatchUpWindowHour => "catch-up-window-hour",
            Self::CatchUpWindowNight => "catch-up-window-night",
            Self::CatchUpWindowDay => "catch-up-window-day",
            Self::CatchUpWindowCustom => "catch-up-window-custom",
            Self::CatchUpMenu => "catch-up-menu",
            Self::CatchUpPicker => "catch-up-picker",
            Self::CatchUpPickerRefused => "catch-up-picker-refused",
            Self::CatchUpOverCap => "catch-up-over-cap",
            Self::CatchUpTldr => "catch-up-tldr",
            Self::CatchUpLongAnswer => "catch-up-long-answer",
            Self::CatchUpPaneWide => "catch-up-pane-wide",
            Self::CatchUpPaneNarrow => "catch-up-pane-narrow",
            Self::CatchUpEdgeFocused => "catch-up-edge-focused",
            Self::CatchUpSuggestions => "catch-up-suggestions",
            Self::CatchUpAnswerSearch => "catch-up-answer-search",
            Self::CatchUpAnswerNoSearch => "catch-up-answer-no-search",
            Self::CatchUpQuestionLimit => "catch-up-question-limit",
            Self::CatchUpQuestionsOff => "catch-up-questions-off",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim().to_ascii_lowercase().replace('_', "-");
        Self::ALL.into_iter().find(|scene| scene.slug() == raw)
    }

    /// `ZBASE_DEMO_SCENE`, defaulting to `chat`. Unknown names fall back to `chat`
    /// with a warning so a typo still produces a usable window.
    pub fn from_env() -> Self {
        let Ok(raw) = std::env::var(ENV_DEMO_SCENE) else {
            return Self::Chat;
        };
        Self::parse(&raw).unwrap_or_else(|| {
            tracing::warn!("unknown {ENV_DEMO_SCENE}={raw:?}; using chat");
            Self::Chat
        })
    }
}

impl DemoScene {
    /// Sidebar style the scene is about, if it is about one.
    pub fn sidebar_style(self) -> Option<SidebarStyle> {
        matches!(
            self,
            Self::ChatPreviews | Self::ChatPreviewsGrouped | Self::ChatPreviewsLive
        )
        .then_some(SidebarStyle::Previews)
    }

    /// The scene is about "Show unread only".
    pub fn unread_only(self) -> bool {
        matches!(
            self,
            Self::ChatUnreadOnly
                | Self::ChatGroupedUnreadOnly
                | Self::ChatUnreadOnlyEmpty
                | Self::ChatGroupedUnreadOnlyEmpty
                | Self::ChatGroupedUnreadOnlyTeams
        )
    }

    /// The scene is about the TL;DR, the shortening or the panel's width: the
    /// demo's canned answer then starts with a TL;DR line, as the real
    /// instructions ask for. Other Catch me up scenes keep a bullets-only
    /// answer, which is also a case that must draw (no TL;DR).
    pub fn answer_has_tldr(self) -> bool {
        matches!(
            self,
            Self::CatchUpTldr
                | Self::CatchUpLongAnswer
                | Self::CatchUpPaneWide
                | Self::CatchUpPaneNarrow
                | Self::CatchUpEdgeFocused
        )
    }

    /// The scene turns the questions switch on, and so does the web search
    /// switch where it is `true` in the second place.
    pub fn question_switches(self) -> (bool, bool) {
        match self {
            Self::PreferencesCatchUpQuestions
            | Self::CatchUpSuggestions
            | Self::CatchUpAnswerSearch => (true, true),
            Self::CatchUpAnswerNoSearch | Self::CatchUpQuestionLimit => (true, false),
            _ => (false, false),
        }
    }

    /// How many questions the scene asks by itself once its summary is ready.
    pub fn questions_to_ask(self) -> usize {
        match self {
            Self::CatchUpAnswerSearch | Self::CatchUpAnswerNoSearch => 1,
            Self::CatchUpQuestionLimit => 10,
            _ => 0,
        }
    }

    /// The width the scene sets the right-hand panel to, in points.
    pub fn right_pane_width(self) -> Option<f32> {
        match self {
            Self::CatchUpPaneWide => Some(640.),
            Self::CatchUpPaneNarrow => Some(280.),
            _ => None,
        }
    }

    /// The scene's conversations are all read.
    pub fn everything_read(self) -> bool {
        matches!(
            self,
            Self::ChatUnreadOnlyEmpty | Self::ChatGroupedUnreadOnlyEmpty
        )
    }

    /// The scene's direct messages and simple teams are read; team channels
    /// keep their unread.
    pub fn conversations_read(self) -> bool {
        self == Self::ChatGroupedUnreadOnlyTeams
    }
}

/// `ZBASE_DEMO_UNREAD_ONLY=1|0` turns "Show unread only" on or off for this
/// run only; otherwise it is on for the scenes about it.
pub fn unread_only_override() -> Option<bool> {
    let Ok(raw) = std::env::var(ENV_DEMO_UNREAD_ONLY) else {
        return DemoScene::from_env().unread_only().then_some(true);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" => Some(true),
        "0" | "false" | "off" => Some(false),
        other => {
            tracing::warn!("unknown {ENV_DEMO_UNREAD_ONLY}={other:?}; using the scene's choice");
            DemoScene::from_env().unread_only().then_some(true)
        }
    }
}

/// `ZBASE_DEMO_SIDEBAR_WIDTH=<px>` opens the sidebar at that width for this run
/// only, kept within the range a drag allows, for shots of a narrow toolbar.
pub fn sidebar_width_override() -> Option<f32> {
    let raw = std::env::var(ENV_DEMO_SIDEBAR_WIDTH).ok()?;
    match raw.trim().parse::<f32>() {
        Ok(width) if width.is_finite() => Some(width),
        _ => {
            tracing::warn!("unknown {ENV_DEMO_SIDEBAR_WIDTH}={raw:?}; keeping the default width");
            None
        }
    }
}

/// `ZBASE_DEMO_SIDEBAR_STYLE=compact|previews` overrides the sidebar style for
/// this run only; otherwise the scene's own style, if it has one.
pub fn sidebar_style_override() -> Option<SidebarStyle> {
    let Ok(raw) = std::env::var(ENV_DEMO_SIDEBAR_STYLE) else {
        return DemoScene::from_env().sidebar_style();
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "compact" => Some(SidebarStyle::Compact),
        "previews" => Some(SidebarStyle::Previews),
        other => {
            tracing::warn!("unknown {ENV_DEMO_SIDEBAR_STYLE}={other:?}; keeping saved style");
            DemoScene::from_env().sidebar_style()
        }
    }
}

/// `ZBASE_DEMO_THEME=light|dark` overrides the theme for this run only.
pub fn theme_override() -> Option<ThemeMode> {
    match std::env::var(ENV_DEMO_THEME)
        .ok()?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "light" => Some(ThemeMode::Light),
        "dark" => Some(ThemeMode::Dark),
        "system" => Some(ThemeMode::System),
        other => {
            tracing::warn!("unknown {ENV_DEMO_THEME}={other:?}; keeping saved theme");
            None
        }
    }
}

/// Feeds the store the events a freshly connected Keybase session would produce,
/// so the first projection already has profiles, presence, members and reactions.
pub fn seed_store(store: &mut AppStore, models: &AppModels, account_id: &AccountId) {
    let conversation_id = ConversationId::new(match &models.navigation.current {
        crate::domain::route::Route::Channel { channel_id, .. } => channel_id.0.clone(),
        crate::domain::route::Route::DirectMessage { dm_id, .. } => dm_id.0.clone(),
        _ => demo::DEMO_GENERAL_ID.to_string(),
    });
    store.dispatch_ui(UiAction::NavigateQuiet(models.navigation.current.clone()));
    let mut events = DemoBackend::people_events(account_id);
    events.push(BackendEvent::BootstrapLoaded {
        source: BootstrapSource::Server,
        account_id: account_id.clone(),
        payload: BootstrapPayload {
            workspace_ids: models.app.open_workspaces.clone(),
            active_workspace_id: Some(models.app.active_workspace_id.clone()),
            workspace_name: models.workspace.workspace_name.clone(),
            channels: models.workspace.channels.clone(),
            direct_messages: models.workspace.direct_messages.clone(),
            selected_conversation_id: Some(conversation_id.clone()),
            account_display_name: Some(demo::DEMO_ME.to_string()),
            ..BootstrapPayload::default()
        },
    });
    events.push(BackendEvent::AccountConnected {
        account_id: account_id.clone(),
    });
    events.extend(DemoBackend::conversation_events(conversation_id.clone()));
    events.extend(DemoBackend::member_events(conversation_id));
    for event in events {
        // Follow-up effects (reloads) are answered by the same fixtures; skip them.
        let _ = store.dispatch_backend(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_names_round_trip() {
        for scene in DemoScene::ALL {
            assert_eq!(DemoScene::parse(scene.slug()), Some(scene));
        }
        assert_eq!(
            DemoScene::parse("Quick_Switcher"),
            Some(DemoScene::QuickSwitcher)
        );
        assert_eq!(DemoScene::parse("nope"), None);
    }

    #[test]
    fn question_scenes_never_turn_search_on_without_questions() {
        for scene in DemoScene::ALL {
            let (questions, search) = scene.question_switches();
            assert!(questions || !search, "{}", scene.slug());
            // A scene that asks by itself has the questions switch on.
            assert!(
                questions || scene.questions_to_ask() == 0,
                "{}",
                scene.slug()
            );
        }
    }
}
