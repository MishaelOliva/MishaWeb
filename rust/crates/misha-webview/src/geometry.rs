//! Physical-pixel WebView geometry and pure-move bounds caching (`PHASE_NOTES.md` #1).

use serde::{Deserialize, Serialize};

/// Axis-aligned physical-pixel bounding rectangle matching Win32 `RECT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct PhysicalRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PhysicalRect {
    /// Creates a `PhysicalRect` from explicit edge coordinates.
    #[must_use]
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Creates a `PhysicalRect` from origin `(left, top)` and non-negative `(width, height)`.
    #[must_use]
    pub const fn from_origin_size(left: i32, top: i32, width: i32, height: i32) -> Self {
        let clamped_w = if width > 0 { width } else { 0 };
        let clamped_h = if height > 0 { height } else { 0 };
        Self {
            left,
            top,
            right: left.saturating_add(clamped_w),
            bottom: top.saturating_add(clamped_h),
        }
    }

    /// Returns the non-negative width in physical pixels.
    #[must_use]
    pub const fn width(self) -> i32 {
        let diff = self.right.saturating_sub(self.left);
        if diff > 0 { diff } else { 0 }
    }

    /// Returns the non-negative height in physical pixels.
    #[must_use]
    pub const fn height(self) -> i32 {
        let diff = self.bottom.saturating_sub(self.top);
        if diff > 0 { diff } else { 0 }
    }

    /// Returns `true` when width or height is zero.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.width() == 0 || self.height() == 0
    }
}

/// Action the host WebView controller must take after a window geometry update.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BoundsUpdate {
    /// Neither physical bounds nor DPI scale changed; no controller call is needed.
    Skip,
    /// Only the window origin moved (width, height, and DPI scale unchanged);
    /// skip `SetBounds` and invoke only `NotifyParentWindowPositionChanged`.
    NotifyPositionChangedOnly,
    /// Size, scale, or initial placement changed; apply `SetBounds(rect)` and notify.
    SetBoundsAndNotify(PhysicalRect),
}

/// Caches the last applied physical `RECT` and DPI scale factor per controller so
/// pure window moves (`WM_MOVE`) skip `ICoreWebView2Controller::SetBounds`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CachedBoundsTracker {
    last_rect: Option<PhysicalRect>,
    last_scale_factor: Option<f32>,
}

impl CachedBoundsTracker {
    /// Tolerance used when comparing floating-point DPI scale factors.
    const SCALE_EPSILON: f32 = 1e-5;

    /// Creates an empty tracker with no cached bounds.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            last_rect: None,
            last_scale_factor: None,
        }
    }

    /// Returns the last applied physical rectangle, if any.
    #[must_use]
    pub const fn last_rect(&self) -> Option<PhysicalRect> {
        self.last_rect
    }

    /// Returns the last applied DPI scale factor, if any.
    #[must_use]
    pub const fn last_scale_factor(&self) -> Option<f32> {
        self.last_scale_factor
    }

    /// Clears cached geometry so the next update triggers `SetBoundsAndNotify`.
    pub fn invalidate(&mut self) {
        self.last_rect = None;
        self.last_scale_factor = None;
    }

    /// Evaluates a new physical rectangle and DPI scale factor against the cache
    /// and updates the cached state.
    pub fn evaluate(&mut self, rect: PhysicalRect, scale_factor: f32) -> BoundsUpdate {
        let valid_scale = scale_factor.is_finite() && scale_factor > 0.0;
        let (Some(prev_rect), Some(prev_scale)) = (self.last_rect, self.last_scale_factor) else {
            self.last_rect = Some(rect);
            self.last_scale_factor = valid_scale.then_some(scale_factor);
            return BoundsUpdate::SetBoundsAndNotify(rect);
        };

        let same_scale = valid_scale && (prev_scale - scale_factor).abs() <= Self::SCALE_EPSILON;
        if !same_scale {
            self.last_rect = Some(rect);
            self.last_scale_factor = valid_scale.then_some(scale_factor);
            return BoundsUpdate::SetBoundsAndNotify(rect);
        }

        if prev_rect == rect {
            return BoundsUpdate::Skip;
        }

        if prev_rect.width() == rect.width() && prev_rect.height() == rect.height() {
            self.last_rect = Some(rect);
            return BoundsUpdate::NotifyPositionChangedOnly;
        }

        self.last_rect = Some(rect);
        BoundsUpdate::SetBoundsAndNotify(rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_rect_dimensions_clamp_at_zero() {
        let r = PhysicalRect::new(10, 20, 110, 220);
        assert_eq!(r.width(), 100);
        assert_eq!(r.height(), 200);
        assert!(!r.is_empty());

        let inverted = PhysicalRect::new(50, 50, 10, 20);
        assert_eq!(inverted.width(), 0);
        assert_eq!(inverted.height(), 0);
        assert!(inverted.is_empty());

        let from_size = PhysicalRect::from_origin_size(-20, 30, 800, 600);
        assert_eq!(from_size, PhysicalRect::new(-20, 30, 780, 630));
    }

    #[test]
    fn pure_move_returns_notify_position_changed_only() {
        let mut tracker = CachedBoundsTracker::new();
        let initial = PhysicalRect::new(100, 100, 1100, 800);
        assert_eq!(
            tracker.evaluate(initial, 1.0),
            BoundsUpdate::SetBoundsAndNotify(initial)
        );
        assert_eq!(tracker.evaluate(initial, 1.0), BoundsUpdate::Skip);

        let moved = PhysicalRect::new(240, 180, 1240, 880);
        assert_eq!(
            tracker.evaluate(moved, 1.0),
            BoundsUpdate::NotifyPositionChangedOnly
        );
        assert_eq!(tracker.last_rect(), Some(moved));
        assert_eq!(tracker.evaluate(moved, 1.0), BoundsUpdate::Skip);
    }

    #[test]
    fn resize_or_dpi_change_triggers_set_bounds_and_notify() {
        let mut tracker = CachedBoundsTracker::new();
        let initial = PhysicalRect::new(0, 0, 1280, 720);
        assert_eq!(
            tracker.evaluate(initial, 1.0),
            BoundsUpdate::SetBoundsAndNotify(initial)
        );

        let resized = PhysicalRect::new(0, 0, 1440, 900);
        assert_eq!(
            tracker.evaluate(resized, 1.0),
            BoundsUpdate::SetBoundsAndNotify(resized)
        );

        // Same size and origin, but DPI scale changed (e.g. moved across monitors).
        assert_eq!(
            tracker.evaluate(resized, 1.5),
            BoundsUpdate::SetBoundsAndNotify(resized)
        );
        assert_eq!(tracker.last_scale_factor(), Some(1.5));

        // Subsequent pure move at the new DPI scale skips SetBounds again.
        let moved_at_150 = PhysicalRect::new(300, 100, 1740, 1000);
        assert_eq!(
            tracker.evaluate(moved_at_150, 1.5),
            BoundsUpdate::NotifyPositionChangedOnly
        );

        tracker.invalidate();
        assert_eq!(
            tracker.evaluate(moved_at_150, 1.5),
            BoundsUpdate::SetBoundsAndNotify(moved_at_150)
        );
    }

    #[test]
    fn invalid_scale_forces_reapplication_instead_of_skipping() {
        let mut tracker = CachedBoundsTracker::new();
        let rect = PhysicalRect::new(0, 0, 800, 600);
        assert_eq!(
            tracker.evaluate(rect, f32::NAN),
            BoundsUpdate::SetBoundsAndNotify(rect)
        );
        assert_eq!(tracker.last_scale_factor(), None);
        assert_eq!(
            tracker.evaluate(rect, 1.25),
            BoundsUpdate::SetBoundsAndNotify(rect)
        );
        assert_eq!(tracker.last_scale_factor(), Some(1.25));
    }
}
