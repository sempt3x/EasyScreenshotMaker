//! Zoom levels of the editor canvas.

/// Smallest zoom reachable by stepping or presets.
pub const MIN_ZOOM: f32 = 0.25;
/// Largest zoom reachable by stepping or presets.
pub const MAX_ZOOM: f32 = 8.0;

/// Discrete levels used by Ctrl+wheel and the zoom in/out commands.
const STEPS: &[f32] = &[
    0.25, 0.33, 0.5, 0.67, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0,
];

/// Tolerance so that e.g. 0.6667 counts as the 0.67 step.
const EPSILON: f32 = 0.01;

/// Next zoom level above (`up`) or below the current one.
///
/// Works from arbitrary levels too (e.g. after "fit to window"): it snaps to
/// the nearest step in the requested direction.
pub fn step(current: f32, up: bool) -> f32 {
    if up {
        STEPS
            .iter()
            .copied()
            .find(|&z| z > current + EPSILON)
            .unwrap_or(MAX_ZOOM)
    } else {
        STEPS
            .iter()
            .rev()
            .copied()
            .find(|&z| z < current - EPSILON)
            .unwrap_or(MIN_ZOOM)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_up_and_down_from_100_percent() {
        assert_eq!(step(1.0, true), 1.25);
        assert_eq!(step(1.0, false), 0.75);
    }

    #[test]
    fn clamps_at_limits() {
        assert_eq!(step(MAX_ZOOM, true), MAX_ZOOM);
        assert_eq!(step(MIN_ZOOM, false), MIN_ZOOM);
        assert_eq!(step(0.05, false), MIN_ZOOM);
    }

    #[test]
    fn snaps_from_arbitrary_levels() {
        assert_eq!(step(0.4, true), 0.5);
        assert_eq!(step(0.4, false), 0.33);
        assert_eq!(step(0.666, true), 0.75);
    }
}
