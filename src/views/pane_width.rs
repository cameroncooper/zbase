//! The one rule for the width of the right-hand panel (Details, Members,
//! Files, Catch me up and the rest share it): pure, with no GPUI, so the drag,
//! the key steps, the remembered width and the layout all use the same clamp.
//!
//! The person's chosen width is kept apart from the width drawn. A smaller
//! window or a wider conversation list changes only what is drawn; the choice
//! is changed only by a drag or a key step.
use crate::views::{MAIN_PANEL_MIN_WIDTH_PX, SHELL_GAP_PX, SHELL_HORIZONTAL_PADDING_PX};

/// The narrowest the panel is ever drawn.
pub const PANE_MIN_WIDTH_PX: f32 = 280.0;
/// The widest the panel floats at over the conversation in a window too
/// narrow for three columns.
pub const OVERLAY_MAX_WIDTH_PX: f32 = 520.0;
/// A key step on the focused edge (Left wider, Right narrower).
pub const PANE_KEY_STEP_PX: f32 = 24.0;
/// A key step with Shift.
pub const PANE_KEY_STEP_LARGE_PX: f32 = 96.0;
/// The key context of the focused edge. The arrow-key steps are bound here
/// and nowhere else, so arrow keys elsewhere are unaffected.
pub const PANE_EDGE_KEY_CONTEXT: &str = "PaneResizeEdge";
/// The width of a panel nobody has resized.
pub const PANE_DEFAULT_WIDTH_PX: f32 = 360.0;

/// The room for the panel inline: the window, less the outer padding, the
/// conversation list, the conversation's minimum width and the gaps.
pub fn pane_room(window_width: f32, sidebar_width: f32) -> f32 {
    window_width
        - SHELL_HORIZONTAL_PADDING_PX
        - sidebar_width
        - MAIN_PANEL_MIN_WIDTH_PX
        - 2.0 * SHELL_GAP_PX
}

/// The one clamp: never under 280, and never over the room when the room is
/// at least 280. A request that is not a number is the floor.
pub fn clamp_pane_width(requested: f32, room: f32) -> f32 {
    let wanted = if requested.is_nan() {
        PANE_MIN_WIDTH_PX
    } else {
        requested.max(PANE_MIN_WIDTH_PX)
    };
    if room >= PANE_MIN_WIDTH_PX {
        wanted.min(room)
    } else {
        PANE_MIN_WIDTH_PX
    }
}

/// A key step on the focused edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneStep {
    Wider,
    Narrower,
    MuchWider,
    MuchNarrower,
}

impl PaneStep {
    fn delta(self) -> f32 {
        match self {
            Self::Wider => PANE_KEY_STEP_PX,
            Self::Narrower => -PANE_KEY_STEP_PX,
            Self::MuchWider => PANE_KEY_STEP_LARGE_PX,
            Self::MuchNarrower => -PANE_KEY_STEP_LARGE_PX,
        }
    }
}

/// How the panel is laid out: its drawn width, and whether it floats over the
/// conversation (a window with no room for three columns).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneLayout {
    pub width: f32,
    pub overlay: bool,
}

/// A drag in progress. The room is worked out when the drag starts and held
/// while it lasts, so a drag never resizes the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneDrag {
    room: f32,
}

/// The person's chosen width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneWidthChoice {
    chosen: f32,
}

impl PaneWidthChoice {
    /// From the remembered width: a missing, zero, negative or non-numeric
    /// value is the default; anything under 280 is 280.
    pub fn from_saved(saved: Option<f32>) -> Self {
        let chosen = match saved {
            Some(width) if width.is_finite() => width.max(PANE_MIN_WIDTH_PX),
            _ => PANE_DEFAULT_WIDTH_PX,
        };
        Self { chosen }
    }

    pub fn chosen(&self) -> f32 {
        self.chosen
    }

    /// What is drawn for this window and conversation list. Never changes the
    /// choice.
    pub fn layout(&self, window_width: f32, sidebar_width: f32) -> PaneLayout {
        let room = pane_room(window_width, sidebar_width);
        if room >= PANE_MIN_WIDTH_PX {
            return PaneLayout {
                width: clamp_pane_width(self.chosen, room),
                overlay: false,
            };
        }
        // No room for three columns: it floats over the conversation, never
        // over the conversation list.
        let beside_list = window_width - SHELL_HORIZONTAL_PADDING_PX - sidebar_width - SHELL_GAP_PX;
        PaneLayout {
            width: self.chosen.min(OVERLAY_MAX_WIDTH_PX).min(beside_list),
            overlay: true,
        }
    }

    pub fn begin_drag(&self, window_width: f32, sidebar_width: f32) -> PaneDrag {
        PaneDrag {
            room: reach(window_width, sidebar_width),
        }
    }

    /// The new chosen width for a drag that asks for `requested`.
    pub fn drag_to(&mut self, drag: &PaneDrag, requested: f32) -> f32 {
        self.chosen = clamp_pane_width(requested, drag.room);
        self.chosen
    }

    /// The width to save when the drag ends.
    pub fn end_drag(&mut self, _drag: PaneDrag) -> f32 {
        self.chosen
    }

    /// A key step from the width drawn now. Returns the new chosen width, to
    /// save.
    pub fn step(&mut self, step: PaneStep, window_width: f32, sidebar_width: f32) -> f32 {
        let room = reach(window_width, sidebar_width);
        let from = clamp_pane_width(self.chosen, room);
        self.chosen = clamp_pane_width(from + step.delta(), room);
        self.chosen
    }
}

/// How wide a drag or a key step may make the panel in this window: the room
/// inline, and in a window with no room for three columns (where the panel
/// floats) as wide as it floats.
fn reach(window_width: f32, sidebar_width: f32) -> f32 {
    let room = pane_room(window_width, sidebar_width);
    if room >= PANE_MIN_WIDTH_PX {
        return room;
    }
    let beside_list = window_width - SHELL_HORIZONTAL_PADDING_PX - sidebar_width - SHELL_GAP_PX;
    OVERLAY_MAX_WIDTH_PX.min(beside_list).max(PANE_MIN_WIDTH_PX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_starts_from_the_width_drawn_not_a_chosen_width_that_no_longer_fits() {
        let (window, sidebar) = (1_200.0, 236.0);
        let room = pane_room(window, sidebar);
        let mut choice = PaneWidthChoice::from_saved(Some(1_500.0));
        assert_eq!(
            choice.step(PaneStep::Narrower, window, sidebar),
            room - 24.0
        );
        let mut choice = PaneWidthChoice::from_saved(Some(1_500.0));
        assert_eq!(choice.step(PaneStep::Wider, window, sidebar), room);
    }

    #[test]
    fn a_drag_keeps_the_room_it_began_with_when_the_window_changes_after() {
        let mut choice = PaneWidthChoice::from_saved(Some(400.0));
        let drag = choice.begin_drag(1_400.0, 236.0);
        assert_eq!(choice.drag_to(&drag, 9_000.0), pane_room(1_400.0, 236.0));
    }

    #[test]
    fn a_window_with_no_room_floats_the_pane_and_keeps_the_choice() {
        let choice = PaneWidthChoice::from_saved(Some(700.0));
        let layout = choice.layout(800.0, 236.0);
        assert!(layout.overlay);
        assert_eq!(layout.width, OVERLAY_MAX_WIDTH_PX);
        assert_eq!(choice.chosen(), 700.0);
    }

    #[test]
    fn a_width_that_is_not_a_number_is_never_applied() {
        assert_eq!(clamp_pane_width(f32::NAN, 900.0), PANE_MIN_WIDTH_PX);
        assert_eq!(clamp_pane_width(f32::INFINITY, 900.0), 900.0);
        assert_eq!(
            clamp_pane_width(f32::NEG_INFINITY, 900.0),
            PANE_MIN_WIDTH_PX
        );
        assert_eq!(
            PaneWidthChoice::from_saved(Some(f32::NAN)).chosen(),
            PANE_DEFAULT_WIDTH_PX
        );
    }
}
