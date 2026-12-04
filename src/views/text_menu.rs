//! Clipboard menus shared by editable fields and selectable message text.
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{
    AnyElement, App, Context, DismissEvent, Entity, FocusHandle, Focusable, IntoElement,
    ParentElement, Pixels, Point, Subscription, Window, anchored, deferred, px,
};

pub(super) struct TextMenu {
    position: Point<Pixels>,
    menu: Entity<PopupMenu>,
    _dismiss: Subscription,
}

impl TextMenu {
    pub fn new<V: 'static>(
        position: Point<Pixels>,
        focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<V>,
        build: impl FnOnce(PopupMenu) -> PopupMenu,
        dismiss: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
    ) -> Self {
        let menu = PopupMenu::build(window, cx, |menu, _, _| build(menu.action_context(focus)));
        let subscription = cx.subscribe_in(
            &menu,
            window,
            move |this, _, _: &DismissEvent, window, cx| {
                dismiss(this, window, cx);
            },
        );
        menu.focus_handle(cx).focus(window, cx);
        Self {
            position,
            menu,
            _dismiss: subscription,
        }
    }

    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.menu.focus_handle(cx).contains_focused(window, cx)
    }

    pub fn render(&self) -> AnyElement {
        deferred(
            anchored()
                .position(self.position)
                .snap_to_window_with_margin(px(8.))
                .child(self.menu.clone()),
        )
        .with_priority(gpui_kit::base::POPUP_PRIORITY)
        .into_any_element()
    }
}
