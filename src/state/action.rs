use crate::domain::{
    channel_details::ConversationNotificationSettings,
    ids::{ConversationId, MessageId, UserId},
    profile::SocialGraphListType,
    route::Route,
    search::SearchFilter,
    user::UserSummary,
};

use super::state::TimelineKey;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DraftKey {
    Conversation(ConversationId),
    Thread(MessageId),
}

#[derive(Clone, Debug)]
pub enum UiAction {
    Bots {
        conversation_id: ConversationId,
        request: u64,
        operation: crate::domain::bots::BotOperation,
    },
    StartApp,
    LoadTeamDetails {
        team: crate::domain::conversation::ConversationGroup,
    },
    JoinChannel {
        conversation: Box<crate::domain::conversation::ConversationSummary>,
    },
    /// Retry accounts whose backend stopped reconnecting on its own.
    ReconnectAccounts,
    LeaveChannel {
        conversation_id: ConversationId,
    },
    /// Saves a conversation's notification choices on the Keybase server.
    SetConversationNotificationSettings {
        conversation_id: ConversationId,
        settings: ConversationNotificationSettings,
        previous: ConversationNotificationSettings,
    },
    Navigate(Route),
    /// Like Navigate but without triggering LoadConversation.
    /// Used by navigate_to_message to avoid a background load race with JumpToMessage.
    NavigateQuiet(Route),
    NavigateBack,
    OpenThread {
        root_id: MessageId,
    },
    CloseRightPane,
    SetSidebarFilter(String),
    /// The name style changed: rebuild labels that name people.
    RefreshPeopleNames,
    SetSearchQuery(String),
    SubmitSearch,
    OpenNewChat,
    CloseNewChat,
    NewChatSearchUsers {
        query: String,
    },
    NewChatSearchRemote {
        query_id: super::ids::QueryId,
    },
    NewChatAddParticipant {
        user: UserSummary,
    },
    NewChatRemoveParticipant {
        user_id: UserId,
    },
    NewChatCreate,
    QuickSwitcherSearch {
        seq: u64,
        query: String,
    },
    FindInChatSearch {
        seq: u64,
        conversation_id: ConversationId,
        query: String,
    },
    /// Leave a historical message window and reload the active chat's latest page.
    ReturnToLatestMessages,
    ToggleSearchFilter(SearchFilter),
    UpdateDraft {
        key: DraftKey,
        text: String,
    },
    SendMessage {
        key: DraftKey,
    },
    /// Removes a message that failed to send. It never reached Keybase, so
    /// this is local only; messages in any other state are left alone.
    DiscardFailedMessage {
        message_id: MessageId,
    },
    EditMessage {
        conversation_id: ConversationId,
        message_id: MessageId,
        text: String,
    },
    DeleteMessage {
        conversation_id: ConversationId,
        message_id: MessageId,
    },
    SendAttachment {
        key: DraftKey,
        local_path: String,
        filename: String,
        caption: String,
    },
    ReactToMessage {
        conversation_id: ConversationId,
        message_id: MessageId,
        emoji: String,
    },
    StartCall {
        conversation_id: ConversationId,
    },
    MarkConversationRead {
        conversation_id: ConversationId,
        message_id: Option<MessageId>,
        /// True when the person arrived (opened the conversation or brought
        /// the window back with it open); false when a message arrived while
        /// they were watching. Only an arrival sets the catch-up point.
        arrival: bool,
    },
    /// The window came back to the front with this conversation open: an
    /// arrival for Catch me up, sent whether or not a mark-read follows.
    CatchUpArrival {
        conversation_id: ConversationId,
    },
    /// Demo only: puts a catch-up point in place directly, since the demo's
    /// events never arrive in Keybase's order.
    #[cfg(any(test, feature = "demo-fixtures"))]
    DemoSeedCatchUp {
        conversation_id: ConversationId,
        point: Option<crate::state::state::CatchUpPoint>,
    },
    JumpToMessage {
        conversation_id: ConversationId,
        message_id: MessageId,
    },
    LoadOlderMessages {
        key: TimelineKey,
        cursor: String,
    },
    ShowUserProfileCard {
        user_id: UserId,
    },
    ShowUserProfilePanel {
        user_id: UserId,
    },
    OpenOrCreateDirectMessage {
        user_id: UserId,
    },
    RefreshProfilePresence {
        user_id: UserId,
        conversation_id: Option<ConversationId>,
    },
    LoadSocialGraphList {
        user_id: UserId,
        list_type: SocialGraphListType,
    },
    FollowUser {
        user_id: UserId,
    },
    UnfollowUser {
        user_id: UserId,
    },
}
