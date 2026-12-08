use crate::app::assets::KbuiAssets;
use crate::app::commands;
use crate::app::window::{open_clicked_notification, open_main_window, show_main_window};
use crate::services::status_item::StatusItemEvent;
use crate::views::menubar_panel;
use gpui_kit::{Menu, MenuItem, SystemMenuType};

pub fn run() {
    let application = gpui_kit::application().with_assets(KbuiAssets {});

    // On macOS, clicking the Dock icon brings back the main window, which
    // closing only takes off screen, or opens one if there is none.
    application.on_reopen(|cx| {
        if cfg!(target_os = "macos") {
            show_main_window(cx);
        }
    });

    application.run(|cx| {
        gpui_kit::init(cx);
        // On platforms without a Dock/Menu affordance, quit when the last window closes.
        if !cfg!(target_os = "macos") {
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    // Any Claude Code run is ended before the app goes.
                    crate::catch_up::runner::end_all_runs_for_quit();
                    cx.quit();
                }
            })
            .detach();
        }
        // At application level, so it runs however the windows came and went:
        // a Claude Code process group is its own and would outlive Zbase.
        cx.on_app_quit(|_| {
            crate::catch_up::runner::end_all_runs_for_quit();
            std::future::ready(())
        })
        .detach();

        super::key_bindings::install(cx);
        // App-wide, so they work from any window, including the menu bar panel.
        cx.on_action(|_: &commands::HideApp, cx| cx.hide());
        cx.on_action(|_: &commands::HideOtherApps, cx| cx.hide_other_apps());
        cx.on_action(|_: &commands::ShowAllApps, cx| cx.unhide_other_apps());
        cx.set_menus(app_menus());
        // Before the main window, so its first unread count reaches the icon.
        if let Some(mut events) = crate::services::status_item::start() {
            cx.spawn(async move |cx| {
                while let Some(event) = events.recv().await {
                    cx.update(|cx| match event {
                        StatusItemEvent::Clicked { display, icon } => {
                            menubar_panel::toggle(display, icon, cx);
                        }
                        StatusItemEvent::ClickedOutside => {
                            menubar_panel::close(cx);
                        }
                    });
                }
            })
            .detach();
        }
        open_main_window(cx);
        if let Some(mut clicks) = crate::services::notifications_service::start() {
            cx.spawn(async move |cx| {
                while let Some(click) = clicks.recv().await {
                    cx.update(|cx| open_clicked_notification(click, cx));
                }
            })
            .detach();
        }
    });
}

/// The macOS menu bar: the app menu carries Settings… (⌘,), the standard Hide
/// items (⌘H, ⌥⌘H) and Quit, so they are discoverable outside the keyboard. Shortcuts shown come from the key bindings.
fn app_menus() -> Vec<Menu> {
    vec![
        Menu {
            disabled: false,
            name: "zBase".into(),
            items: vec![
                MenuItem::action("Check for Updates…", commands::CheckForUpdates),
                MenuItem::action("Settings…", commands::OpenPreferences),
                MenuItem::separator(),
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Hide zBase", commands::HideApp),
                MenuItem::action("Hide Others", commands::HideOtherApps),
                MenuItem::action("Show All", commands::ShowAllApps),
                MenuItem::separator(),
                MenuItem::action("Quit zBase", commands::QuitApp),
            ],
        },
        // The sidebar order and filter; the main window keeps their check marks.
        Menu {
            disabled: false,
            name: VIEW_MENU.into(),
            items: vec![
                MenuItem::action(SORT_BY_RECENT_ITEM, commands::SortSidebarByRecent),
                MenuItem::action(GROUP_BY_TEAM_ITEM, commands::GroupSidebarByTeam),
                MenuItem::separator(),
                MenuItem::action(SHOW_UNREAD_ONLY_ITEM, commands::ToggleSidebarUnreadOnly),
            ],
        },
    ]
}

pub const VIEW_MENU: &str = "View";
pub const SORT_BY_RECENT_ITEM: &str = "Sort by Recent";
pub const GROUP_BY_TEAM_ITEM: &str = "Group by Team";
pub const SHOW_UNREAD_ONLY_ITEM: &str = "Show Unread Only";
