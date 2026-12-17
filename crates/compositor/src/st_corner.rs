//! St's rounded corners, antialiased as GNOME Shell 51 draws them.
//!
//! St paints a rounded box from one corner texture per corner
//! (`st-theme-node-drawing.c` `create_corner_pipeline`): a 2r×2r cairo
//! image holding a circle in the border colour with an ellipse in the
//! background colour drawn over it (`CAIRO_OPERATOR_SOURCE`), whose four
//! quarters are pasted at the box's corners. This module draws the same
//! texture the way cairo 1.18 rasterizes it, so edge pixels get St's
//! coverage rather than a hard step: arcs become Bézier segments as
//! `cairo-arc.c` splits them (segment count from the arc's major axis
//! under the current matrix and the default 0.1px tolerance), the
//! segments are flattened in 24.8 fixed point by `cairo-spline.c`'s de
//! Casteljau subdivision, and the polygon is filled non-zero over 15
//! sub-rows per pixel row with exact horizontal coverage, as
//! `cairo-tor-scan-converter.c` does. The result matches cairo to
//! within one level.

use std::f64::consts::PI;

/// Cairo's default tolerance (`CAIRO_GSTATE_TOLERANCE_DEFAULT`).
const TOLERANCE: f64 = 0.1;
/// Sub-rows sampled per pixel row (`GRID_Y` in the tor scan converter).
const SUB_ROWS: usize = 15;

/// A corner texture: `size`×`size` premultiplied RGBA texels, row by row.
#[derive(Debug, Clone, PartialEq)]
pub struct Corner {
    pub size: usize,
    pub texels: Vec<[f32; 4]>,
}

#[cfg(test)]
impl Corner {
    /// The texel at `(x, y)`.
    fn at(&self, x: usize, y: usize) -> [f32; 4] {
        self.texels[y * self.size + x]
    }
}

/// St's corner texture for a corner of `radius` with a uniform `border`
/// (`border <= radius`), in premultiplied `border_color` over `color`
/// (both straight RGBA, as St passes them to cairo).
pub fn corner(radius: u32, border: u32, border_color: [f32; 4], color: [f32; 4]) -> Corner {
    debug_assert!(radius > 0 && border <= radius);
    // logical_size = 2 * MAX (max_border_width, radius), at resource scale 1.
    let size = 2 * radius.max(border) as usize;
    let scale = size as f64;
    let premultiply = |[r, g, b, a]: [f32; 4]| [r * a, g * a, b * a, a];
    let mut texels = vec![[0.0f32; 4]; size * size];
    // cairo_set_operator (cr, CAIRO_OPERATOR_SOURCE): each fill replaces
    // what it covers, blended by coverage.
    let mut source = |coverage: &[f64], color: [f32; 4]| {
        for (texel, &c) in texels.iter_mut().zip(coverage) {
            let c = c as f32;
            for (d, s) in texel.iter_mut().zip(color) {
                *d += (s - *d) * c;
            }
        }
    };
    if border != 0 {
        let mut path = Path::default();
        // cairo_arc (cr, 0.5, 0.5, 0.5, 0, 2 * M_PI) under cairo_scale (size).
        path.arc(Matrix::scale(scale, scale), 0.5, 0.5, 0.5, 0.0, 2.0 * PI);
        source(&path.coverage(size), premultiply(border_color));
    }
    let radius_xy = 0.5 * (1.0 - f64::from(border) / f64::from(radius));
    let ellipse = Matrix::scale(scale, scale)
        .translate(0.5, 0.5)
        .then_scale(radius_xy, radius_xy);
    let mut path = Path::default();
    // TOPRIGHT, BOTTOMRIGHT, TOPLEFT, BOTTOMLEFT, as St orders them.
    for (from, to) in [
        (3.0 * PI / 2.0, 2.0 * PI),
        (0.0, PI / 2.0),
        (PI, 3.0 * PI / 2.0),
        (PI / 2.0, PI),
    ] {
        path.arc(ellipse, 0.0, 0.0, 1.0, from, to);
    }
    source(&path.coverage(size), premultiply(color));
    Corner { size, texels }
}

/// An affine map `x' = xx x + x0`, `y' = yy y + y0` (St only scales and
/// translates).
#[derive(Debug, Clone, Copy)]
struct Matrix {
    xx: f64,
    yy: f64,
    x0: f64,
    y0: f64,
}

impl Matrix {
    fn scale(sx: f64, sy: f64) -> Self {
        Self {
            xx: sx,
            yy: sy,
            x0: 0.0,
            y0: 0.0,
        }
    }

    fn translate(self, tx: f64, ty: f64) -> Self {
        Self {
            x0: self.x0 + self.xx * tx,
            y0: self.y0 + self.yy * ty,
            ..self
        }
    }

    fn then_scale(self, sx: f64, sy: f64) -> Self {
        Self {
            xx: self.xx * sx,
            yy: self.yy * sy,
            ..self
        }
    }

    fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (self.xx * x + self.x0, self.yy * y + self.y0)
    }

    /// `_cairo_matrix_transformed_circle_major_axis` without rotation.
    fn major_axis(&self, radius: f64) -> f64 {
        radius * self.xx.abs().max(self.yy.abs())
    }
}

/// A device-space point in cairo's 24.8 fixed point.
type Fixed = (i64, i64);

fn fixed((x, y): (f64, f64)) -> Fixed {
    // _cairo_fixed_from_double rounds to nearest, ties to even.
    (
        (x * 256.0).round_ties_even() as i64,
        (y * 256.0).round_ties_even() as i64,
    )
}

/// The largest arc angle one Bézier segment may span for a normalized
/// `tolerance` (`_arc_max_angle_for_tolerance_normalized`).
fn max_arc_angle(tolerance: f64) -> f64 {
    const TABLE: [(f64, f64); 11] = [
        (PI / 1.0, 0.018_518_518_518_518_5),
        (PI / 2.0, 0.000_272_567_143_730_179_8),
        (PI / 3.0, 2.386_470_436_514_610_5e-5),
        (PI / 4.0, 4.245_537_744_322_244e-6),
        (PI / 5.0, 1.112_810_014_943_890_8e-6),
        (PI / 6.0, 3.726_620_009_427_347e-7),
        (PI / 7.0, 1.477_836_855_742_844e-7),
        (PI / 8.0, 6.632_404_320_226_011e-8),
        (PI / 9.0, 3.271_552_013_753_698e-8),
        (PI / 10.0, 1.738_632_234_990_212e-8),
        (PI / 11.0, 9.814_109_880_435_54e-9),
    ];
    if let Some(&(angle, _)) = TABLE.iter().find(|(_, error)| *error < tolerance) {
        return angle;
    }
    let mut i = TABLE.len() + 1;
    loop {
        let angle = PI / i as f64;
        i += 1;
        let error = 2.0 / 27.0 * (angle / 4.0).sin().powi(6) / (angle / 4.0).cos().powi(2);
        if error <= tolerance || i >= 1000 {
            return angle;
        }
    }
}

/// A flattened path: closed polygons in fixed point.
#[derive(Debug, Default)]
struct Path {
    subpaths: Vec<Vec<Fixed>>,
}

impl Path {
    fn line_to(&mut self, point: Fixed) {
        match self.subpaths.last_mut() {
            Some(subpath) => subpath.push(point),
            None => self.subpaths.push(vec![point]),
        }
    }

    fn current(&self) -> Fixed {
        *self
            .subpaths
            .last()
            .and_then(|s| s.last())
            .expect("a curve continues a path")
    }

    /// `cairo_arc`: a line to the arc's start, then its Bézier segments.
    fn arc(&mut self, m: Matrix, xc: f64, yc: f64, radius: f64, from: f64, to: f64) {
        self.line_to(fixed(
            m.apply(xc + radius * from.cos(), yc + radius * from.sin()),
        ));
        self.arc_in_direction(m, xc, yc, radius, from, to);
    }

    /// `_cairo_arc_in_direction`, forward.
    fn arc_in_direction(&mut self, m: Matrix, xc: f64, yc: f64, radius: f64, from: f64, to: f64) {
        if to - from > PI {
            let mid = from + (to - from) / 2.0;
            self.arc_in_direction(m, xc, yc, radius, from, mid);
            self.arc_in_direction(m, xc, yc, radius, mid, to);
            return;
        }
        let mut angle = from;
        if to != from {
            let max = max_arc_angle(TOLERANCE / m.major_axis(radius));
            let segments = ((to - from).abs() / max).ceil() as usize;
            let step = (to - from) / segments as f64;
            self.line_to(fixed(
                m.apply(xc + radius * angle.cos(), yc + radius * angle.sin()),
            ));
            for _ in 1..segments {
                self.arc_segment(m, xc, yc, radius, angle, angle + step);
                angle += step;
            }
            self.arc_segment(m, xc, yc, radius, angle, to);
        } else {
            self.line_to(fixed(
                m.apply(xc + radius * angle.cos(), yc + radius * angle.sin()),
            ));
        }
    }

    /// `_cairo_arc_segment`: one Bézier from angle `a` to `b`.
    fn arc_segment(&mut self, m: Matrix, xc: f64, yc: f64, radius: f64, a: f64, b: f64) {
        let (sin_a, cos_a) = ((radius * a.sin()), (radius * a.cos()));
        let (sin_b, cos_b) = ((radius * b.sin()), (radius * b.cos()));
        let h = 4.0 / 3.0 * ((b - a) / 4.0).tan();
        let start = self.current();
        let c1 = fixed(m.apply(xc + cos_a - h * sin_a, yc + sin_a + h * cos_a));
        let c2 = fixed(m.apply(xc + cos_b + h * sin_b, yc + sin_b - h * cos_b));
        let end = fixed(m.apply(xc + cos_b, yc + sin_b));
        let mut points = Vec::new();
        flatten([start, c1, c2, end], TOLERANCE * TOLERANCE, &mut points);
        let subpath = self.subpaths.last_mut().expect("a curve continues a path");
        for point in points {
            if subpath.last() != Some(&point) {
                subpath.push(point);
            }
        }
        subpath.push(end);
    }

    /// Non-zero coverage of each pixel of a `size`×`size` image.
    fn coverage(&self, size: usize) -> Vec<f64> {
        let edges: Vec<((f64, f64), (f64, f64))> = self
            .subpaths
            .iter()
            .flat_map(|subpath| {
                let n = subpath.len();
                (0..n).map(move |i| (subpath[i], subpath[(i + 1) % n]))
            })
            .filter(|(p, q)| p.1 != q.1)
            .map(|((px, py), (qx, qy))| {
                (
                    (px as f64 / 256.0, py as f64 / 256.0),
                    (qx as f64 / 256.0, qy as f64 / 256.0),
                )
            })
            .collect();
        let mut coverage = vec![0.0; size * size];
        let mut crossings: Vec<(f64, i32)> = Vec::new();
        let weight = 1.0 / SUB_ROWS as f64;
        for row in 0..size {
            for sub in 0..SUB_ROWS {
                let y = row as f64 + (sub as f64 + 0.5) * weight;
                crossings.clear();
                for &((x0, y0), (x1, y1)) in &edges {
                    if y0.min(y1) <= y && y < y0.max(y1) {
                        let dir = if y1 > y0 { 1 } else { -1 };
                        crossings.push((x0 + (y - y0) * (x1 - x0) / (y1 - y0), dir));
                    }
                }
                crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut winding = 0;
                let mut start = 0.0;
                for &(x, dir) in &crossings {
                    let next = winding + dir;
                    if winding == 0 && next != 0 {
                        start = x;
                    } else if winding != 0 && next == 0 {
                        let (a, b) = (start.max(0.0), x.min(size as f64));
                        let mut px = a.floor() as usize;
                        while (px as f64) < b && px < size {
                            let covered = b.min(px as f64 + 1.0) - a.max(px as f64);
                            coverage[row * size + px] += covered * weight;
                            px += 1;
                        }
                    }
                    winding = next;
                }
            }
        }
        coverage
    }
}

/// `_cairo_spline_decompose_into`: the points before `end` of a cubic
/// flattened to within `tolerance_squared`.
fn flatten(k: [Fixed; 4], tolerance_squared: f64, out: &mut Vec<Fixed>) {
    if spline_error_squared(&k) < tolerance_squared {
        out.push(k[0]);
        return;
    }
    let half = |a: Fixed, b: Fixed| (a.0 + ((b.0 - a.0) >> 1), a.1 + ((b.1 - a.1) >> 1));
    let [a, b, c, d] = k;
    let ab = half(a, b);
    let bc = half(b, c);
    let cd = half(c, d);
    let abbc = half(ab, bc);
    let bccd = half(bc, cd);
    let mid = half(abbc, bccd);
    flatten([a, ab, abbc, mid], tolerance_squared, out);
    flatten([mid, bccd, cd, d], tolerance_squared, out);
}

/// `_cairo_spline_error_squared`: the larger squared distance of the two
/// control points from the chord.
fn spline_error_squared([a, b, c, d]: &[Fixed; 4]) -> f64 {
    let f = |v: i64| v as f64 / 256.0;
    let (mut bdx, mut bdy) = (f(b.0 - a.0), f(b.1 - a.1));
    let (mut cdx, mut cdy) = (f(c.0 - a.0), f(c.1 - a.1));
    if a != d {
        let (dx, dy) = (f(d.0 - a.0), f(d.1 - a.1));
        let v = dx * dx + dy * dy;
        for (px, py) in [(&mut bdx, &mut bdy), (&mut cdx, &mut cdy)] {
            let u = *px * dx + *py * dy;
            if u <= 0.0 {
            } else if u >= v {
                *px -= dx;
                *py -= dy;
            } else {
                *px -= u / v * dx;
                *py -= u / v * dy;
            }
        }
    }
    (bdx * bdx + bdy * bdy).max(cdx * cdx + cdy * cdy)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
    const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 0.0];

    fn alpha_levels(corner: &Corner, n: usize) -> Vec<Vec<i32>> {
        (0..n)
            .map(|y| {
                (0..n)
                    .map(|x| (corner.at(x, y)[3] * 255.0).round() as i32)
                    .collect()
            })
            .collect()
    }

    fn assert_within_one(got: Vec<Vec<i32>>, want: &[&[i32]]) {
        for (y, (g, w)) in got.iter().zip(want).enumerate() {
            for (x, (g, w)) in g.iter().zip(w.iter()).enumerate() {
                assert!(
                    (g - w).abs() <= 1,
                    "texel {x},{y}: {g} vs cairo {w}\n{got:?}"
                );
            }
        }
    }

    #[test]
    fn thumbnail_corner_matches_cairo() {
        // `.workspace-thumbnail`: radius 4px, a 1px transparent border
        // (drawn in the background colour). Reference: pycairo 1.29 on
        // cairo 1.18 running St's create_corner_pipeline, top-left quarter.
        let corner = corner(4, 1, WHITE, WHITE);
        assert_eq!(corner.size, 8);
        assert_within_one(
            alpha_levels(&corner, 4),
            &[
                &[0, 43, 176, 234],
                &[54, 247, 255, 255],
                &[186, 255, 255, 255],
                &[243, 255, 255, 255],
            ],
        );
        // Symmetric quarters: the bottom-right texel mirrors the top-left.
        assert_eq!(corner.at(7, 7)[3].round(), corner.at(0, 0)[3].round());
    }

    #[test]
    fn indicator_corner_matches_cairo() {
        // `.workspace-thumbnail-indicator`: radius 8px, 3px border, no
        // background: the ring texture, top-left quarter, from pycairo.
        let corner = corner(8, 3, WHITE, CLEAR);
        assert_eq!(corner.size, 16);
        assert_within_one(
            alpha_levels(&corner, 8),
            &[
                &[0, 0, 0, 0, 45, 145, 212, 244],
                &[0, 0, 7, 150, 253, 255, 255, 255],
                &[0, 7, 190, 255, 255, 255, 255, 255],
                &[0, 151, 255, 255, 255, 176, 63, 11],
                &[45, 253, 255, 255, 119, 0, 0, 0],
                &[145, 255, 255, 176, 0, 0, 0, 0],
                &[213, 255, 255, 63, 0, 0, 0, 0],
                &[243, 255, 255, 12, 0, 0, 0, 0],
            ],
        );
    }

    #[test]
    fn border_colour_is_premultiplied() {
        let corner = corner(8, 3, [0.2, 0.5, 0.9, 1.0], CLEAR);
        let [r, g, b, a] = corner.at(4, 0);
        assert!(a > 0.1 && a < 0.25, "{a}");
        assert!((r - 0.2 * a).abs() < 1e-6 && (g - 0.5 * a).abs() < 1e-6);
        assert!((b - 0.9 * a).abs() < 1e-6);
    }
}
