//! Split geometry and split modes, ported from `pane_group.rs` / `pane.rs`.
//!
//! The original `SplitDirection::vertical`/`horizontal` read
//! `WorkspaceSettings::get_global`; those two constructors are excluded here
//! and belong to the settings-interface layer. Serde/JsonSchema derives are
//! deferred: they arrive with the LayoutStore interface and the split actions
//! in the assembly layer, at which point `serde`/`schemars` enter this crate's
//! dependency set deliberately.

use gpui::{Axis, Bounds, Pixels, point, size};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitDirection {
    Up,
    Down,
    Left,
    Right,
}

impl std::fmt::Display for SplitDirection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SplitDirection::Up => write!(f, "up"),
            SplitDirection::Down => write!(f, "down"),
            SplitDirection::Left => write!(f, "left"),
            SplitDirection::Right => write!(f, "right"),
        }
    }
}

impl SplitDirection {
    pub fn all() -> [Self; 4] {
        [Self::Up, Self::Down, Self::Left, Self::Right]
    }

    pub fn edge(&self, rect: Bounds<Pixels>) -> Pixels {
        match self {
            Self::Up => rect.origin.y,
            Self::Down => rect.bottom_left().y,
            Self::Left => rect.bottom_left().x,
            Self::Right => rect.bottom_right().x,
        }
    }

    pub fn along_edge(&self, bounds: Bounds<Pixels>, length: Pixels) -> Bounds<Pixels> {
        match self {
            Self::Up => Bounds {
                origin: bounds.origin,
                size: size(bounds.size.width, length),
            },
            Self::Down => Bounds {
                origin: point(bounds.bottom_left().x, bounds.bottom_left().y - length),
                size: size(bounds.size.width, length),
            },
            Self::Left => Bounds {
                origin: bounds.origin,
                size: size(length, bounds.size.height),
            },
            Self::Right => Bounds {
                origin: point(bounds.bottom_right().x - length, bounds.bottom_left().y),
                size: size(length, bounds.size.height),
            },
        }
    }

    pub fn axis(&self) -> Axis {
        match self {
            Self::Up | Self::Down => Axis::Vertical,
            Self::Left | Self::Right => Axis::Horizontal,
        }
    }

    pub fn increasing(&self) -> bool {
        match self {
            Self::Left | Self::Up => false,
            Self::Down | Self::Right => true,
        }
    }

    pub fn opposite(&self) -> Self {
        match self {
            Self::Down => Self::Up,
            Self::Up => Self::Down,
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum SplitMode {
    /// Clone the current pane.
    #[default]
    ClonePane,
    /// Create an empty new pane.
    EmptyPane,
    /// Move the item into a new pane. This will map to nop if only one pane exists.
    MovePane,
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, point, px, size};

    #[gpui::test]
    fn split_direction_geometry_is_directionally_correct(_cx: &mut TestAppContext) {
        let bounds = Bounds {
            origin: point(px(10.), px(20.)),
            size: size(px(100.), px(50.)),
        };
        assert_eq!(SplitDirection::Up.edge(bounds), px(20.));
        assert_eq!(SplitDirection::Down.edge(bounds), px(70.));
        assert_eq!(SplitDirection::Left.edge(bounds), px(10.));
        assert_eq!(SplitDirection::Right.edge(bounds), px(110.));

        let strip = SplitDirection::Right.along_edge(bounds, px(8.));
        assert_eq!(strip.origin.x, px(102.));
        // Mirrors the original `along_edge`, which anchors Right to
        // `bottom_left().y` rather than `origin.y`.
        assert_eq!(strip.origin.y, bounds.bottom_left().y);
        assert_eq!(strip.size.width, px(8.));
        assert_eq!(strip.size.height, px(50.));

        assert_eq!(SplitDirection::Up.axis(), Axis::Vertical);
        assert_eq!(SplitDirection::Left.axis(), Axis::Horizontal);
        assert!(!SplitDirection::Up.increasing());
        assert!(SplitDirection::Down.increasing());
        assert_eq!(SplitDirection::Left.opposite(), SplitDirection::Right);
        assert_eq!(format!("{}", SplitDirection::Down), "down");
        assert_eq!(SplitDirection::all().len(), 4);
    }

    #[gpui::test]
    fn split_mode_defaults_to_cloning_the_pane(_cx: &mut TestAppContext) {
        assert_eq!(SplitMode::default(), SplitMode::ClonePane);
    }
}
