//! Freehand stroke processing: point decimation and smooth curve output.

use super::geom::{distance_to_segment, Point};

/// Ramer–Douglas–Peucker simplification: drops points that deviate less
/// than `epsilon` from the simplified polyline. Keeps the first and last point.
pub fn simplify(points: &[Point], epsilon: f32) -> Vec<Point> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    // Iterative to avoid deep recursion on long strokes.
    let mut stack = vec![(0, points.len() - 1)];
    while let Some((first, last)) = stack.pop() {
        let (mut max_dist, mut index) = (0.0, first);
        for i in first + 1..last {
            let d = distance_to_segment(points[i], points[first], points[last]);
            if d > max_dist {
                (max_dist, index) = (d, i);
            }
        }
        if max_dist > epsilon {
            keep[index] = true;
            stack.push((first, index));
            stack.push((index, last));
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(p, k)| k.then_some(*p))
        .collect()
}

/// Cubic Bézier segments `(control1, control2, end)` of a uniform
/// Catmull-Rom spline through `points`, starting at `points[0]`: a smooth
/// curve that passes through every point.
pub fn catmull_rom(points: &[Point]) -> Vec<(Point, Point, Point)> {
    let n = points.len();
    if n < 2 {
        return Vec::new();
    }
    (0..n - 1)
        .map(|i| {
            // Missing neighbors at the ends repeat the end point; the Bézier
            // control points lie a sixth of the neighbor chord away.
            let p0 = points[i.saturating_sub(1)];
            let p1 = points[i];
            let p2 = points[i + 1];
            let p3 = points[(i + 2).min(n - 1)];
            let c1 = p1 + (p2 - p0) * (1.0 / 6.0);
            let c2 = p2 - (p3 - p1) * (1.0 / 6.0);
            (c1, c2, p2)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn straight_noisy_line_collapses_to_endpoints() {
        let points: Vec<Point> = (0..=100)
            .map(|i| Point::new(i as f32, if i % 2 == 0 { 0.2 } else { -0.2 }))
            .collect();
        let simple = simplify(&points, 1.0);
        assert_eq!(simple.len(), 2);
        assert_eq!(simple[0], points[0]);
        assert_eq!(simple[1], points[100]);
    }

    #[test]
    fn corners_are_kept() {
        let points = [
            Point::new(0.0, 0.0),
            Point::new(5.0, 0.1),
            Point::new(10.0, 0.0),
            Point::new(10.0, 5.0),
            Point::new(10.0, 10.0),
        ];
        let simple = simplify(&points, 1.0);
        assert_eq!(simple, [points[0], points[2], points[4]]);
    }

    #[test]
    fn spline_passes_through_points() {
        let points = [
            Point::new(0.0, 0.0),
            Point::new(10.0, 10.0),
            Point::new(20.0, 0.0),
        ];
        let segments = catmull_rom(&points);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].2, points[1]);
        assert_eq!(segments[1].2, points[2]);
        assert!(catmull_rom(&points[..1]).is_empty());
    }
}
