# Show unread only evidence

These are captures of actual GPUI windows using offline demo fixtures. All people, conversations and messages are fictional. No Keybase account or user files were used.

All captures use this branch with a temporary data directory and the backend skipped (`ZBASE_BENCH_USE_DEMO=1 ZBASE_BENCH_SKIP_BACKEND=1`), choosing the scene with `ZBASE_DEMO_SCENE`, the theme with `ZBASE_DEMO_THEME` and, for the narrow cases, the sidebar width with `ZBASE_DEMO_SIDEBAR_WIDTH`. The shell screenshot API failed on this machine, so the windows were exported through computer use.

| File | Scene | What it shows |
|---|---|---|
| `unread-only-off.jpg` | `chat-grouped`, light | Filter off: every conversation, button unlit |
| `unread-only-on.jpg` | `chat-grouped-unread-only`, light | Filter on: only unread conversations plus the open one, button lit |
| `dark-unread-only-off.jpg` / `dark-unread-only-on.jpg` | the same, dark | The same pair in the dark theme |
| `button-hover.jpg` | `chat-grouped-unread-only`, dark | Tooltip "Show unread only ⌥⌘3" |
| `sort-menu.jpg` | `chat-grouped-unread-only`, dark | Sort/Group menu with the new checked entry |
| `view-menu.jpg` | `chat-grouped-unread-only`, dark | View menu entry with ⌥⌘3 |
| `dark-empty-grouped.jpg` | `chat-grouped-unread-only-empty`, dark | Grouped layout with nothing unread: "No unread conversations" |
| `light-empty-recent.jpg` | `chat-unread-only-empty`, light | Recent layout with nothing unread |
| `light-sidebar-210.jpg` | sidebar 210 px, light | Below 224 px the button gives way; the Sort/Group button shows pressed while the filter is on |
| `light-sidebar-190-on.jpg` / `light-sidebar-190-off-from-view-menu.jpg` | sidebar 190 px, light | Below 200 px, where Zbase hides the toolbar buttons, View › Show unread only still turns the filter off |
