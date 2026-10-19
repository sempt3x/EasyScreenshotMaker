//! Virtual desktop geometry.
//!
//! All coordinates are physical pixels. Windows' virtual desktop places the
//! primary monitor at (0, 0); others may have negative coordinates. The
//! composed image's (0, 0) is the virtual desktop's top-left corner.

use crate::geometry::{IPoint, IRect};

/// Bounding box of all monitors, used to map between desktop and image pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualDesktop {
    bounds: IRect,
}

impl VirtualDesktop {
    /// Bounding box of the given monitor rectangles; `None` if there are none.
    pub fn from_monitors(monitors: &[IRect]) -> Option<Self> {
        let (first, rest) = monitors.split_first()?;
        let bounds = rest.iter().fold(*first, |acc, r| acc.union(r));
        Some(Self { bounds })
    }

    /// Desktop rectangle covered by the composed image.
    pub fn bounds(&self) -> IRect {
        self.bounds
    }

    /// Converts a desktop position to a position in the composed image.
    pub fn to_image(&self, p: IPoint) -> IPoint {
        IPoint::new(p.x - self.bounds.x, p.y - self.bounds.y)
    }

    /// Converts a position in the composed image to a desktop position.
    pub fn to_desktop(&self, p: IPoint) -> IPoint {
        IPoint::new(p.x + self.bounds.x, p.y + self.bounds.y)
    }

    /// Maps a desktop rectangle into image space, clipped to the image.
    pub fn rect_to_image(&self, r: IRect) -> Option<IRect> {
        let clipped = r.intersect(&self.bounds)?;
        let origin = self.to_image(clipped.origin());
        Some(IRect::new(
            origin.x,
            origin.y,
            clipped.width,
            clipped.height,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Secondary 1920×1080 monitor left of a 2560×1440 primary, offset upwards.
    fn two_monitors() -> Vec<IRect> {
        vec![
            IRect::new(0, 0, 2560, 1440),
            IRect::new(-1920, -200, 1920, 1080),
        ]
    }

    #[test]
    fn bounds_cover_all_monitors() {
        let desktop = VirtualDesktop::from_monitors(&two_monitors()).expect("monitors");
        assert_eq!(desktop.bounds(), IRect::new(-1920, -200, 4480, 1640));
    }

    #[test]
    fn no_monitors_no_desktop() {
        assert_eq!(VirtualDesktop::from_monitors(&[]), None);
    }

    #[test]
    fn desktop_image_round_trip() {
        let desktop = VirtualDesktop::from_monitors(&two_monitors()).expect("monitors");
        // Primary monitor origin lands right of the secondary monitor.
        assert_eq!(desktop.to_image(IPoint::new(0, 0)), IPoint::new(1920, 200));
        assert_eq!(
            desktop.to_image(IPoint::new(-1920, -200)),
            IPoint::new(0, 0)
        );
        for p in [
            IPoint::new(-5, 7),
            IPoint::new(2559, 1439),
            IPoint::new(-1920, 879),
        ] {
            assert_eq!(desktop.to_desktop(desktop.to_image(p)), p);
        }
    }

    #[test]
    fn window_rect_is_clipped_to_desktop() {
        let desktop = VirtualDesktop::from_monitors(&two_monitors()).expect("monitors");
        // Maximized window on the secondary monitor overhangs by 8 px on each side.
        let window = IRect::new(-1928, -208, 1936, 1096);
        assert_eq!(
            desktop.rect_to_image(window),
            Some(IRect::new(0, 0, 1928, 1088))
        );
        assert_eq!(desktop.rect_to_image(IRect::new(5000, 0, 10, 10)), None);
    }
}
