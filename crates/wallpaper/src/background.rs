//! GNOME static placement and color composition, independent of GPU rendering.
use image::RgbaImage;
use tuna_background::{PictureSettings, Placement, Shading};

/// A decoded picture: the pixels kept for rendering, and the intrinsic
/// size GNOME places it at. A source larger than the retained budget
/// keeps fewer pixels than its intrinsic size (`crate::decode_picture`);
/// placement still uses the intrinsic size, so `centered` and `wallpaper`
/// (tiled) draw it at its real size, as GNOME does, and only sampling
/// reads the retained pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub pixels: RgbaImage,
    pub intrinsic: [u32; 2],
}
impl From<RgbaImage> for Picture {
    fn from(pixels: RgbaImage) -> Self {
        Self {
            intrinsic: [pixels.width(), pixels.height()],
            pixels,
        }
    }
}
impl Picture {
    fn usable(&self) -> bool {
        self.pixels.width() > 0
            && self.pixels.height() > 0
            && self.intrinsic[0] > 0
            && self.intrinsic[1] > 0
    }
}

/// Actual physical output dimensions and logical layout, including gaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Geometry {
    pub physical: [u32; 2],
    pub origin: [i32; 2],
    pub desktop: [i32; 4],
    pub scale_bits: u64,
}
impl Geometry {
    pub fn scale(&self) -> f64 {
        f64::from_bits(self.scale_bits)
    }
    pub fn valid(&self) -> bool {
        let [w, h] = self.physical;
        w > 0
            && h > 0
            && u64::from(w) * u64::from(h) <= 7680 * 4320
            && self.desktop[2] > 0
            && self.desktop[3] > 0
            && self.scale().is_finite()
            && self.scale() > 0.0
    }
}

/// Render an opaque, fully composed B,G,R,A output. Image transparency reveals
/// the selected gradient; `none` suppresses only the image, not that gradient.
pub fn render(image: Option<&Picture>, settings: PictureSettings, g: Geometry) -> Option<Vec<u8>> {
    render_blend(image, None, 0.0, settings, g)
}

/// Place each keyframe independently, blend premultiplied contributions, then
/// add the selected pattern under the resulting transparency (Mutter ordering).
pub fn render_blend(
    from: Option<&Picture>,
    to: Option<&Picture>,
    progress: f64,
    settings: PictureSettings,
    g: Geometry,
) -> Option<Vec<u8>> {
    if !g.valid() || !progress.is_finite() || !(0.0..=1.0).contains(&progress) {
        return None;
    }
    let [w, h] = g.physical;
    let from = from.filter(|im| im.usable());
    let to = to.filter(|im| im.usable());
    let mut result = vec![0; w as usize * h as usize * 4];
    for y in 0..h {
        for x in 0..w {
            let mut color = pattern(settings, g, x, y);
            let mut premultiplied = [0.0; 3];
            let mut coverage = 0.0;
            for (image, weight) in [(from, 1.0 - progress), (to, progress)] {
                if let Some(im) = image {
                    if let Some((sx, sy, repeat)) =
                        source_coordinate(settings.placement, g, im, x, y)
                    {
                        let sample = sample(&im.pixels, sx, sy, repeat);
                        let alpha = sample[3] / 255.0 * weight;
                        coverage += alpha;
                        for channel in 0..3 {
                            premultiplied[channel] += sample[channel] * alpha;
                        }
                    }
                }
            }
            for channel in 0..3 {
                color[channel] = premultiplied[channel] + color[channel] * (1.0 - coverage);
            }
            let pos = (y as usize * w as usize + x as usize) * 4;
            result[pos..pos + 4].copy_from_slice(&[
                color[2].round().clamp(0.0, 255.0) as u8,
                color[1].round().clamp(0.0, 255.0) as u8,
                color[0].round().clamp(0.0, 255.0) as u8,
                255,
            ]);
        }
    }
    Some(result)
}

/// Premultiplied independently placed image contribution. Large outputs retain
/// direct worker composition instead of an unbounded additional float cache.
#[derive(Debug)]
pub struct PlacedImage {
    pub physical: [u32; 2],
    pub pixels: Vec<[f64; 4]>,
}
impl PlacedImage {
    pub fn bytes(&self) -> usize {
        self.pixels.len() * std::mem::size_of::<[f64; 4]>()
    }
    pub fn to_rgba8(&self) -> Vec<u8> {
        self.pixels
            .iter()
            .flat_map(|[r, g, b, alpha]| {
                let straight = |value: &f64| {
                    if *alpha > 0.0 {
                        (value / alpha).round().clamp(0.0, 255.0) as u8
                    } else {
                        0
                    }
                };
                [
                    straight(r),
                    straight(g),
                    straight(b),
                    (alpha * 255.0).round() as u8,
                ]
            })
            .collect()
    }
    pub fn from_rgba8(physical: [u32; 2], rgba: &[u8]) -> Option<Self> {
        let count = (physical[0] as usize).checked_mul(physical[1] as usize)?;
        (count.checked_mul(4)? == rgba.len() && count.checked_mul(32)? <= 64 * 1024 * 1024).then(
            || Self {
                physical,
                pixels: rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|px| {
                        let alpha = f64::from(px[3]) / 255.0;
                        [
                            f64::from(px[0]) * alpha,
                            f64::from(px[1]) * alpha,
                            f64::from(px[2]) * alpha,
                            alpha,
                        ]
                    })
                    .collect(),
            },
        )
    }
}
pub fn place(image: &Picture, placement: Placement, g: Geometry) -> Option<PlacedImage> {
    // Validate BEFORE any multiplication: huge invalid u32
    // dimensions would overflow `w * h * 32` (and panic under
    // checked arithmetic) instead of returning None.
    if !g.valid() || !image.usable() {
        return None;
    }
    let count = u64::from(g.physical[0]).checked_mul(u64::from(g.physical[1]))?;
    let bytes = count.checked_mul(32)?;
    if bytes > 64 * 1024 * 1024 {
        return None;
    }
    let mut pixels = vec![[0.0; 4]; count as usize];
    for y in 0..g.physical[1] {
        for x in 0..g.physical[0] {
            if let Some((sx, sy, repeat)) = source_coordinate(placement, g, image, x, y) {
                let value = sample(&image.pixels, sx, sy, repeat);
                let alpha = value[3] / 255.0;
                pixels[(y * g.physical[0] + x) as usize] =
                    [value[0] * alpha, value[1] * alpha, value[2] * alpha, alpha];
            }
        }
    }
    Some(PlacedImage {
        physical: g.physical,
        pixels,
    })
}
pub fn render_placed_blend(
    from: Option<&PlacedImage>,
    to: Option<&PlacedImage>,
    progress: f64,
    settings: PictureSettings,
    g: Geometry,
) -> Option<Vec<u8>> {
    if !g.valid()
        || !progress.is_finite()
        || !(0.0..=1.0).contains(&progress)
        || [from, to].into_iter().flatten().any(|p| {
            p.physical != g.physical
                || p.pixels.len() != g.physical[0] as usize * g.physical[1] as usize
        })
    {
        return None;
    }
    let mut result = vec![0; g.physical[0] as usize * g.physical[1] as usize * 4];
    for y in 0..g.physical[1] {
        for x in 0..g.physical[0] {
            let index = (y * g.physical[0] + x) as usize;
            let mut value = [0.0; 4];
            for (frame, weight) in [(from, 1.0 - progress), (to, progress)] {
                if let Some(frame) = frame {
                    for (channel, target) in value.iter_mut().enumerate() {
                        *target += frame.pixels[index][channel] * weight;
                    }
                }
            }
            let pattern = pattern(settings, g, x, y);
            let color = [0, 1, 2].map(|channel| {
                (value[channel] + pattern[channel] * (1.0 - value[3]))
                    .round()
                    .clamp(0.0, 255.0) as u8
            });
            result[index * 4..index * 4 + 4].copy_from_slice(&[color[2], color[1], color[0], 255]);
        }
    }
    Some(result)
}
fn pattern(settings: PictureSettings, g: Geometry, x: u32, y: u32) -> [f64; 3] {
    let [w, h] = g.physical;
    // Mutter uses a two-texel LINEAR/CLAMP texture with normalized
    // coordinates: its first/last quarters retain the endpoint colors.
    let progress = match settings.shading {
        Shading::Solid => 0.0,
        Shading::Horizontal => (2.0 * (f64::from(x) + 0.5) / f64::from(w) - 0.5).clamp(0.0, 1.0),
        Shading::Vertical => (2.0 * (f64::from(y) + 0.5) / f64::from(h) - 0.5).clamp(0.0, 1.0),
    };
    let mut color = [0.0; 3];
    for (channel, value) in color.iter_mut().enumerate() {
        *value = f64::from(settings.primary[channel]) * (1.0 - progress)
            + f64::from(settings.secondary[channel]) * progress;
    }
    color
}

/// Place by the picture's intrinsic size; return the sample position in
/// its retained pixels.
fn source_coordinate(
    p: Placement,
    g: Geometry,
    picture: &Picture,
    x: u32,
    y: u32,
) -> Option<(f64, f64, bool)> {
    let (w, h, iw, ih) = (
        f64::from(g.physical[0]),
        f64::from(g.physical[1]),
        f64::from(picture.intrinsic[0]),
        f64::from(picture.intrinsic[1]),
    );
    let (pw, ph) = (
        f64::from(picture.pixels.width()),
        f64::from(picture.pixels.height()),
    );
    let (x, y) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
    let (left, top, dw, dh, repeat) = match p {
        Placement::None => return None,
        Placement::Centered => (
            (w / 2.0).trunc() - (iw / 2.0).trunc(),
            (h / 2.0).trunc() - (ih / 2.0).trunc(),
            iw,
            ih,
            false,
        ),
        Placement::Stretched => (0.0, 0.0, w, h, false),
        Placement::Scaled | Placement::Zoom => {
            let scale = if p == Placement::Scaled {
                (w / iw).min(h / ih)
            } else {
                (w / iw).max(h / ih)
            };
            let (dw, dh) = ((iw * scale).trunc().max(1.0), (ih * scale).trunc().max(1.0));
            (
                (w / 2.0).trunc() - (dw / 2.0).trunc(),
                (h / 2.0).trunc() - (dh / 2.0).trunc(),
                dw,
                dh,
                false,
            )
        }
        Placement::Spanned => {
            let scale = g.scale();
            (
                f64::from(g.desktop[0] - g.origin[0]) * scale,
                f64::from(g.desktop[1] - g.origin[1]) * scale,
                f64::from(g.desktop[2]) * scale,
                f64::from(g.desktop[3]) * scale,
                false,
            )
        }
        Placement::Wallpaper => {
            // Mutter's tiled texture uses logical layout for a global centered
            // tile phase, shared across monitors, instead of restarting at each.
            let scale = g.scale();
            let left = (f64::from(g.desktop[0]) + ((f64::from(g.desktop[2]) - iw) / 2.0).trunc()
                - f64::from(g.origin[0]))
                * scale;
            let top = (f64::from(g.desktop[1]) + ((f64::from(g.desktop[3]) - ih) / 2.0).trunc()
                - f64::from(g.origin[1]))
                * scale;
            (left, top, iw * scale, ih * scale, true)
        }
    };
    if !repeat && (x < left || y < top || x >= left + dw || y >= top + dh) {
        return None;
    }
    Some((
        (x - left) / dw * pw - 0.5,
        (y - top) / dh * ph - 0.5,
        repeat,
    ))
}

fn sample(im: &RgbaImage, x: f64, y: f64, repeat: bool) -> [f64; 4] {
    let (ix, iy) = (x.floor() as i64, y.floor() as i64);
    let (fx, fy) = (x - x.floor(), y - y.floor());
    let coord = |value: i64, size: u32| {
        if repeat {
            value.rem_euclid(i64::from(size)) as u32
        } else {
            value.clamp(0, i64::from(size) - 1) as u32
        }
    };
    let mut result = [0.0; 4];
    // Interpolate premultiplied channels so transparent RGB cannot leak halos.
    for (dx, dy, weight) in [
        (0, 0, (1.0 - fx) * (1.0 - fy)),
        (1, 0, fx * (1.0 - fy)),
        (0, 1, (1.0 - fx) * fy),
        (1, 1, fx * fy),
    ] {
        let pixel = im.get_pixel(coord(ix + dx, im.width()), coord(iy + dy, im.height()));
        let alpha = f64::from(pixel[3]) / 255.0;
        for channel in 0..3 {
            result[channel] += f64::from(pixel[channel]) * alpha * weight;
        }
        result[3] += f64::from(pixel[3]) * weight;
    }
    if result[3] > 0.0 {
        let alpha = result[3] / 255.0;
        for value in &mut result[..3] {
            *value /= alpha;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn geometry(w: u32, h: u32) -> Geometry {
        Geometry {
            physical: [w, h],
            origin: [0, 0],
            desktop: [0, 0, w as i32, h as i32],
            scale_bits: 1.0f64.to_bits(),
        }
    }
    fn pixel(bytes: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        bytes[(y * width + x) * 4..(y * width + x + 1) * 4]
            .try_into()
            .unwrap()
    }
    fn settings(placement: Placement) -> PictureSettings {
        PictureSettings {
            placement,
            primary: [0, 255, 0],
            secondary: [255, 0, 0],
            shading: Shading::Solid,
        }
    }
    #[test]
    fn place_rejects_invalid_and_overflowing_geometry_without_panic() {
        let image = RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]));
        // u32::MAX dimensions would overflow `w * h * 32` if
        // multiplied before validation (panic in debug/test).
        let huge = Geometry {
            physical: [u32::MAX, u32::MAX],
            origin: [0, 0],
            desktop: [0, 0, 1, 1],
            scale_bits: 1.0f64.to_bits(),
        };
        assert!(!huge.valid());
        assert!(place(&image.clone().into(), Placement::Centered, huge).is_none());
        // Zero and negative-extent geometry likewise.
        assert!(place(&image.clone().into(), Placement::Centered, geometry(0, 64)).is_none());
        let negative = Geometry {
            physical: [64, 64],
            origin: [0, 0],
            desktop: [0, 0, -64, 64],
            scale_bits: 1.0f64.to_bits(),
        };
        assert!(place(&image.clone().into(), Placement::Centered, negative).is_none());
        // Empty image rejects even with valid geometry.
        let empty = RgbaImage::new(0, 0);
        assert!(place(&empty.clone().into(), Placement::Centered, geometry(64, 64)).is_none());
        // Valid geometry over the 64 MiB placed budget refuses the
        // cache (7680 * 4320 * 32 bytes of f64 pixels).
        let big = geometry(7680, 4320);
        assert!(big.valid());
        assert!(place(&image.clone().into(), Placement::Centered, big).is_none());
        // Small valid placements still work.
        let placed = place(&image.clone().into(), Placement::Centered, geometry(4, 2)).unwrap();
        assert_eq!(placed.pixels.len(), 8);
    }

    #[test]
    fn blend_places_each_image_before_transparent_underlay() {
        let a = RgbaImage::from_pixel(2, 2, image::Rgba([240, 0, 0, 128]));
        let b = RgbaImage::from_pixel(4, 2, image::Rgba([0, 0, 240, 255]));
        let bytes = render_blend(
            Some(&a.clone().into()),
            Some(&b.clone().into()),
            0.5,
            settings(Placement::Centered),
            geometry(4, 2),
        )
        .unwrap();
        // Left edge contains only B: half opaque blue + half opaque green.
        assert_eq!(pixel(&bytes, 4, 0, 0), [120, 128, 0, 255]);
        // Center includes separately placed translucent A and opaque B.
        assert_eq!(pixel(&bytes, 4, 1, 0), [120, 64, 60, 255]);
        let placed_a = place(&a.clone().into(), Placement::Centered, geometry(4, 2)).unwrap();
        let placed_b = place(&b.clone().into(), Placement::Centered, geometry(4, 2)).unwrap();
        assert_eq!(
            render_placed_blend(
                Some(&placed_a),
                Some(&placed_b),
                0.5,
                settings(Placement::Centered),
                geometry(4, 2)
            )
            .unwrap(),
            bytes
        );
        assert_eq!(
            render_blend(
                Some(&a.clone().into()),
                Some(&b.clone().into()),
                0.0,
                settings(Placement::Centered),
                geometry(4, 2)
            ),
            render(
                Some(&a.clone().into()),
                settings(Placement::Centered),
                geometry(4, 2)
            )
        );
        assert!(render_blend(
            Some(&a.clone().into()),
            Some(&b.clone().into()),
            f64::NAN,
            settings(Placement::Zoom),
            geometry(4, 2)
        )
        .is_none());
    }
    #[test]
    fn static_modes_reveal_distinct_real_image_regions() {
        let mut im = RgbaImage::from_pixel(4, 2, image::Rgba([255, 0, 0, 255]));
        for y in 0..2 {
            for x in 2..4 {
                im.put_pixel(x, y, image::Rgba([0, 0, 255, 255]));
            }
        }
        let g = geometry(8, 8);
        let none = render(Some(&im.clone().into()), settings(Placement::None), g).unwrap();
        assert_eq!(pixel(&none, 8, 4, 4), [0, 255, 0, 255]);
        let centered = render(Some(&im.clone().into()), settings(Placement::Centered), g).unwrap();
        assert_eq!(pixel(&centered, 8, 0, 0), [0, 255, 0, 255]);
        assert_eq!(pixel(&centered, 8, 2, 3), [0, 0, 255, 255]);
        assert_eq!(pixel(&centered, 8, 5, 4), [255, 0, 0, 255]);
        let scaled = render(Some(&im.clone().into()), settings(Placement::Scaled), g).unwrap();
        assert_eq!(pixel(&scaled, 8, 0, 0), [0, 255, 0, 255]);
        assert_eq!(pixel(&scaled, 8, 0, 2), [0, 0, 255, 255]);
        assert_eq!(pixel(&scaled, 8, 7, 5), [255, 0, 0, 255]);
        for mode in [Placement::Stretched, Placement::Zoom] {
            let rendered = render(Some(&im.clone().into()), settings(mode), g).unwrap();
            assert_eq!(pixel(&rendered, 8, 0, 0), [0, 0, 255, 255]);
            assert_eq!(pixel(&rendered, 8, 7, 7), [255, 0, 0, 255]);
        }
    }
    #[test]
    fn gradients_and_transparency_compose_under_none_and_centered() {
        let mut s = settings(Placement::None);
        s.primary = [0, 0, 0];
        s.secondary = [200, 0, 0];
        s.shading = Shading::Horizontal;
        let horizontal = render(None, s, geometry(4, 2)).unwrap();
        assert_eq!(pixel(&horizontal, 4, 0, 0), [0, 0, 0, 255]);
        assert_eq!(pixel(&horizontal, 4, 3, 1), [0, 0, 200, 255]);
        s.shading = Shading::Vertical;
        let vertical = render(None, s, geometry(4, 2)).unwrap();
        assert_eq!(pixel(&vertical, 4, 0, 0), [0, 0, 0, 255]);
        assert_eq!(pixel(&vertical, 4, 3, 1), [0, 0, 200, 255]);
        let im = RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 255, 128]));
        s.placement = Placement::Centered;
        s.shading = Shading::Solid;
        s.primary = [200, 0, 0];
        let blended = render(Some(&im.clone().into()), s, geometry(1, 1)).unwrap();
        assert_eq!(pixel(&blended, 1, 0, 0), [128, 0, 100, 255]);
    }
    #[test]
    fn spanned_maps_real_global_union_instead_of_repeating_each_monitor() {
        let mut im = RgbaImage::from_pixel(8, 2, image::Rgba([255, 0, 0, 255]));
        for y in 0..2 {
            for x in 4..8 {
                im.put_pixel(x, y, image::Rgba([0, 0, 255, 255]));
            }
        }
        let mut left = geometry(4, 2);
        left.origin = [-4, 0];
        left.desktop = [-4, 0, 8, 2];
        let mut right = left;
        right.origin = [0, 0];
        let a = render(Some(&im.clone().into()), settings(Placement::Spanned), left).unwrap();
        let b = render(
            Some(&im.clone().into()),
            settings(Placement::Spanned),
            right,
        )
        .unwrap();
        assert_eq!(pixel(&a, 4, 3, 1), [0, 0, 255, 255]);
        assert_eq!(pixel(&b, 4, 0, 1), [255, 0, 0, 255]);
        right.physical = [8, 4];
        right.scale_bits = 2.0f64.to_bits();
        let b = render(
            Some(&im.clone().into()),
            settings(Placement::Spanned),
            right,
        )
        .unwrap();
        assert_eq!(pixel(&b, 8, 7, 3), [255, 0, 0, 255]);
    }
    #[test]
    fn shrunk_pictures_keep_their_intrinsic_placement() {
        // An 8x2 picture retained as 4x1: left half red, right half blue.
        let mut pixels = RgbaImage::from_pixel(4, 1, image::Rgba([255, 0, 0, 255]));
        for x in 2..4 {
            pixels.put_pixel(x, 0, image::Rgba([0, 0, 255, 255]));
        }
        let shrunk = Picture {
            pixels,
            intrinsic: [8, 2],
        };
        let full = {
            let mut im = RgbaImage::from_pixel(8, 2, image::Rgba([255, 0, 0, 255]));
            for y in 0..2 {
                for x in 4..8 {
                    im.put_pixel(x, y, image::Rgba([0, 0, 255, 255]));
                }
            }
            Picture::from(im)
        };
        // Centered on 12x4 at its intrinsic 8x2: columns 2..10, rows 1..3,
        // exactly where the full-size picture lands (BGRA pixels).
        let g = geometry(12, 4);
        for picture in [&shrunk, &full] {
            let centered = render(Some(picture), settings(Placement::Centered), g).unwrap();
            assert_eq!(pixel(&centered, 12, 1, 1), [0, 255, 0, 255]);
            assert_eq!(pixel(&centered, 12, 2, 1), [0, 0, 255, 255]);
            assert_eq!(pixel(&centered, 12, 9, 2), [255, 0, 0, 255]);
            assert_eq!(pixel(&centered, 12, 10, 2), [0, 255, 0, 255]);
            assert_eq!(pixel(&centered, 12, 5, 0), [0, 255, 0, 255]);
            // Tiled repeats with the intrinsic 8-pixel period from x = 2
            // (BGRA: red is [0, 0, 255], blue [255, 0, 0]); samples stay
            // inside a half so retained-texel seams cannot blend.
            let tiled = render(Some(picture), settings(Placement::Wallpaper), g).unwrap();
            assert_eq!(pixel(&tiled, 12, 3, 0), [0, 0, 255, 255]);
            assert_eq!(pixel(&tiled, 12, 11, 0), [0, 0, 255, 255]);
            assert_eq!(pixel(&tiled, 12, 7, 0), [255, 0, 0, 255]);
        }
        assert!(render(
            Some(&Picture {
                pixels: RgbaImage::new(1, 1),
                intrinsic: [0, 1],
            }),
            settings(Placement::Zoom),
            g
        )
        .unwrap()
        .chunks(4)
        .all(|p| p == [0, 255, 0, 255]));
    }
    #[test]
    fn tiles_share_global_phase_across_monitor_origins() {
        let mut im = RgbaImage::from_pixel(2, 1, image::Rgba([255, 0, 0, 255]));
        im.put_pixel(1, 0, image::Rgba([0, 0, 255, 255]));
        let mut left = geometry(3, 1);
        left.desktop = [0, 0, 6, 1];
        let mut right = left;
        right.origin = [3, 0];
        let a = render(
            Some(&im.clone().into()),
            settings(Placement::Wallpaper),
            left,
        )
        .unwrap();
        let b = render(
            Some(&im.clone().into()),
            settings(Placement::Wallpaper),
            right,
        )
        .unwrap();
        assert_eq!(pixel(&a, 3, 0, 0), [0, 0, 255, 255]);
        assert_eq!(pixel(&b, 3, 0, 0), [255, 0, 0, 255]);
    }
    #[test]
    fn invalid_geometry_is_rejected_before_allocation() {
        let mut g = geometry(8, 8);
        g.scale_bits = f64::NAN.to_bits();
        assert!(render(None, settings(Placement::None), g).is_none());
        g = geometry(u32::MAX, u32::MAX);
        assert!(render(None, settings(Placement::None), g).is_none());
    }
    #[test]
    fn gradient_matches_actual_two_texel_gl_linear_clamp_sampling() {
        let mut s = settings(Placement::None);
        s.primary = [0, 200, 0];
        s.secondary = [0, 0, 200];
        s.shading = Shading::Horizontal;
        let actual = render(None, s, geometry(8, 1)).unwrap();
        // Retained Mesa EGL sampler operation; not a GNOME desktop capture.
        let expected = [
            [0, 200, 0, 255],
            [0, 200, 0, 255],
            [25, 175, 0, 255],
            [75, 125, 0, 255],
            [125, 75, 0, 255],
            [175, 25, 0, 255],
            [200, 0, 0, 255],
            [200, 0, 0, 255],
        ];
        for (index, expected) in expected.into_iter().enumerate() {
            assert_eq!(pixel(&actual, 8, index, 0), expected);
        }
    }
}
