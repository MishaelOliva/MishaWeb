//! Pure Multi-View (Single/Split/Tri/Quad) geometry and pane-slot solver.
#![forbid(unsafe_code)]

/// Axis-aligned integer rectangle matching `System.Drawing.Rectangle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    /// Empty zero-sized rectangle at origin.
    pub const EMPTY: Self = Self {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };

    /// Creates a new rectangle from origin and dimensions.
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Right edge coordinate (`x + width`).
    pub const fn right(self) -> i32 {
        self.x + self.width
    }

    /// Bottom edge coordinate (`y + height`).
    pub const fn bottom(self) -> i32 {
        self.y + self.height
    }

    /// Returns `true` when width or height is non-positive.
    pub const fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    /// Returns `true` if two non-empty rectangles overlap with positive area.
    pub const fn intersects(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

/// Multi-View pane arrangement preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum MultiViewPreset {
    #[default]
    Single = 1,
    Split = 2,
    Tri = 3,
    Quad = 4,
}

impl MultiViewPreset {
    /// Number of visible panes for this preset.
    pub const fn pane_count(self) -> usize {
        self as usize
    }

    /// Converts a pane count in `1..=4` into its preset.
    pub const fn from_pane_count(count: usize) -> Option<Self> {
        match count {
            1 => Some(Self::Single),
            2 => Some(Self::Split),
            3 => Some(Self::Tri),
            4 => Some(Self::Quad),
            _ => None,
        }
    }
}

/// Geometry and drag region for a Multi-View pane splitter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MultiViewSplitterDescriptor {
    pub index: usize,
    pub is_vertical: bool,
    pub bounds: Rect,
    pub drag_region_bounds: Rect,
}

/// Computed pane, header, content, and splitter rectangles for a Multi-View layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiViewComputedLayout {
    pub preset: MultiViewPreset,
    pub pane_count: usize,
    pub pane_bounds: Vec<Rect>,
    pub header_bounds: Vec<Rect>,
    pub content_bounds: Vec<Rect>,
    pub splitters: Vec<MultiViewSplitterDescriptor>,
}

/// Combined state and computed geometry snapshot for testing/inspection.
#[derive(Debug, Clone, PartialEq)]
pub struct MultiViewSnapshot {
    pub preset: MultiViewPreset,
    pub pane_count: usize,
    pub focused_pane_index: usize,
    pub horizontal_split_ratio: f32,
    pub vertical_split_ratio: f32,
    pub pane_tab_ids: Vec<i32>,
    pub pane_bounds: Vec<Rect>,
    pub header_bounds: Vec<Rect>,
    pub content_bounds: Vec<Rect>,
}

/// Pure geometry and pane-slot state machine for Multi-View layouts
/// (`Single`, `Split`, `Tri`, `Quad`). Keeps pane membership unique, enforces safe split
/// ratio bounds, and computes gapless non-overlapping rectangles.
#[derive(Debug, Clone, PartialEq)]
pub struct MultiViewState {
    pane_tab_ids: [i32; Self::MAXIMUM_PANES],
    preset: MultiViewPreset,
    focused_pane_index: usize,
    is_focused_pane_maximized: bool,
    horizontal_split_ratio: f32,
    vertical_split_ratio: f32,
}

impl Default for MultiViewState {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiViewState {
    pub const DEFAULT_RATIO: f32 = 0.5;
    pub const MINIMUM_HORIZONTAL_RATIO: f32 = 0.22;
    pub const MAXIMUM_HORIZONTAL_RATIO: f32 = 0.78;
    pub const MINIMUM_VERTICAL_RATIO: f32 = 0.25;
    pub const MAXIMUM_VERTICAL_RATIO: f32 = 0.75;
    const MAXIMUM_PANES: usize = 4;

    /// Creates a new `MultiViewState` in `Single` preset with default 0.5 split ratios.
    pub const fn new() -> Self {
        Self {
            pane_tab_ids: [0; Self::MAXIMUM_PANES],
            preset: MultiViewPreset::Single,
            focused_pane_index: 0,
            is_focused_pane_maximized: false,
            horizontal_split_ratio: Self::DEFAULT_RATIO,
            vertical_split_ratio: Self::DEFAULT_RATIO,
        }
    }

    pub const fn preset(&self) -> MultiViewPreset {
        self.preset
    }

    pub const fn focused_pane_index(&self) -> usize {
        self.focused_pane_index
    }

    pub const fn is_focused_pane_maximized(&self) -> bool {
        self.is_focused_pane_maximized
    }

    pub const fn horizontal_split_ratio(&self) -> f32 {
        self.horizontal_split_ratio
    }

    pub const fn vertical_split_ratio(&self) -> f32 {
        self.vertical_split_ratio
    }

    pub const fn pane_count(&self) -> usize {
        self.preset.pane_count()
    }

    pub fn is_multi_view_active(&self) -> bool {
        self.preset != MultiViewPreset::Single
    }

    /// Returns the tab ID assigned to the currently focused pane.
    pub fn focused_tab_id(&self) -> i32 {
        let index = self.focused_pane_index.min(self.pane_count() - 1);
        self.pane_tab_ids[index]
    }

    /// Returns the slice of tab IDs currently visible across active panes.
    pub fn visible_tab_ids(&self) -> &[i32] {
        &self.pane_tab_ids[..self.pane_count()]
    }

    /// Returns the tab ID assigned to `pane_index`, or `0` if out of range.
    pub fn get_tab_id_for_pane(&self, pane_index: usize) -> i32 {
        if pane_index >= self.pane_count() {
            return 0;
        }
        self.pane_tab_ids[pane_index]
    }

    /// Returns the pane index hosting `tab_id`, or `None` if not present or `tab_id <= 0`.
    pub fn index_of_tab(&self, tab_id: i32) -> Option<usize> {
        if tab_id <= 0 {
            return None;
        }
        self.visible_tab_ids().iter().position(|&id| id == tab_id)
    }

    /// Returns `true` if `tab_id` is currently visible in any pane.
    pub fn contains_tab(&self, tab_id: i32) -> bool {
        self.index_of_tab(tab_id).is_some()
    }

    /// Resets the layout to `Single` preset showing `tab_id`.
    pub fn set_single(&mut self, tab_id: i32) {
        self.preset = MultiViewPreset::Single;
        self.focused_pane_index = 0;
        self.is_focused_pane_maximized = false;
        self.pane_tab_ids = [tab_id, 0, 0, 0];
    }

    /// Adds a pane for `new_tab_id`, advancing the preset up to `Quad`.
    /// Focuses the existing pane and returns `false` if the tab is already present.
    pub fn add_pane(&mut self, new_tab_id: i32) -> bool {
        if new_tab_id <= 0 || self.preset == MultiViewPreset::Quad {
            return false;
        }
        if let Some(existing) = self.index_of_tab(new_tab_id) {
            self.focused_pane_index = existing;
            return false;
        }

        let next_preset = match self.preset {
            MultiViewPreset::Single => MultiViewPreset::Split,
            MultiViewPreset::Split => MultiViewPreset::Tri,
            MultiViewPreset::Tri | MultiViewPreset::Quad => MultiViewPreset::Quad,
        };
        let new_index = next_preset.pane_count() - 1;
        self.pane_tab_ids[new_index] = new_tab_id;
        self.preset = next_preset;
        self.focused_pane_index = new_index;
        self.is_focused_pane_maximized = false;
        true
    }

    /// Applies `target_preset` using unique positive tab IDs from `ordered_tab_ids`.
    /// Falls back to a smaller preset or `Single(0)` if fewer unique positive IDs exist.
    pub fn apply_preset(&mut self, target_preset: MultiViewPreset, ordered_tab_ids: &[i32]) {
        if ordered_tab_ids.is_empty() {
            self.set_single(0);
            return;
        }

        let target_count = target_preset.pane_count();
        let mut unique = [0i32; Self::MAXIMUM_PANES];
        let mut count = 0usize;
        for &id in ordered_tab_ids {
            if id > 0 && !unique[..count].contains(&id) {
                unique[count] = id;
                count += 1;
                if count >= target_count {
                    break;
                }
            }
        }

        let Some(preset) = MultiViewPreset::from_pane_count(count) else {
            self.set_single(0);
            return;
        };

        self.preset = preset;
        self.is_focused_pane_maximized = false;
        self.pane_tab_ids = unique;
        self.focused_pane_index = self.focused_pane_index.min(count - 1);
    }

    /// Moves focus to `pane_index`, clamped to valid active pane indices.
    pub fn focus_pane(&mut self, pane_index: usize) {
        self.focused_pane_index = pane_index.min(self.pane_count() - 1);
    }

    /// Toggles maximized state of the focused pane when Multi-View is active.
    pub fn toggle_focused_pane_maximized(&mut self) -> bool {
        if self.preset == MultiViewPreset::Single {
            self.is_focused_pane_maximized = false;
            return false;
        }

        self.is_focused_pane_maximized = !self.is_focused_pane_maximized;
        true
    }

    /// Swaps the focused pane's tab with the next pane in cyclic order and advances focus.
    pub fn swap_focused_pane_with_next(&mut self) -> bool {
        if self.preset == MultiViewPreset::Single {
            return false;
        }

        let count = self.pane_count();
        let current = self.focused_pane_index.min(count - 1);
        let next = (current + 1) % count;
        self.pane_tab_ids.swap(current, next);
        self.focused_pane_index = next;
        true
    }

    /// Assigns `tab_id` to `pane_index` (swapping if `tab_id` is already in another pane).
    pub fn assign_tab_to_pane(&mut self, pane_index: usize, tab_id: i32) {
        if tab_id <= 0 {
            return;
        }
        let target_index = pane_index.min(self.pane_count() - 1);
        if let Some(existing_index) = self.index_of_tab(tab_id) {
            if existing_index != target_index {
                self.pane_tab_ids.swap(existing_index, target_index);
            }
            self.focused_pane_index = target_index;
            return;
        }

        self.pane_tab_ids[target_index] = tab_id;
        self.focused_pane_index = target_index;
    }

    /// Closes `pane_index`, shifting subsequent panes left and shrinking the preset.
    pub fn close_pane(&mut self, pane_index: usize) -> bool {
        let current_count = self.pane_count();
        if self.preset == MultiViewPreset::Single || pane_index >= current_count {
            return false;
        }

        for i in pane_index..(current_count - 1) {
            self.pane_tab_ids[i] = self.pane_tab_ids[i + 1];
        }
        self.pane_tab_ids[current_count - 1] = 0;

        self.preset = MultiViewPreset::from_pane_count(current_count - 1)
            .expect("current_count >= 2 guarantees valid preset");
        self.is_focused_pane_maximized = false;
        let new_count = self.pane_count();
        if self.focused_pane_index >= new_count {
            self.focused_pane_index = new_count - 1;
        } else if self.focused_pane_index > pane_index {
            self.focused_pane_index -= 1;
        }
        true
    }

    /// Updates pane assignments when `closed_tab_id` closes, optionally substituting `replacement_tab_id`.
    pub fn handle_tab_closed(
        &mut self,
        closed_tab_id: i32,
        replacement_tab_id: Option<i32>,
    ) -> bool {
        let Some(pane_index) = self.index_of_tab(closed_tab_id) else {
            return false;
        };

        if let Some(next_id) = replacement_tab_id
            && next_id > 0
            && !self.contains_tab(next_id)
        {
            self.pane_tab_ids[pane_index] = next_id;
            return true;
        }

        if self.preset != MultiViewPreset::Single {
            return self.close_pane(pane_index);
        }

        self.pane_tab_ids[0] = replacement_tab_id.unwrap_or(0);
        true
    }

    /// Updates horizontal and/or vertical split ratios, clamping finite values to safe bounds.
    pub fn set_split_ratios(&mut self, horizontal_ratio: Option<f32>, vertical_ratio: Option<f32>) {
        if let Some(h) = horizontal_ratio
            && h.is_finite()
        {
            self.horizontal_split_ratio = h.clamp(
                Self::MINIMUM_HORIZONTAL_RATIO,
                Self::MAXIMUM_HORIZONTAL_RATIO,
            );
        }
        if let Some(v) = vertical_ratio
            && v.is_finite()
        {
            self.vertical_split_ratio =
                v.clamp(Self::MINIMUM_VERTICAL_RATIO, Self::MAXIMUM_VERTICAL_RATIO);
        }
    }

    /// Resets horizontal and vertical split ratios to `0.5`.
    pub fn reset_ratios(&mut self) {
        self.horizontal_split_ratio = Self::DEFAULT_RATIO;
        self.vertical_split_ratio = Self::DEFAULT_RATIO;
    }

    /// Builds a snapshot pairing current state with a computed layout.
    pub fn snapshot(&self, layout: &MultiViewComputedLayout) -> MultiViewSnapshot {
        MultiViewSnapshot {
            preset: self.preset,
            pane_count: self.pane_count(),
            focused_pane_index: self.focused_pane_index,
            horizontal_split_ratio: self.horizontal_split_ratio,
            vertical_split_ratio: self.vertical_split_ratio,
            pane_tab_ids: self.visible_tab_ids().to_vec(),
            pane_bounds: layout.pane_bounds.clone(),
            header_bounds: layout.header_bounds.clone(),
            content_bounds: layout.content_bounds.clone(),
        }
    }
}

/// Stateless Multi-View layout solver.
pub struct MultiViewLayoutEngine;

impl MultiViewLayoutEngine {
    /// Computes gapless, non-overlapping pane, header, content, and splitter rectangles
    /// for `host_bounds` and `state`.
    pub fn compute_layout(
        host_bounds: Rect,
        state: &MultiViewState,
        splitter_thickness_px: i32,
        header_height_px: i32,
    ) -> MultiViewComputedLayout {
        let preset = state.preset();
        let pane_count = preset.pane_count();

        if host_bounds.width <= 0 || host_bounds.height <= 0 {
            return MultiViewComputedLayout {
                preset,
                pane_count,
                pane_bounds: vec![Rect::EMPTY; pane_count],
                header_bounds: vec![Rect::EMPTY; pane_count],
                content_bounds: vec![Rect::EMPTY; pane_count],
                splitters: Vec::new(),
            };
        }

        if preset == MultiViewPreset::Single {
            return MultiViewComputedLayout {
                preset: MultiViewPreset::Single,
                pane_count: 1,
                pane_bounds: vec![host_bounds],
                header_bounds: vec![Rect::EMPTY],
                content_bounds: vec![host_bounds],
                splitters: Vec::new(),
            };
        }

        let width = host_bounds.width;
        let height = host_bounds.height;
        let max_splitter = 2.max(12.min(width.min(height) / 4));
        let splitter = splitter_thickness_px.clamp(2, max_splitter);
        let header = header_height_px.clamp(18, 48);

        let (left_w, right_w) =
            compute_split_axis(width, splitter, 240, 40, state.horizontal_split_ratio());
        let right_x = host_bounds.x + left_w + splitter;

        let mut pane_bounds = Vec::with_capacity(pane_count);
        let mut splitters = Vec::with_capacity(2);

        if preset == MultiViewPreset::Split {
            pane_bounds.push(Rect::new(host_bounds.x, host_bounds.y, left_w, height));
            pane_bounds.push(Rect::new(right_x, host_bounds.y, right_w, height));
            splitters.push(MultiViewSplitterDescriptor {
                index: 0,
                is_vertical: true,
                bounds: Rect::new(host_bounds.x + left_w, host_bounds.y, splitter, height),
                drag_region_bounds: host_bounds,
            });
        } else {
            let (top_h, bottom_h) =
                compute_split_axis(height, splitter, 180, 32, state.vertical_split_ratio());
            let bottom_y = host_bounds.y + top_h + splitter;

            if preset == MultiViewPreset::Tri {
                pane_bounds.push(Rect::new(host_bounds.x, host_bounds.y, left_w, height));
                pane_bounds.push(Rect::new(right_x, host_bounds.y, right_w, top_h));
                pane_bounds.push(Rect::new(right_x, bottom_y, right_w, bottom_h));
                splitters.push(MultiViewSplitterDescriptor {
                    index: 0,
                    is_vertical: true,
                    bounds: Rect::new(host_bounds.x + left_w, host_bounds.y, splitter, height),
                    drag_region_bounds: host_bounds,
                });
                splitters.push(MultiViewSplitterDescriptor {
                    index: 1,
                    is_vertical: false,
                    bounds: Rect::new(right_x, host_bounds.y + top_h, right_w, splitter),
                    drag_region_bounds: Rect::new(right_x, host_bounds.y, right_w, height),
                });
            } else {
                pane_bounds.push(Rect::new(host_bounds.x, host_bounds.y, left_w, top_h));
                pane_bounds.push(Rect::new(right_x, host_bounds.y, right_w, top_h));
                pane_bounds.push(Rect::new(host_bounds.x, bottom_y, left_w, bottom_h));
                pane_bounds.push(Rect::new(right_x, bottom_y, right_w, bottom_h));
                splitters.push(MultiViewSplitterDescriptor {
                    index: 0,
                    is_vertical: true,
                    bounds: Rect::new(host_bounds.x + left_w, host_bounds.y, splitter, height),
                    drag_region_bounds: host_bounds,
                });
                splitters.push(MultiViewSplitterDescriptor {
                    index: 1,
                    is_vertical: false,
                    bounds: Rect::new(host_bounds.x, host_bounds.y + top_h, width, splitter),
                    drag_region_bounds: host_bounds,
                });
            }
        }

        let mut header_bounds = Vec::with_capacity(pane_count);
        let mut content_bounds = Vec::with_capacity(pane_count);
        for &pane in &pane_bounds {
            let effective_header = header.min(18.max(pane.height / 4));
            header_bounds.push(Rect::new(pane.x, pane.y, pane.width, effective_header));
            content_bounds.push(Rect::new(
                pane.x,
                pane.y + effective_header,
                pane.width,
                1.max(pane.height - effective_header),
            ));
        }

        MultiViewComputedLayout {
            preset,
            pane_count,
            pane_bounds,
            header_bounds,
            content_bounds,
            splitters,
        }
    }
}

fn compute_split_axis(
    total_extent: i32,
    splitter: i32,
    cap_min_pane: i32,
    floor_min_pane: i32,
    ratio: f32,
) -> (i32, i32) {
    let min_pane = cap_min_pane.min(floor_min_pane.max((total_extent - splitter) / 3));
    let usable = 2.max(total_extent - splitter);
    let max_first = min_pane.max(usable - min_pane);
    let rounded = ((usable as f32) * ratio).round_ties_even() as i32;
    let first = rounded.clamp(min_pane.min(max_first), max_first);
    let second = 1.max(usable - first);
    (first, second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_state_is_single_with_half_ratios() {
        let state = MultiViewState::new();
        assert_eq!(state.preset(), MultiViewPreset::Single);
        assert_eq!(state.pane_count(), 1);
        assert_eq!(state.focused_pane_index(), 0);
        assert!(!state.is_focused_pane_maximized());
        assert!(!state.is_multi_view_active());
        assert_eq!(state.horizontal_split_ratio(), 0.5);
        assert_eq!(state.vertical_split_ratio(), 0.5);
        assert_eq!(state.visible_tab_ids(), &[0]);
        assert_eq!(state.focused_tab_id(), 0);
    }

    #[test]
    fn add_pane_dedupes_and_caps_at_quad() {
        let mut state = MultiViewState::new();
        state.set_single(10);
        assert!(state.add_pane(20));
        assert_eq!(state.preset(), MultiViewPreset::Split);
        assert_eq!(state.focused_pane_index(), 1);

        // Duplicate focuses existing pane and returns false.
        assert!(!state.add_pane(10));
        assert_eq!(state.focused_pane_index(), 0);
        assert_eq!(state.preset(), MultiViewPreset::Split);

        // Non-positive tab ID is rejected.
        assert!(!state.add_pane(0));
        assert!(!state.add_pane(-5));

        assert!(state.add_pane(30));
        assert!(state.add_pane(40));
        assert_eq!(state.preset(), MultiViewPreset::Quad);
        assert!(!state.add_pane(50));
        assert_eq!(state.visible_tab_ids(), &[10, 20, 30, 40]);
    }

    #[test]
    fn apply_preset_dedups_and_handles_empty() {
        let mut state = MultiViewState::new();
        state.apply_preset(MultiViewPreset::Quad, &[1, 1, -2, 0, 2, 3]);
        assert_eq!(state.preset(), MultiViewPreset::Tri);
        assert_eq!(state.visible_tab_ids(), &[1, 2, 3]);

        state.apply_preset(MultiViewPreset::Split, &[]);
        assert_eq!(state.preset(), MultiViewPreset::Single);
        assert_eq!(state.visible_tab_ids(), &[0]);

        state.apply_preset(MultiViewPreset::Split, &[0, -1]);
        assert_eq!(state.preset(), MultiViewPreset::Single);
        assert_eq!(state.visible_tab_ids(), &[0]);
    }

    #[test]
    fn assign_tab_swaps_existing_or_replaces_slot() {
        let mut state = MultiViewState::new();
        state.apply_preset(MultiViewPreset::Tri, &[10, 20, 30]);
        state.assign_tab_to_pane(0, 30);
        assert_eq!(state.visible_tab_ids(), &[30, 20, 10]);
        assert_eq!(state.focused_pane_index(), 0);

        state.assign_tab_to_pane(99, 40);
        assert_eq!(state.visible_tab_ids(), &[30, 20, 40]);
        assert_eq!(state.focused_pane_index(), 2);

        // Assigning already-at-target keeps tabs intact and focuses target.
        state.focus_pane(0);
        state.assign_tab_to_pane(2, 40);
        assert_eq!(state.visible_tab_ids(), &[30, 20, 40]);
        assert_eq!(state.focused_pane_index(), 2);
    }

    #[test]
    fn handle_tab_closed_replaces_or_closes_pane() {
        let mut state = MultiViewState::new();
        state.apply_preset(MultiViewPreset::Tri, &[10, 20, 30]);
        assert!(!state.handle_tab_closed(999, Some(40)));
        assert!(state.handle_tab_closed(20, Some(40)));
        assert_eq!(state.visible_tab_ids(), &[10, 40, 30]);

        // Replacement already visible -> closes pane instead.
        assert!(state.handle_tab_closed(40, Some(10)));
        assert_eq!(state.preset(), MultiViewPreset::Split);
        assert_eq!(state.visible_tab_ids(), &[10, 30]);

        // Close down to Single.
        assert!(state.handle_tab_closed(10, None));
        assert_eq!(state.preset(), MultiViewPreset::Single);
        assert_eq!(state.visible_tab_ids(), &[30]);

        // Closing in Single clears or replaces slot 0.
        assert!(state.handle_tab_closed(30, None));
        assert_eq!(state.visible_tab_ids(), &[0]);
    }

    #[test]
    fn split_ratios_ignore_non_finite_and_clamp() {
        let mut state = MultiViewState::new();
        state.set_split_ratios(Some(f32::NAN), Some(f32::INFINITY));
        assert_eq!(state.horizontal_split_ratio(), 0.5);
        assert_eq!(state.vertical_split_ratio(), 0.5);

        state.set_split_ratios(Some(0.05), Some(0.95));
        assert_eq!(state.horizontal_split_ratio(), 0.22);
        assert_eq!(state.vertical_split_ratio(), 0.75);

        state.reset_ratios();
        assert_eq!(state.horizontal_split_ratio(), 0.5);
        assert_eq!(state.vertical_split_ratio(), 0.5);
    }

    #[test]
    fn layout_zero_bounds_returns_empty_rects() {
        let mut state = MultiViewState::new();
        state.apply_preset(MultiViewPreset::Quad, &[1, 2, 3, 4]);
        let layout = MultiViewLayoutEngine::compute_layout(Rect::EMPTY, &state, 6, 26);
        assert_eq!(layout.preset, MultiViewPreset::Quad);
        assert_eq!(layout.pane_count, 4);
        assert_eq!(layout.pane_bounds, vec![Rect::EMPTY; 4]);
        assert_eq!(layout.header_bounds, vec![Rect::EMPTY; 4]);
        assert_eq!(layout.content_bounds, vec![Rect::EMPTY; 4]);
        assert!(layout.splitters.is_empty());
    }

    #[test]
    fn multi_view_panes_and_splitters_are_gapless_and_non_overlapping() {
        let host = Rect::new(10, 20, 1280, 720);
        for preset in [
            MultiViewPreset::Split,
            MultiViewPreset::Tri,
            MultiViewPreset::Quad,
        ] {
            let mut state = MultiViewState::new();
            state.apply_preset(preset, &[1, 2, 3, 4]);
            for (h, v) in [(0.22, 0.25), (0.5, 0.5), (0.78, 0.75)] {
                state.set_split_ratios(Some(h), Some(v));
                let layout = MultiViewLayoutEngine::compute_layout(host, &state, 6, 26);
                assert_eq!(layout.pane_bounds.len(), preset.pane_count());
                for i in 0..layout.pane_bounds.len() {
                    let pane = layout.pane_bounds[i];
                    let hdr = layout.header_bounds[i];
                    let cnt = layout.content_bounds[i];
                    assert!(!pane.is_empty());
                    assert_eq!(hdr.x, pane.x);
                    assert_eq!(hdr.y, pane.y);
                    assert_eq!(hdr.width, pane.width);
                    assert_eq!(cnt.x, pane.x);
                    assert_eq!(cnt.y, hdr.bottom());
                    assert_eq!(cnt.width, pane.width);
                    assert_eq!(hdr.height + cnt.height, pane.height);
                    for &other in &layout.pane_bounds[(i + 1)..] {
                        assert!(!pane.intersects(other));
                    }
                    for splitter in &layout.splitters {
                        assert!(!pane.intersects(splitter.bounds));
                    }
                }
            }
        }
    }

    #[test]
    fn close_pane_adjusts_focus_and_clears_maximized() {
        let mut state = MultiViewState::new();
        state.apply_preset(MultiViewPreset::Quad, &[10, 20, 30, 40]);
        state.focus_pane(3);
        assert!(state.toggle_focused_pane_maximized());
        assert!(state.is_focused_pane_maximized());

        // Closing pane 1 shifts panes 2,3 left and decrements focus from 3 to 2.
        assert!(state.close_pane(1));
        assert_eq!(state.preset(), MultiViewPreset::Tri);
        assert_eq!(state.visible_tab_ids(), &[10, 30, 40]);
        assert_eq!(state.focused_pane_index(), 2);
        assert!(!state.is_focused_pane_maximized());

        // Closing the focused last pane clamps focus to new last pane.
        assert!(state.close_pane(2));
        assert_eq!(state.preset(), MultiViewPreset::Split);
        assert_eq!(state.visible_tab_ids(), &[10, 30]);
        assert_eq!(state.focused_pane_index(), 1);

        // Out-of-bounds or Single close returns false.
        assert!(!state.close_pane(5));
        assert!(state.close_pane(0));
        assert_eq!(state.preset(), MultiViewPreset::Single);
        assert!(!state.close_pane(0));
        assert!(!state.toggle_focused_pane_maximized());
        assert!(!state.swap_focused_pane_with_next());
    }

    #[test]
    fn snapshot_and_midpoint_rounding_match_csharp() {
        let mut state = MultiViewState::new();
        state.apply_preset(MultiViewPreset::Split, &[11, 22]);
        state.focus_pane(1);

        // usableW = 1001 - 6 = 995; 995 * 0.5 = 497.5 -> round_ties_even = 498.
        let host = Rect::new(0, 0, 1001, 500);
        let layout = MultiViewLayoutEngine::compute_layout(host, &state, 6, 26);
        assert_eq!(layout.pane_bounds[0].width, 498);
        assert_eq!(layout.pane_bounds[1].width, 497);

        let snap = state.snapshot(&layout);
        assert_eq!(snap.preset, MultiViewPreset::Split);
        assert_eq!(snap.pane_count, 2);
        assert_eq!(snap.focused_pane_index, 1);
        assert_eq!(snap.pane_tab_ids, vec![11, 22]);
        assert_eq!(snap.pane_bounds, layout.pane_bounds);
    }
}
