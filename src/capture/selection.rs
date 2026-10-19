//! Region selection for the capture overlay.
//!
//! The user drags a rectangle; releasing the mouse confirms it. Releases that
//! leave a rectangle smaller than [`MIN_SELECTION`] in either direction are
//! treated as accidental clicks and discarded, so the overlay stays open.
//!
//! Works in image pixel coordinates (== physical overlay pixels). The UI
//! forwards pointer events and renders [`Selection::rect`].

use crate::geometry::{IPoint, IRect};

/// Minimum width and height, in pixels, of a selection that is accepted on release.
pub const MIN_SELECTION: u32 = 3;

/// The user's region selection on a frozen screenshot.
#[derive(Debug, Clone)]
pub struct Selection {
    bounds: IRect,
    /// Corner where the current drag started.
    anchor: Option<IPoint>,
    rect: Option<IRect>,
}

impl Selection {
    /// Empty selection over an image of the given size.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            bounds: IRect::new(0, 0, width, height),
            anchor: None,
            rect: None,
        }
    }

    /// The rectangle being dragged, if it is non-empty.
    pub fn rect(&self) -> Option<IRect> {
        self.rect.filter(|r| !r.is_empty())
    }

    /// `true` while a mouse drag is in progress.
    pub fn is_dragging(&self) -> bool {
        self.anchor.is_some()
    }

    /// Left button pressed at `p`: starts a new rectangle.
    pub fn press(&mut self, p: IPoint) {
        let p = self.bounds.clamp_point(p);
        self.anchor = Some(p);
        self.rect = Some(IRect::from_corners(p, p));
    }

    /// Pointer moved to `p` (no-op unless dragging).
    pub fn drag_to(&mut self, p: IPoint) {
        if let Some(anchor) = self.anchor {
            self.rect = Some(IRect::from_corners(anchor, self.bounds.clamp_point(p)));
        }
    }

    /// Left button released at `p`. Returns the selected rectangle if it is
    /// large enough to capture; otherwise the selection is cleared and `None`
    /// is returned.
    pub fn release(&mut self, p: IPoint) -> Option<IRect> {
        if !self.is_dragging() {
            return None;
        }
        self.drag_to(p);
        self.anchor = None;
        let accepted = self
            .rect
            .filter(|r| r.width >= MIN_SELECTION && r.height >= MIN_SELECTION);
        if accepted.is_none() {
            self.rect = None;
        }
        accepted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drag(sel: &mut Selection, from: (i32, i32), to: (i32, i32)) -> Option<IRect> {
        sel.press(IPoint::new(from.0, from.1));
        sel.drag_to(IPoint::new((from.0 + to.0) / 2, (from.1 + to.1) / 2));
        sel.release(IPoint::new(to.0, to.1))
    }

    #[test]
    fn creating_in_any_direction_normalizes() {
        let expected = Some(IRect::new(100, 50, 200, 100));
        for (from, to) in [
            ((100, 50), (300, 150)),
            ((300, 150), (100, 50)),
            ((300, 50), (100, 150)),
            ((100, 150), (300, 50)),
        ] {
            let mut sel = Selection::new(1000, 1000);
            assert_eq!(
                drag(&mut sel, from, to),
                expected,
                "drag {from:?} -> {to:?}"
            );
        }
    }

    #[test]
    fn creation_is_clamped_to_image() {
        let mut sel = Selection::new(800, 600);
        assert_eq!(
            drag(&mut sel, (700, 500), (2000, -50)),
            Some(IRect::new(700, 0, 100, 500))
        );
    }

    #[test]
    fn rect_follows_the_pointer_while_dragging() {
        let mut sel = Selection::new(800, 600);
        assert!(!sel.is_dragging());
        sel.press(IPoint::new(10, 10));
        assert!(sel.is_dragging());
        assert_eq!(sel.rect(), None, "zero-size while not moved");
        sel.drag_to(IPoint::new(50, 30));
        assert_eq!(sel.rect(), Some(IRect::new(10, 10, 40, 20)));
        sel.drag_to(IPoint::new(5, 5));
        assert_eq!(sel.rect(), Some(IRect::new(5, 5, 5, 5)));
    }

    #[test]
    fn tiny_selections_are_ignored_and_cleared() {
        let mut sel = Selection::new(800, 600);
        assert_eq!(drag(&mut sel, (500, 500), (500, 500)), None, "plain click");
        assert_eq!(drag(&mut sel, (500, 500), (502, 540)), None, "2 px wide");
        assert_eq!(drag(&mut sel, (500, 500), (540, 498)), None, "2 px high");
        assert_eq!(sel.rect(), None);
        assert!(!sel.is_dragging());
        assert_eq!(
            drag(&mut sel, (500, 500), (503, 503)),
            Some(IRect::new(500, 500, 3, 3)),
            "minimum size is accepted"
        );
    }

    #[test]
    fn release_without_press_does_nothing() {
        let mut sel = Selection::new(800, 600);
        sel.drag_to(IPoint::new(100, 100));
        assert_eq!(sel.release(IPoint::new(200, 200)), None);
        assert_eq!(sel.rect(), None);
    }
}
