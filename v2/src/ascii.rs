use crate::settings::{Control::*, Settings};
use fontdue::{Font, FontSettings};
use image::RgbaImage;
use rayon::prelude::*;
use std::{cell::RefCell, path::PathBuf, sync::OnceLock};

fn font(index: usize) -> Option<&'static Font> {
    static FONTS: [OnceLock<Option<Font>>; 3] = [const { OnceLock::new() }; 3];
    FONTS[index]
        .get_or_init(|| {
            let root = PathBuf::from(std::env::var_os("WINDIR")?).join("Fonts");
            let bytes =
                std::fs::read(root.join(["consola.ttf", "cour.ttf", "lucon.ttf"][index])).ok()?;
            Font::from_bytes(bytes, FontSettings::default()).ok()
        })
        .as_ref()
}
#[derive(PartialEq)]
struct Key {
    set: String,
    font: usize,
    height: usize,
    auto: bool,
    blank: bool,
}
struct Atlas {
    key: Key,
    width: usize,
    masks: Vec<Vec<u8>>,
    map: [usize; 256],
}
impl Atlas {
    fn new(key: Key) -> Self {
        let face = font(key.font).or_else(|| (0..3).find_map(font));
        let height = key.height;
        let px = height as f32;
        let mut masks = vec![];
        let mut width = height / 2;
        if let Some(f) = face {
            let line = f.horizontal_line_metrics(px).unwrap();
            let em = px * px / (line.ascent - line.descent);
            width = (f.metrics('M', em).advance_width.round() as usize).max(1);
            let baseline = (line.ascent * em / px).round() as i32;
            for ch in key.set.chars() {
                if !f.has_glyph(ch) {
                    continue;
                }
                let (m, bits) = f.rasterize(ch, em);
                let mut tile = vec![0; width * height];
                for (i, &v) in bits.iter().enumerate() {
                    let x = m.xmin + (i % m.width) as i32;
                    let y = baseline - m.ymin - m.height as i32 + (i / m.width) as i32;
                    if (0..width as i32).contains(&x) && (0..height as i32).contains(&y) {
                        tile[y as usize * width + x as usize] = v;
                    }
                }
                if tile.iter().any(|&v| v > 0) {
                    masks.push(tile);
                }
            }
        }
        if masks.is_empty() {
            masks.push(vec![255; width * height]);
        }
        if key.auto {
            masks.sort_by_cached_key(|tile| tile.iter().map(|&v| v as u32).sum::<u32>());
        }
        if key.blank {
            masks.insert(0, vec![0; width * height]);
        }
        // Match normalized ink coverage. Equal steps remain available when
        // the user supplies an explicit character order.
        let coverage: Vec<u64> = masks
            .iter()
            .map(|tile| tile.iter().map(|&v| v as u64).sum())
            .collect();
        let lo = coverage[0];
        let hi = *coverage.last().unwrap();
        let map = std::array::from_fn(|tone| {
            if !key.auto || hi == lo {
                return (tone * (masks.len() - 1) + 127) / 255;
            }
            let target = lo * 255 + (hi - lo) * tone as u64;
            (0..masks.len())
                .min_by_key(|&i| (coverage[i] * 255).abs_diff(target))
                .unwrap()
        });
        Self {
            key,
            width,
            masks,
            map,
        }
    }
}
thread_local! {static CACHE:RefCell<Option<Atlas>>=const{RefCell::new(None)};}

pub fn render(src: &RgbaImage, s: &Settings, scale: u32) -> RgbaImage {
    let key = Key {
        set: s.glyphs().into(),
        font: s.get(Typeface) as usize,
        height: s.get(FontSize) as usize,
        auto: s.get(AutoMap) > 0,
        blank: s.get(Blank) > 0,
    };
    CACHE.with_borrow_mut(|cache| {
        if cache.as_ref().is_none_or(|a| a.key != key) {
            *cache = Some(Atlas::new(key));
        }
        draw(src, s, scale, cache.as_ref().unwrap())
    })
}

fn draw(src: &RgbaImage, s: &Settings, scale: u32, atlas: &Atlas) -> RgbaImage {
    let (w, h) = src.dimensions();
    let mut out = RgbaImage::new(w * scale, h * scale);
    let (w, h, k) = (w as usize, h as usize, scale as usize);
    let (cw, ch) = (atlas.width, atlas.key.height);
    let palette = s.palette();
    let rgb = s.get(Palette) == 1;
    let dark = s.get(Paper) == 0;
    let invert = s.get(Invert) != 0;
    let cut = s.get(Cutout) != 0 && !rgb;
    let hard = s.get(Edges) == 0;
    let stride = w * k * 4;
    let source = src.as_raw();
    out.par_chunks_mut(stride * ch * k)
        .enumerate()
        .for_each(|(row, band)| {
            let y = row * ch;
            let rows = (h - y).min(ch);
            for x in (0..w).step_by(cw) {
                let cols = (w - x).min(cw);
                let mut sum = [0u32; 3];
                let mut weight = 0;
                for r in y..y + rows {
                    let start = (r * w + x) * 4;
                    for p in source[start..start + cols * 4].chunks_exact(4) {
                        let a = p[3] as u32;
                        weight += a;
                        for i in 0..3 {
                            sum[i] += p[i] as u32 * a;
                        }
                    }
                }
                let color = sum.map(|n| (n / weight.max(1)) as u8);
                let tone =
                    (54 * color[0] as usize + 183 * color[1] as usize + 19 * color[2] as usize)
                        / 256;
                let density = if dark { tone } else { 255 - tone };
                let mask = &atlas.masks[atlas.map[density]];
                let idx = |t: usize| if invert { 255 - t } else { t };
                let ink = if rgb {
                    color.map(|v| idx(v as usize) as u8)
                } else {
                    palette[idx(if dark { 128 + tone / 2 } else { tone / 2 })]
                };
                let bg = idx(if dark { 0 } else { 255 });
                let paper = if rgb { [bg as u8; 3] } else { palette[bg] };
                for r in 0..rows * k {
                    let start = r * stride + x * k * 4;
                    for (col, p) in band[start..start + cols * k * 4]
                        .chunks_exact_mut(4)
                        .enumerate()
                    {
                        let mut a = mask[(r / k) * cw + col / k] as u32;
                        if hard {
                            a = if a >= 128 { 255 } else { 0 };
                        }
                        let alpha = source[((y + r / k) * w + x + col / k) * 4 + 3];
                        if cut {
                            p[..3].copy_from_slice(&ink);
                            p[3] = ((alpha as u32 * a + 127) / 255) as u8;
                        } else {
                            for i in 0..3 {
                                p[i] = ((ink[i] as u32 * a + paper[i] as u32 * (255 - a) + 127)
                                    / 255) as u8;
                            }
                            p[3] = alpha;
                        }
                    }
                }
            }
        });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    #[test]
    fn coverage_and_background() {
        for id in 0..3 {
            assert!(font(id).is_some());
            let atlas = Atlas::new(Key {
                set: "@.M".into(),
                font: id,
                height: 20,
                auto: true,
                blank: true,
            });
            assert_eq!(atlas.masks.len(), 4);
            assert!(atlas.map.windows(2).all(|pair| pair[0] <= pair[1]));
            assert_eq!(atlas.map[0], 0);
            assert_eq!(atlas.map[255], 3);
        }
        let mut s = Settings::default();
        s.set(Mode, 10);
        let dark = RgbaImage::from_pixel(37, 35, Rgba([0, 0, 0, 255]));
        assert_eq!(render(&dark, &s, 1), dark);
        s.set(Blank, 0);
        assert_ne!(render(&dark, &s, 1), dark);
        s.set(Blank, 1);
        s.set(Paper, 1);
        assert_ne!(render(&dark, &s, 1), dark);
        s.set(Cutout, 1);
        let light = RgbaImage::from_pixel(37, 35, Rgba([255; 4]));
        assert!(render(&light, &s, 2).pixels().all(|p| p[3] == 0));
    }
}
