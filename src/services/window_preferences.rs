use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Logical window bounds, excluding width temporarily added for a side pane.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowPreferences {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    /// The width the person chose for the right-hand panel. Optional, so a
    /// file saved before it existed still loads. The only thing here besides
    /// the window's position and size.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "number_or_unset"
    )]
    pub right_pane_width: Option<f32>,
}

/// A width that is not a number (text, a boolean, a list, null) is "not set";
/// it never makes the rest of the file unreadable.
fn number_or_unset<'de, D>(deserializer: D) -> Result<Option<f32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_f64().map(|number| number as f32))
}

impl WindowPreferences {
    /// A full-screen or maximized window has no position or size of its own
    /// to remember, but a changed panel width is still remembered: the saved
    /// geometry with only the width replaced. `None` when nothing was saved
    /// yet or the width is unchanged.
    pub(crate) fn with_pane_width_only(saved: Option<Self>, width: Option<f32>) -> Option<Self> {
        let saved = saved?;
        (saved.right_pane_width != width).then_some(Self {
            right_pane_width: width,
            ..saved
        })
    }

    pub(super) fn path() -> PathBuf {
        super::local_store::paths::data_root().join("window-preferences.json")
    }

    pub fn load() -> Option<Self> {
        Self::load_from(&Self::path())
    }

    pub(crate) fn load_from(path: &Path) -> Option<Self> {
        let mut value: Self = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        // A remembered width that is not a usable number is forgotten, not a
        // reason to lose the window's position.
        if value
            .right_pane_width
            .is_some_and(|width| !width.is_finite() || width <= 0.)
        {
            value.right_pane_width = None;
        }
        value.valid().then_some(value)
    }

    fn valid(self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|v| v.is_finite())
            && self
                .right_pane_width
                .is_none_or(|width| width.is_finite() && width > 0.)
            && self.width > 0.
            && self.height > 0.
    }

    /// Choose the display with greatest overlap; disconnected displays fall
    /// back to the first (primary) display. Keep the whole restored window visible.
    pub fn constrained(self, displays: &[Self], minimum: (f32, f32)) -> Self {
        let Some(mut display) = displays.first().copied() else {
            return self;
        };
        let mut best_overlap = 0.;
        for candidate in displays {
            let overlap = ((self.x + self.width).min(candidate.x + candidate.width)
                - self.x.max(candidate.x))
            .max(0.)
                * ((self.y + self.height).min(candidate.y + candidate.height)
                    - self.y.max(candidate.y))
                .max(0.);
            if overlap > best_overlap {
                display = *candidate;
                best_overlap = overlap;
            }
        }
        let width = self.width.max(minimum.0).min(display.width);
        let height = self.height.max(minimum.1).min(display.height);
        Self {
            x: self.x.clamp(display.x, display.x + display.width - width),
            y: self.y.clamp(display.y, display.y + display.height - height),
            width,
            height,
            right_pane_width: self.right_pane_width,
        }
    }

    pub(crate) fn save_at(self, path: &Path) -> io::Result<()> {
        if !self.valid() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid window bounds",
            ));
        }
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("missing preferences directory"))?;
        fs::create_dir_all(parent)?;
        let temporary = parent.join(format!(
            ".window-preferences-{}-{}.tmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let result = (|| {
            use std::io::Write;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            file.write_all(&serde_json::to_vec(&self)?)?;
            drop(file);
            fs::rename(&temporary, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_geometry_is_atomic_and_survives_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "zbase-window-prefs-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("window.json");
        let value = WindowPreferences {
            x: -900.,
            y: 100.,
            width: 900.,
            height: 850.,
            right_pane_width: Some(612.),
        };
        value.save_at(&path).unwrap();
        assert_eq!(
            serde_json::from_slice::<WindowPreferences>(&fs::read(path).unwrap()).unwrap(),
            value
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
        assert!(
            !WindowPreferences {
                width: f32::NAN,
                ..value
            }
            .valid()
        );
    }
    #[test]
    fn a_remembered_width_that_is_not_a_usable_number_is_forgotten_not_the_window() {
        let dir = std::env::temp_dir().join(format!(
            "zbase-window-prefs-width-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("window.json");
        for bad in [
            "-5.0",
            "0.0",
            "null",
            "\"wide\"",
            "true",
            "[1, 2]",
            "{\"a\": 1}",
        ] {
            fs::write(
                &path,
                format!(
                    r#"{{"x":1.0,"y":2.0,"width":900.0,"height":700.0,"right_pane_width":{bad}}}"#
                ),
            )
            .unwrap();
            let loaded = WindowPreferences::load_from(&path).expect("the window still loads");
            assert_eq!(loaded.right_pane_width, None, "{bad}");
            assert_eq!(loaded.width, 900.);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_full_screen_window_remembers_only_a_changed_panel_width() {
        let saved = WindowPreferences {
            x: 10.,
            y: 20.,
            width: 900.,
            height: 700.,
            right_pane_width: Some(400.),
        };
        // Nothing saved yet: nothing to write.
        assert_eq!(
            WindowPreferences::with_pane_width_only(None, Some(500.)),
            None
        );
        // Unchanged: nothing to write.
        assert_eq!(
            WindowPreferences::with_pane_width_only(Some(saved), Some(400.)),
            None
        );
        // Changed: the saved position and size, with only the width replaced.
        assert_eq!(
            WindowPreferences::with_pane_width_only(Some(saved), Some(520.)),
            Some(WindowPreferences {
                right_pane_width: Some(520.),
                ..saved
            })
        );
    }

    #[test]
    fn restore_handles_removed_displays_and_smaller_screens() {
        let screen = WindowPreferences {
            x: 0.,
            y: 30.,
            width: 1200.,
            height: 800.,
            right_pane_width: None,
        };
        let saved = WindowPreferences {
            x: -1800.,
            y: -200.,
            width: 1500.,
            height: 1000.,
            right_pane_width: None,
        };
        assert_eq!(saved.constrained(&[screen], (780., 680.)), screen);
        let second = WindowPreferences {
            x: -1200.,
            ..screen
        };
        let saved = WindowPreferences {
            x: -1100.,
            y: 100.,
            width: 800.,
            height: 700.,
            right_pane_width: None,
        };
        assert_eq!(saved.constrained(&[screen, second], (780., 680.)), saved);
    }
}
