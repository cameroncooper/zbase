use gpui_kit::{Action, actions};

actions!(
    zbase,
    [
        NavigateBack,
        NavigateForward,
        ShowHome,
        ShowActivity,
        OpenPreferences,
        CheckForUpdates,
        SortSidebarByRecent,
        GroupSidebarByTeam,
        ToggleSidebarUnreadOnly,
        ToggleThreadPane,
        ToggleMembersPane,
        ToggleDetailsPane,
        CatchMeUp,
        OpenFilesPane,
        // Steps of the right-hand panel's focused edge (Left, Right, and with
        // Shift the larger steps); bound only in the edge's own key context.
        WidenRightPane,
        NarrowRightPane,
        WidenRightPaneMore,
        NarrowRightPaneMore,
        OpenSearchPane,
        OpenSearch,
        AcceptAutocomplete,
        ConfirmPrimary,
        OpenQuickSwitcherRecent2,
        OpenQuickSwitcherRecent3,
        OpenQuickSwitcherRecent4,
        OpenQuickSwitcherRecent5,
        SelectPrevious,
        SelectNext,
        SelectSidebarPrevious,
        SelectSidebarNext,
        ActivateSidebarSelection,
        ToggleQuickSwitcher,
        OpenNewChat,
        StartNewChat,
        FormatBold,
        FormatItalic,
        FormatCode,
        ToggleFindInChat,
        CloseFindInChat,
        FindNextMatch,
        FindPrevMatch,
        ToggleCommandPalette,
        ToggleKeybaseInspector,
        ToggleBenchmarkCapture,
        DismissOverlays,
        DismissHoverToolbar,
        EditLastMessage,
        CancelEdit,
        ToggleSplashScreen,
        CloseWindow,
        QuitApp,
        HideApp,
        HideOtherApps,
        ShowAllApps,
    ]
);

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = zbase, no_json)]
pub struct OpenUrl {
    pub url: String,
}
