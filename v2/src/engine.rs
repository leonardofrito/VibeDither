use crate::settings::{Control::*, Settings};
use image::{imageops, RgbaImage};
use rayon::prelude::*;
use std::borrow::Cow;

#[inline]
fn luma(p: &[u8]) -> u8 {
    ((54 * p[0] as u32 + 183 * p[1] as u32 + 19 * p[2] as u32 + 128) >> 8) as u8
}
fn adjust<'a>(src: &'a RgbaImage, s: &Settings) -> Cow<'a, RgbaImage> {
    if s.neutral() {
        return Cow::Borrowed(src);
    }
    let (w, h) = src.dimensions();
    let mut out = src.clone();
    let master = s.curve(0);
    let lut = [1, 2, 3].map(|ch| s.curve(ch).map(|v| master[v as usize]));
    let white = [
        1. + s.pct(Temperature) * 0.4 + s.pct(Tint) * 0.1,
        1. - s.pct(Tint) * 0.25,
        1. - s.pct(Temperature) * 0.4 + s.pct(Tint) * 0.1,
    ];
    let gain = 2f32.powf(s.get(Exposure) as f32 / 10.) / 255.;
    let sharp = s.pct(Sharpness);
    out.par_chunks_mut(w as usize * 4)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, p) in row.chunks_exact_mut(4).enumerate() {
                let mut c = [0f32; 3];
                for k in 0..3 {
                    let mut v = p[k] as f32;
                    if sharp > 0. && x > 0 && x + 1 < w as usize && y > 0 && y + 1 < h as usize {
                        let i = (y * w as usize + x) * 4 + k;
                        let stride = w as usize * 4;
                        let a = src.as_raw();
                        v += sharp
                            * (4. * v
                                - a[i - 4] as f32
                                - a[i + 4] as f32
                                - a[i - stride] as f32
                                - a[i + stride] as f32);
                    }
                    c[k] = (v * gain * white[k] + s.pct(Bright) - 0.5) * s.pct(Contrast) + 0.5;
                }
                let y = (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]).clamp(0., 1.);
                let sat = s.pct(Saturation)
                    + s.pct(Vibrance)
                        * (1.
                            - (c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])).clamp(0., 1.));
                let d = 1. - y;
                let shift = 1.7 * y * d * (s.pct(Shadows) * d + s.pct(Highlights) * y)
                    + 0.35 * (s.pct(Blacks) * d * d * d + s.pct(Whites) * y * y * y);
                for k in 0..3 {
                    p[k] = lut[k][((y + (c[k] - y) * sat + shift) * 255.)
                        .round()
                        .clamp(0., 255.) as usize];
                }
            }
        });
    Cow::Owned(out)
}

// Coordinates alone determine the random pattern. A paused frame, a seek and
// an exported frame use precisely the same set of marks.
fn noise(x: i32, y: i32, seed: i32) -> f32 {
    let mut n = (x as u32).wrapping_mul(0x9e3779b1)
        ^ (y as u32).wrapping_mul(0x85ebca77)
        ^ (seed as u32).wrapping_mul(0xc2b2ae3d);
    n = (n ^ (n >> 16)).wrapping_mul(0x7feb352d);
    n = (n ^ (n >> 15)).wrapping_mul(0x846ca68b);
    ((n ^ (n >> 16)) >> 8) as f32 / 16777216.
}
fn bayer(mut x: u32, mut y: u32, order: i32) -> f32 {
    let mut value = 0;
    for _ in 0..order {
        value = value * 4 + 2 * ((x ^ y) & 1) + (y & 1);
        x >>= 1;
        y >>= 1;
    }
    (value as f32 + 0.5) / (1 << (2 * order)) as f32
}

const FLOYD: &[(isize, usize, i32)] = &[(1, 0, 7), (-1, 1, 3), (0, 1, 5), (1, 1, 1)];
const ATKINSON: &[(isize, usize, i32)] = &[
    (1, 0, 1),
    (2, 0, 1),
    (-1, 1, 1),
    (0, 1, 1),
    (1, 1, 1),
    (0, 2, 1),
];
const STUCKI: &[(isize, usize, i32)] = &[
    (1, 0, 8),
    (2, 0, 4),
    (-2, 1, 2),
    (-1, 1, 4),
    (0, 1, 8),
    (1, 1, 4),
    (2, 1, 2),
    (-2, 2, 1),
    (-1, 2, 2),
    (0, 2, 4),
    (1, 2, 2),
    (2, 2, 1),
];
fn diffuse(data: &mut [u8], w: usize, s: &Settings) {
    let (kernel, denom) = match s.get(Mode) {
        4 => (FLOYD, 16.),
        5 => (ATKINSON, 8.),
        _ => (STUCKI, 42.),
    };
    let strength = s.pct(Strength) / denom;
    let levels = (s.get(Levels) - 1) as f32;
    let bias = 1. - s.pct(Threshold);
    // Two guard pixels on both sides absorb error at the edges.
    let pitch = w + 4;
    let mut errors = vec![0f32; 3 * pitch];
    for (y, row) in data.chunks_exact_mut(w).enumerate() {
        let dir = if y % 2 == 0 { 1 } else { -1 };
        for i in 0..w {
            let x = if dir == 1 { i } else { w - 1 - i };
            let v = row[x] as f32 * (levels / 255.) + errors[x + 2];
            let q = (v + bias).floor().clamp(0., levels);
            row[x] = (q * (255. / levels)).round() as u8;
            let e = (v - q) * strength;
            for &(dx, dy, weight) in kernel {
                errors[(x + 2).wrapping_add_signed(dx * dir) + dy * pitch] += e * weight as f32;
            }
        }
        errors.rotate_left(pitch);
        errors[2 * pitch..].fill(0.);
    }
}
fn pixelate(src: &RgbaImage, s: &Settings, k: usize) -> Vec<u8> {
    let step = s.get(Pixel) as usize;
    let (w, h) = (src.width() as usize, src.height() as usize);
    let pw = w.div_ceil(step);
    let ph = h.div_ceil(step);
    let mut data = vec![0; pw * ph];
    let mode = s.get(Mode);
    let levels = (s.get(Levels) - 1) as f32;
    data.par_chunks_mut(pw).enumerate().for_each(|(y, row)| {
        for (x, p) in row.iter_mut().enumerate() {
            let mut sum = 0u32;
            let mut weight = 0u32;
            for j in y * step..h.min((y + 1) * step) {
                for i in x * step..w.min((x + 1) * step) {
                    let v = &src.as_raw()[4 * (j * w + i)..][..4];
                    sum += value(v, k) as u32 * v[3] as u32;
                    weight += v[3] as u32;
                }
            }
            let v = sum / weight.max(1);
            if (4..=6).contains(&mode) {
                *p = v as u8;
                continue;
            }
            let t = match mode {
                3 => bayer(x as u32, y as u32, s.get(Matrix) + 1),
                7 => noise(x as i32, y as i32, s.get(Seed)),
                _ => 0.5,
            };
            let t = (s.pct(Threshold) + (t - 0.5) * s.pct(Strength)).clamp(0.0001, 0.9999);
            *p = ((v as f32 * (levels / 255.) + 1. - t).floor() * (255. / levels)).round() as u8;
        }
    });
    if (4..=6).contains(&mode) {
        diffuse(&mut data, pw, s);
    }
    data
}
#[inline]
fn value(p: &[u8], channel: usize) -> u8 {
    if channel == 3 {
        luma(p)
    } else {
        p[channel]
    }
}

// One local tone per sample. Smooth abrupt width changes without blurring
// the final edges. A sliding sum keeps the work independent of screen pitch.
fn filtered_tones(src: &RgbaImage, k: usize, radius: usize) -> Vec<f32> {
    let (w, h) = (src.width() as usize, src.height() as usize);
    let mut a = vec![0.; w * h];
    let norm = 1. / (2 * radius + 1) as f32;
    a.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let get = |x: usize| value(&src.get_pixel(x.min(w - 1) as u32, y as u32).0, k) as f32;
        let mut sum = get(0) * radius as f32 + (0..=radius).map(get).sum::<f32>();
        for (x, tone) in row.iter_mut().enumerate() {
            *tone = sum * norm;
            sum += get(x + radius + 1) - get(x.saturating_sub(radius));
        }
    });
    if radius == 0 {
        return a;
    }
    let mut out = vec![0.; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        for d in 0..=2 * radius {
            let sy = (y + d).saturating_sub(radius).min(h - 1);
            for (v, sample) in row.iter_mut().zip(&a[sy * w..][..w]) {
                *v += sample * norm;
            }
        }
    });
    out
}
struct Mark {
    x: f32,
    y: f32,
    r: f32,
}
// Compute marks once on a rotated lattice in source coordinates. Only the
// final raster pass knows the output pixel size. No nearest-neighbor mosaic.
fn screen(src: &RgbaImage, s: &Settings, k: usize, scale: u32) -> Vec<u8> {
    let stipple = s.get(Mode) == 1;
    let line = s.get(Mode) == 2;
    let pitch = s.decimal(if stipple { Gap } else { Pitch });
    let angle = if stipple {
        0.
    } else {
        s.decimal([RedAngle, GreenAngle, BlueAngle, Angle][k])
    };
    let (sin, cos) = angle.to_radians().sin_cos();
    let factor = scale as f32;
    let (w, h) = (
        (src.width() * scale) as usize,
        (src.height() * scale) as usize,
    );
    let gain = 2f32.powf(s.pct(Gain) * 2.);
    let ink = |v: f32| {
        let a = 1. - v / 255.;
        a * gain / (1. + a * (gain - 1.))
    };
    let mut mask = vec![255; w * h];
    if line {
        let radius = (pitch * s.pct(Softness) * 0.5).round() as usize;
        let tones = filtered_tones(src, k, radius);
        mask.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, p) in row.iter_mut().enumerate() {
                let v = tones[(y / scale as usize) * src.width() as usize + x / scale as usize];
                let period = pitch * factor;
                let width = period * ink(v);
                let phase = ((x as f32 + 0.5) * sin + (y as f32 + 0.5) * cos).rem_euclid(period);
                // Integrate both edges of each stripe over the pixel footprint.
                // Even hairlines and hairline gaps fade continuously.
                let distance = (phase - period * 0.5).abs();
                let coverage = |d: f32| {
                    (0.5 + width * 0.5 - d).clamp(0., 1.) - (0.5 - width * 0.5 - d).clamp(0., 1.)
                };
                *p = ((1. - coverage(distance) - coverage(period - distance)) * 255.).round() as u8;
            }
        });
        return mask;
    }
    const BAND: usize = 32;
    let mut bands: Vec<Vec<Mark>> = (0..h.div_ceil(BAND)).map(|_| Vec::new()).collect();
    let shape = if stipple { 0 } else { s.get(Shape) };
    let seed = s.get(Seed);
    let margin = if stipple { s.decimal(Diameter) } else { pitch };
    let (sw, sh) = (src.width() as f32, src.height() as f32);
    let (cx, cy) = (sw * 0.5, sh * 0.5);
    let nx = ((cx * cos.abs() + cy * sin.abs() + margin) / pitch).ceil() as i32 + 1;
    let ny = ((cx * sin.abs() + cy * cos.abs() + margin) / pitch).ceil() as i32 + 1;
    let n = (pitch as usize).min(8);
    for j in -ny..=ny {
        for i in -nx..=nx {
            let (mut x, mut y) = (
                cx + pitch * (cos * i as f32 - sin * j as f32),
                cy + pitch * (sin * i as f32 + cos * j as f32),
            );
            if stipple {
                x += (noise(i, j, seed) - 0.5) * pitch * s.pct(Jitter);
                y += (noise(i, j, seed + 1) - 0.5) * pitch * s.pct(Jitter);
            }
            if x < -margin || x > sw + margin || y < -margin || y > sh + margin {
                continue;
            }
            let mut sum = 0u32;
            let mut weight = 0u32;
            for b in 0..n {
                let sy =
                    (y + ((b as f32 + 0.5) / n as f32 - 0.5) * pitch).clamp(0., sh - 1.) as u32;
                for a in 0..n {
                    let sx =
                        (x + ((a as f32 + 0.5) / n as f32 - 0.5) * pitch).clamp(0., sw - 1.) as u32;
                    let p = src.get_pixel(sx, sy).0;
                    sum += value(&p, k) as u32 * p[3] as u32;
                    weight += p[3] as u32;
                }
            }
            if weight == 0 {
                continue;
            }
            let t = ink(sum as f32 / weight as f32).clamp(0., 1.);
            if t < 0.0001 {
                continue;
            }
            let r = if stipple {
                if noise(i, j, seed + 2) >= t.sqrt() * s.pct(Density) {
                    continue;
                }
                (s.decimal(Diameter) * 0.5 * (0.26 + 0.74 * t.sqrt())).max(1.)
            } else {
                // Invert covered area in a unit cell. Dots meet at the
                // midtones, then overlap to close up the paper in shadows.
                pitch
                    * match shape {
                        1 => {
                            if t < 0.5 {
                                (t * 0.5).sqrt()
                            } else {
                                1. - ((1. - t) * 0.5).sqrt()
                            }
                        }
                        2 => t.sqrt() * 0.5,
                        _ => {
                            if t <= std::f32::consts::FRAC_PI_4 {
                                (t / std::f32::consts::PI).sqrt()
                            } else {
                                0.5 + 0.207107
                                    * (1. - ((1. - t) / (1. - std::f32::consts::FRAC_PI_4)).sqrt())
                            }
                        }
                    }
                    + if t > 0.999 { 0.8 / factor } else { 0. }
            } * factor
                * if stipple { 1. } else { s.pct(Size) };
            let bound = r * 1.415 + 1.;
            let first = (y * factor - bound) as usize / BAND;
            let last = ((y * factor + bound) as usize / BAND + 1).min(bands.len());
            if first < last {
                for band in &mut bands[first..last] {
                    band.push(Mark {
                        x: x * factor,
                        y: y * factor,
                        r,
                    });
                }
            }
        }
    }
    mask.par_chunks_mut(w * BAND)
        .zip(bands)
        .enumerate()
        .for_each(|(b, (pixels, marks))| {
            for Mark { x, y, r } in marks {
                let bound = if shape == 2 { r * 1.415 + 1. } else { r + 1. };
                let lo = (x - bound) as usize;
                let hi = w.min((x + bound).ceil() as usize);
                if hi <= lo {
                    continue;
                }
                for py in (b * BAND).max((y - bound) as usize)
                    ..h.min((b + 1) * BAND).min((y + bound).ceil() as usize)
                {
                    let dy = py as f32 + 0.5 - y;
                    let row = &mut pixels[(py - b * BAND) * w + lo..(py - b * BAND) * w + hi];
                    for (a, p) in row.iter_mut().enumerate() {
                        let dx = (lo + a) as f32 + 0.5 - x;
                        let distance = if shape == 0 {
                            (dx * dx + dy * dy).sqrt() - r
                        } else {
                            let u = (dx * cos + dy * sin).abs();
                            let v = (dy * cos - dx * sin).abs();
                            if shape == 1 {
                                (u + v - r) * std::f32::consts::FRAC_1_SQRT_2
                            } else {
                                u.max(v) - r
                            }
                        };
                        *p = (*p).min(((distance + 0.5) * 255.) as u8);
                    }
                }
            }
        });
    mask
}

pub fn render(src: &RgbaImage, s: &Settings, scale: u32) -> RgbaImage {
    let src = adjust(src, s);
    let mode = s.get(Mode);
    if mode == 10 {
        return crate::ascii::render(&src, s, scale);
    }
    let rgb = s.get(Palette) == 1;
    let invert = s.get(Invert) == 1;
    let mix = if mode == 9 { 0 } else { s.get(Blend) as u32 };
    let clear = !rgb && s.get(Cutout) != 0;
    let (w, h) = src.dimensions();
    let (ow, oh) = (w * scale, h * scale);
    let mut out = if scale == 1 {
        src.as_ref().clone()
    } else {
        imageops::resize(src.as_ref(), ow, oh, imageops::FilterType::Nearest)
    };
    let palette = s.palette();
    let smooth = s.get(Edges) != 0;
    // Pick two real swatches from the local tone. Coverage interpolates only
    // those two colors, never walks across unrelated hues at the boundary.
    let half = s.get(Levels) as usize / 2;
    let pigments: [([u8; 3], [u8; 3]); 256] = std::array::from_fn(|t| {
        let slot = t * half / 256;
        let color = |i: usize| palette[if invert { 255 - i } else { i }];
        let shade = |idx: usize| {
            let i = idx * 255 / (2 * half - 1);
            let a = color(i);
            if mix == 0 {
                return a;
            }
            if !smooth {
                return color((i * (100 - mix as usize) + t * mix as usize + 50) / 100);
            }
            let b = color(t);
            std::array::from_fn(|k| {
                ((a[k] as u32 * (100 - mix) + b[k] as u32 * mix + 50) / 100) as u8
            })
        };
        (shade(slot), shade(slot + half))
    });
    let step = s.get(Pixel) as u32;
    let stride = w.div_ceil(step);
    let calc = |k| match mode {
        0..=2 => screen(&src, s, k, scale),
        9 => vec![],
        _ => pixelate(&src, s, k),
    };
    let masks = if rgb {
        (0..3).into_par_iter().map(calc).collect::<Vec<_>>()
    } else {
        vec![calc(3)]
    };
    out.par_chunks_mut(ow as usize * 4)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, p) in row.chunks_exact_mut(4).enumerate() {
                let index = if mode < 3 {
                    y * ow as usize + x
                } else {
                    ((y as u32 / scale / step) * stride + x as u32 / scale / step) as usize
                };
                let read = |channel: usize| {
                    let source = || value(p, if rgb { channel } else { 3 });
                    let v = if mode == 9 {
                        source()
                    } else if mix == 0 {
                        masks[channel][index]
                    } else {
                        ((masks[channel][index] as u32 * (100 - mix) + source() as u32 * mix + 50)
                            / 100) as u8
                    };
                    if invert {
                        255 - v
                    } else {
                        v
                    }
                };
                let color = if rgb {
                    [read(0), read(1), read(2)]
                } else if clear {
                    let mut tone = read(0);
                    if mode < 3 && !smooth {
                        tone = if tone < 128 { 0 } else { 255 };
                    }
                    p[3] = ((p[3] as u16 * (255 - tone as u16) + 127) / 255) as u8;
                    palette[0]
                } else if mode < 3 {
                    let (a, b) = pigments[luma(p) as usize];
                    let coverage = masks[0][index] as u32;
                    if !smooth {
                        if coverage < 128 {
                            a
                        } else {
                            b
                        }
                    } else {
                        std::array::from_fn(|k| {
                            ((a[k] as u32 * (255 - coverage) + b[k] as u32 * coverage + 127) / 255)
                                as u8
                        })
                    }
                } else {
                    palette[read(0) as usize]
                };
                p[..3].copy_from_slice(&color);
            }
        });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    fn gray(t: u8) -> RgbaImage {
        RgbaImage::from_pixel(144, 96, Rgba([t, t, t, 255]))
    }

    #[test]
    fn dots_follow_tone_and_have_antialiased_edges() {
        let mut s = Settings::default();
        s.set(Angle, 0);
        for mode in [0, 1] {
            s.set(Mode, mode);
            let light = render(&gray(200), &s, 1);
            let dark = render(&gray(60), &s, 1);
            let sum = |img: &RgbaImage| img.pixels().map(|p| p[0] as u64).sum::<u64>();
            assert!(sum(&light) > sum(&dark));
            assert!(dark.pixels().any(|p| p[0] > 0 && p[0] < 255));
            assert!(dark.rows().any(|row| row
                .map(|p| p[0])
                .collect::<Vec<_>>()
                .windows(4)
                .any(|w| w == [0; 4])));
            assert_eq!(render(&gray(255), &s, 1), gray(255));
            let hi = render(&gray(60), &s, 2);
            assert_eq!(hi.dimensions(), (288, 192));
            assert_ne!(
                hi,
                imageops::resize(&dark, 288, 192, imageops::FilterType::Nearest)
            );
            assert!(sum(&hi).abs_diff(sum(&dark) * 4) < 144 * 96 * 4 * 5);
        }
    }
    #[test]
    fn lattice_centers_and_rotation() {
        let mut s = Settings::default();
        s.set(Angle, 0);
        let a = render(&gray(150), &s, 1);
        for x in (0..144).step_by(12) {
            assert_eq!(a.get_pixel(x, 48)[0], 0);
            assert_eq!(a.get_pixel(x + 6, 48)[0], 255);
        }
        s.set(Angle, 31);
        assert_ne!(a, render(&gray(150), &s, 1));
        s.set(Mode, 1);
        let b = render(&gray(150), &s, 1);
        s.set(Seed, 42);
        assert_ne!(b, render(&gray(150), &s, 1));
    }
    #[test]
    fn methods_are_distinct_repeatable_and_keep_alpha() {
        let src = RgbaImage::from_fn(97, 53, |x, y| {
            Rgba([(x * 2) as u8, (y * 4) as u8, 137, (x + y) as u8])
        });
        let mut s = Settings::default();
        let mut seen = vec![];
        for i in 0..crate::settings::METHODS.len() {
            s.set(Mode, i as i32);
            let image = render(&src, &s, 1);
            assert!(!seen.contains(&image));
            assert_eq!(image, render(&src, &s, 1));
            assert!(image.pixels().zip(src.pixels()).all(|(a, b)| a[3] == b[3]));
            seen.push(image);
        }
        s.set(Mode, 9); // Continuous with Source RGB is the identity.
        s.set(Palette, 1);
        assert_eq!(src, render(&src, &s, 1));
    }
    #[test]
    fn bayer_is_a_permutation_and_diffusion_carries_error() {
        for order in 1..=3 {
            let n = 1 << order;
            let mut seen = vec![false; (n * n) as usize];
            for y in 0..n {
                for x in 0..n {
                    seen[(bayer(x, y, order) * (n * n) as f32) as usize] = true;
                }
            }
            assert!(seen.iter().all(|v| *v));
        }
        let mut s = Settings::default();
        for i in 4..=6 {
            s.set(Mode, i);
            let mut data = vec![128; 100];
            diffuse(&mut data, 10, &s);
            assert_eq!(data[0], 255);
            assert_eq!(data[1], 0);
            assert!(data.iter().all(|v| matches!(v, 0 | 255)));
        }
    }
    #[test]
    fn presets_and_transparent_paper() {
        let mut s = Settings::default();
        for id in 0..=10 {
            s.set(Palette, id);
            let _ = s.palette();
        }
        for id in 0..=3 {
            s.set(Look, id);
            for ch in 0..4 {
                let _ = s.curve(ch);
            }
        }
        s.set(Cutout, 1);
        let canvas = render(&gray(255), &s, 1);
        assert!(canvas.pixels().all(|p| p[3] == 0));
        assert!(s.valid());
    }
}
#[cfg(test)]
mod screens {
    use super::*;
    use image::Rgba;
    fn sample() -> RgbaImage {
        RgbaImage::from_fn(175, 120, |x, _| {
            let g = (x + 42) as u8;
            Rgba([g, g, g, 255])
        })
    }
    #[test]
    fn antialiasing_mixes_only_local_ink_and_paper() {
        let src = sample();
        for mode in 0..3 {
            let mut s = Settings::default();
            s.set(Mode, mode);
            let mask = render(&src, &s, 1);
            for id in [7, 8, 9, 10] {
                s.set(Palette, id);
                let palette = s.palette();
                let result = render(&src, &s, 1);
                for (pixel, c) in result.pixels().zip(mask.pixels()) {
                    let t = c[0] as u32;
                    for k in 0..3 {
                        let expected =
                            (palette[0][k] as u32 * (255 - t) + palette[255][k] as u32 * t + 127)
                                / 255;
                        assert_eq!(pixel[k] as u32, expected);
                    }
                }
                s.set(Blend, 100);
                assert!(render(&src, &s, 1)
                    .pixels()
                    .zip(src.pixels())
                    .all(|(out, src)| out.0[..3] == palette[src[0] as usize]));
                s.set(Blend, 0);
            }
        }
    }
    #[test]
    fn size_changes_coverage_and_rgb_angles_are_independent() {
        let src = sample();
        let mut s = Settings::default();
        s.set(Size, 35);
        let small = render(&src, &s, 1);
        s.set(Size, 145);
        let large = render(&src, &s, 1);
        assert!(
            large.pixels().filter(|p| p[0] < 128).count()
                > 3 * small.pixels().filter(|p| p[0] < 128).count()
        );
        s.set(Palette, 1);
        for (i, c) in [RedAngle, GreenAngle, BlueAngle].iter().enumerate() {
            let a = render(&src, &s, 1);
            s.set(*c, -27);
            let b = render(&src, &s, 1);
            assert_ne!(a, b);
            for k in 0..3 {
                if k != i {
                    assert!(a.pixels().zip(b.pixels()).all(|(p, q)| p[k] == q[k]));
                }
            }
        }
    }
    #[test]
    fn line_transition_does_not_blur_the_output() {
        let src = RgbaImage::from_fn(128, 64, |x, _| {
            if x < 64 {
                Rgba([0, 0, 0, 255])
            } else {
                Rgba([255; 4])
            }
        });
        let mut s = Settings::default();
        s.set(Mode, 2);
        s.set(Angle, 0);
        s.set(Softness, 100);
        let out = render(&src, &s, 1);
        let sum = |x| (0..64).map(|y| out.get_pixel(x, y)[0] as u32).sum::<u32>();
        assert!(sum(50) < sum(62) && sum(62) < sum(66) && sum(66) < sum(80));
        assert!(out.pixels().any(|p| p[0] == 0) && out.pixels().any(|p| p[0] == 255));
    }
}
#[cfg(test)]
mod indexed_tests {
    use super::*;
    #[test]
    fn custom_palette_is_discrete_for_every_effect() {
        let src = RgbaImage::from_fn(256, 64, |x, _| {
            image::Rgba([x as u8, x as u8, x as u8, 255])
        });
        let mut s = Settings::default();
        s.set(Palette, 10);
        s.set(Edges, 0);
        for bits in 1..=4 {
            s.set(Bits, bits);
            for j in 0..s.get(Levels) {
                s.set(Slot, j);
                s.set(Hue, (j * 31) % 360);
                s.set(Sat, 90);
                s.set(Value, 100);
            }
            let slots = s
                .swatches
                .iter()
                .map(|c| crate::settings::rgb(c.hsb))
                .collect::<Vec<_>>();
            assert_eq!(slots.len(), 1 << bits);
            for method in 0..=10 {
                s.set(Mode, method);
                let image = render(&src, &s, 1);
                assert!(image
                    .pixels()
                    .all(|p| slots.iter().any(|col| p.0[..3] == *col)));
                if method == 9 {
                    for slot in &slots {
                        assert!(image.pixels().any(|p| p.0[..3] == *slot));
                    }
                }
            }
        }
    }
}
