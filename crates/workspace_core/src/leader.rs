//! Neutral follow/leader abstractions for pane rendering.
//!
//! The original `pane_group.rs` polluted the layout code with
//! `CollaboratorId` (a client-crate type), `FollowerState`, `AnyActiveCall`
//! and `Arc<AppState>`. Here the leader identity is a plain core enum, and
//! the decoration a pane receives is pure gpui data. `workspace-collab`
//! computes `LeaderDecoration` by mapping its `CollaboratorId` onto
//! [`LeaderId`] and passes the result through the render-time decorator
//! object; core never learns what a peer, agent, or remote project is.

use gpui::{AnyElement, Hsla};

/// Identity of whoever is leading a follow session, without the client crate.
///
/// `workspace-collab` converts `CollaboratorId::PeerId(peer)` to
/// [`LeaderId::Peer`] and `CollaboratorId::Agent` to [`LeaderId::Agent`] at
/// the boundary.
#[derive(Copy, Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum LeaderId {
    Peer(u64),
    Agent,
}

/// Per-pane leader styling computed at render time.
///
/// Both fields are pure gpui values, so the pane-group layout can apply them
/// without knowing anything about collaboration.
#[derive(Default)]
pub struct LeaderDecoration {
    pub border: Option<Hsla>,
    pub status_box: Option<AnyElement>,
}

impl LeaderDecoration {
    pub fn new(border: Option<Hsla>, status_box: Option<AnyElement>) -> Self {
        Self { border, status_box }
    }

    pub fn with_border(color: Hsla) -> Self {
        Self {
            border: Some(color),
            status_box: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.border.is_none() && self.status_box.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{IntoElement, TestAppContext, div, green, red};
    use std::collections::HashMap;

    #[gpui::test]
    fn leader_ids_are_distinct_and_usable_as_keys(_cx: &mut TestAppContext) {
        let mut states: HashMap<LeaderId, usize> = HashMap::default();
        states.insert(LeaderId::Peer(7), 1);
        states.insert(LeaderId::Peer(8), 2);
        states.insert(LeaderId::Agent, 3);

        assert_eq!(states.get(&LeaderId::Peer(7)), Some(&1));
        assert_eq!(states.get(&LeaderId::Peer(9)), None);
        assert_eq!(states.get(&LeaderId::Agent), Some(&3));
        assert_ne!(LeaderId::Peer(0), LeaderId::Agent);
    }

    #[gpui::test]
    fn decorations_compose_from_pure_gpui_data(_cx: &mut TestAppContext) {
        assert!(LeaderDecoration::default().is_empty());

        let bordered = LeaderDecoration::with_border(red());
        assert!(!bordered.is_empty());
        assert!(bordered.status_box.is_none());

        let full = LeaderDecoration::new(Some(green()), Some(div().into_any_element()));
        assert!(full.border.is_some());
        assert!(full.status_box.is_some());
    }
}
