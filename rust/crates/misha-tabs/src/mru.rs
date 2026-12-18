use serde::{Deserialize, Serialize};

/// Ephemeral switcher snapshot created when starting an MRU tab-switch session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MruSwitcherSnapshot<T> {
    original: T,
    items: Vec<T>,
    selected_index: usize,
}

impl<T> MruSwitcherSnapshot<T> {
    /// Creates a new switcher snapshot with `original` as the active fallback and `items` as candidates.
    #[must_use]
    pub fn new(original: T, items: Vec<T>) -> Self {
        Self {
            original,
            items,
            selected_index: 0,
        }
    }

    /// The active tab when switching began (restored on cancel).
    #[must_use]
    pub const fn original(&self) -> &T {
        &self.original
    }

    /// Candidate tabs in MRU order (excluding the original active tab).
    #[must_use]
    pub fn items(&self) -> &[T] {
        &self.items
    }

    /// Current zero-based cursor into [`Self::items`].
    #[must_use]
    pub const fn selected_index(&self) -> usize {
        self.selected_index
    }

    /// Currently highlighted tab, or `None` if there are no other tabs to switch to.
    #[must_use]
    pub fn selected(&self) -> Option<&T> {
        self.items.get(self.selected_index)
    }

    /// Moves the selection forward (`direction >= 0`) or backward (`direction < 0`) with wrap-around.
    pub fn move_selection(&mut self, direction: i32) -> Option<&T> {
        let len = self.items.len();
        if len == 0 {
            return None;
        }
        self.selected_index = if direction < 0 {
            if self.selected_index == 0 {
                len - 1
            } else {
                self.selected_index - 1
            }
        } else {
            (self.selected_index + 1) % len
        };
        self.items.get(self.selected_index)
    }
}

/// Runtime-only Most-Recently-Used (MRU) tab ordering model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MruTabModel<T> {
    order: Vec<T>,
}

impl<T> Default for MruTabModel<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> MruTabModel<T> {
    /// Creates an empty MRU order.
    #[must_use]
    pub const fn new() -> Self {
        Self { order: Vec::new() }
    }

    /// Current tab order from most-recently active to least-recently active.
    #[must_use]
    pub fn order(&self) -> &[T] {
        &self.order
    }
}

impl<T: PartialEq> MruTabModel<T> {
    /// Moves `item` to the front of the MRU list (inserting it if absent).
    pub fn observe_activation(&mut self, item: T) {
        if let Some(pos) = self.order.iter().position(|existing| existing == &item) {
            if pos > 0 {
                self.order[..=pos].rotate_right(1);
            }
            return;
        }
        self.order.insert(0, item);
    }

    /// Removes `item` from the MRU list, returning `true` if it was present.
    pub fn remove(&mut self, item: &T) -> bool {
        if let Some(pos) = self.order.iter().position(|existing| existing == item) {
            self.order.remove(pos);
            true
        } else {
            false
        }
    }

    /// Replaces the MRU order with `items` (first item becomes most recent).
    pub fn reset<I>(&mut self, items: I)
    where
        I: IntoIterator<Item = T>,
        I::IntoIter: DoubleEndedIterator,
    {
        self.order.clear();
        for item in items.into_iter().rev() {
            self.observe_activation(item);
        }
    }
}

impl<T: Clone + PartialEq> MruTabModel<T> {
    /// Captures a switcher snapshot excluding `active` without mutating MRU order.
    #[must_use]
    pub fn begin(&self, active: T) -> MruSwitcherSnapshot<T> {
        let items = self
            .order
            .iter()
            .filter(|item| *item != &active)
            .cloned()
            .collect();
        MruSwitcherSnapshot::new(active, items)
    }

    /// Alias for [`Self::begin`] matching the C# `BeginSnapshot` API.
    #[must_use]
    pub fn begin_snapshot(&self, active: T) -> MruSwitcherSnapshot<T> {
        self.begin(active)
    }

    /// Commits a switcher snapshot by promoting its selected tab to the front.
    pub fn commit(&mut self, snapshot: &MruSwitcherSnapshot<T>) {
        if let Some(selected) = snapshot.selected() {
            self.observe_activation(selected.clone());
        }
    }

    /// Cancels a switcher snapshot by re-asserting the original active tab at the front.
    pub fn cancel(&mut self, snapshot: &MruSwitcherSnapshot<T>) {
        self.observe_activation(snapshot.original().clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begin_commit_and_cancel_match_expected_order() {
        let mut model = MruTabModel::new();
        model.observe_activation("a");
        model.observe_activation("b");
        model.observe_activation("a");

        let snapshot = model.begin("a");
        assert_eq!(snapshot.items(), &["b"]);
        assert_eq!(snapshot.selected(), Some(&"b"));
        assert_eq!(model.order(), &["a", "b"]);

        model.commit(&snapshot);
        assert_eq!(model.order(), &["b", "a"]);

        let cancel_snapshot = model.begin_snapshot("b");
        model.cancel(&cancel_snapshot);
        assert_eq!(model.order(), &["b", "a"]);
    }

    #[test]
    fn move_wraps_forward_and_backward_and_handles_empty() {
        let mut empty = MruSwitcherSnapshot::new(1, Vec::new());
        assert_eq!(empty.selected(), None);
        assert_eq!(empty.move_selection(1), None);
        assert_eq!(empty.move_selection(-1), None);

        let mut snap = MruSwitcherSnapshot::new(0, vec![10, 20, 30]);
        assert_eq!(snap.selected(), Some(&10));
        assert_eq!(snap.move_selection(-1), Some(&30));
        assert_eq!(snap.move_selection(-1), Some(&20));
        assert_eq!(snap.move_selection(1), Some(&30));
        assert_eq!(snap.move_selection(1), Some(&10));
    }

    #[test]
    fn reset_and_remove_preserve_mru_semantics() {
        let mut model = MruTabModel::new();
        model.reset([10, 20, 30, 40]);
        assert_eq!(model.order(), &[10, 20, 30, 40]);
        assert!(model.remove(&20));
        assert!(!model.remove(&999));
        assert_eq!(model.order(), &[10, 30, 40]);

        // Duplicate items in reset keep their first (most-recent) position.
        model.reset([1, 2, 1, 3]);
        assert_eq!(model.order(), &[1, 2, 3]);
    }
}
