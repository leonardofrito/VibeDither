use crate::spline::{interpolate_spline, Point};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

macro_rules! controls {
    ($($id:ident: $name:literal, $min:expr, $max:expr, $default:expr, $unit:literal;)*) => {
        #[derive(Clone,Copy,PartialEq,Debug)]
        pub enum Control { $($id,)* }
        pub const CONTROLS: &[Spec] = &[$(Spec {name:$name,min:$min,max:$max,initial:$default,unit:$unit},)*];
    }
}
pub struct Spec {
    pub name: &'static str,
    pub min: i32,
    pub max: i32,
    pub initial: i32,
    pub unit: &'static str,
}
controls! {
    Mode:"Method",0,9,0,"";
    Pitch:"Spacing",4,60,12,"px";
    Angle:"Angle",-90,90,30,"deg";
    Gain:"Ink gain",-160,160,0,"%";
    Shape:"Shape",0,2,0,"";
    Gap:"Spacing",4,40,7,"px";
    Diameter:"Dot size",2,36,8,"px";
    Density:"Density",10,200,100,"%";
    Jitter:"Scatter",0,100,90,"%";
    Seed:"Seed",0,999,17,"";
    Pixel:"Pixel size",1,24,2,"px";
    Matrix:"Matrix",0,2,1,"";
    Levels:"Levels",2,16,2,"";
    Threshold:"Threshold",1,99,50,"%";
    Strength:"Strength",0,100,100,"%";
    Palette:"Palette",0,10,0,"";
    Invert:"Invert",0,1,0,"";
    Slot:"Color slot",0,15,0,"";
    Bits:"Bit depth",1,4,1,"";
    Hue:"Hue",0,359,0,"deg";
    Sat:"Saturation",0,100,100,"%";
    Value:"Brightness",0,100,100,"%";
    Edges:"Edges",0,1,1,"";
    Look:"Light preset",0,3,0,"";
    Exposure:"Exposure",-40,40,0,"";
    Contrast:"Contrast",0,250,100,"%";
    Bright:"Brightness",-100,100,0,"%";
    Shadows:"Shadows",-100,100,0,"%";
    Highlights:"Highlights",-100,100,0,"%";
    Blacks:"Blacks",-100,100,0,"%";
    Whites:"Whites",-100,100,0,"%";
    Temperature:"Warmth",-100,100,0,"%";
    Tint:"Tint",-100,100,0,"%";
    Saturation:"Saturation",0,250,100,"%";
    Vibrance:"Vibrance",-100,100,0,"%";
    Sharpness:"Sharpness",0,100,0,"%";
    Channel:"Curve",0,3,0,"";
    Node:"Curve point",0,255,0,"";
    Input:"Input",0,255,0,"";
    Output:"Output",0,255,0,"";
    Scale:"Output",0,2,0,"";
    Quality:"JPEG quality",5,100,96,"%";
    Crf:"Video CRF",0,35,16,"";
    Audio:"Audio",0,1,1,"";
    Blend:"Tone mix",0,100,0,"%";
    Cutout:"Clear paper",0,1,0,"";
    Size:"Dot size",10,200,100,"%";
    RedAngle:"Red angle",-90,90,15,"deg";
    GreenAngle:"Green angle",-90,90,45,"deg";
    BlueAngle:"Blue angle",-90,90,30,"deg";
    Softness:"Transition",0,100,55,"%";
    ImageFormat:"Format",0,2,0,"";
    VideoFormat:"Format",0,5,0,"";
    Save:"Save as",0,0,0,"";
}
use Control::*;
pub const METHODS: [&str; 10] = [
    "Halftone",
    "Stippling",
    "Line screen",
    "Bayer",
    "Floyd-Steinberg",
    "Atkinson",
    "Stucki",
    "Random",
    "Threshold",
    "Continuous",
];
pub const PALETTES: [&str; 11] = [
    "Black / white",
    "Source RGB",
    "Phosphor",
    "Newsprint",
    "Orchid",
    "Cyclops",
    "Pale Blue",
    "Purple-Green-Yellow",
    "CMYK",
    "RGB",
    "Custom",
];
pub const LIGHTS: [&str; 4] = ["Neutral", "Dark Contrast", "Exposure", "Hot Test"];
pub const ADJUST: &[Control] = &[
    Look,
    Exposure,
    Contrast,
    Bright,
    Shadows,
    Highlights,
    Blacks,
    Whites,
    Temperature,
    Tint,
    Saturation,
    Vibrance,
    Sharpness,
    Channel,
    Node,
    Input,
    Output,
];

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Settings {
    values: Vec<i32>,
    pub curves: [Vec<[i32; 2]>; 4],
    pub swatches: Vec<Swatch>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            values: CONTROLS.iter().map(|c| c.initial).collect(),
            curves: default_curves(),
            swatches: vec![
                Swatch::from_rgb([15, 10, 43]),
                Swatch::from_rgb([255, 194, 126]),
            ],
        }
    }
}
impl Control {
    pub fn spec(self) -> &'static Spec {
        &CONTROLS[self as usize]
    }
    pub fn options(self) -> Option<&'static [&'static str]> {
        Some(match self {
            Mode => &METHODS,
            Edges => &["Hard", "Smooth"],
            Palette => &PALETTES,
            Look => &LIGHTS,
            Shape => &["Round", "Diamond", "Square"],
            Matrix => &["2 x 2", "4 x 4", "8 x 8"],
            Invert | Audio | Cutout => &["Off", "On"],
            Scale => &["1x", "2x", "4x"],
            ImageFormat => &["PNG", "JPEG", "WebP"],
            VideoFormat => &["MP4", "MOV", "MKV", "PNG frame", "JPEG frame", "WebP frame"],
            Channel => &["Master", "Red", "Green", "Blue"],
            _ => return None,
        })
    }
}
impl Settings {
    pub fn valid(&self) -> bool {
        self.values.len() == CONTROLS.len()
            && self
                .values
                .iter()
                .zip(CONTROLS)
                .all(|(v, c)| (c.min..=c.max).contains(v))
            && self.curves.iter().all(|v| {
                v.len() >= 2
                    && v.iter().flatten().all(|n| (0..=255).contains(n))
                    && v.windows(2).all(|p| p[0][0] < p[1][0])
            })
            && self.swatches.len() == 1 << self.get(Bits)
            && self.swatches.iter().all(Swatch::valid)
            && (self.values[Slot as usize] as usize) < self.swatches.len()
    }
    pub fn get(&self, c: Control) -> i32 {
        match c {
            Levels => 1 << self.get(Bits),
            Hue | Sat | Value => self.swatch().hsb[c as usize - Hue as usize],
            Node => self.values[c as usize].min(self.points().len() as i32 - 1),
            Input | Output => self.points()[self.get(Node) as usize][c as usize - Input as usize],
            _ => self.values[c as usize],
        }
    }
    pub fn pct(&self, c: Control) -> f32 {
        self.get(c) as f32 / 100.
    }
    pub fn set(&mut self, c: Control, value: i32) {
        let v = value.clamp(c.spec().min, c.spec().max);
        match c {
            Hue | Sat | Value => {
                let index = self.get(Slot) as usize;
                self.swatches[index].hsb[c as usize - Hue as usize] = v;
            }
            Bits => self.resize_palette(v),
            Slot => self.values[c as usize] = v.min(self.swatches.len() as i32 - 1),
            Node => self.values[c as usize] = v.rem_euclid(self.points().len() as i32),
            Input | Output => {
                let ch = self.get(Channel) as usize;
                let i = self.get(Node) as usize;
                let pts = &mut self.curves[ch];
                if c == Output {
                    pts[i][1] = v;
                } else {
                    let lo = if i == 0 { 0 } else { pts[i - 1][0] + 1 };
                    let hi = if i + 1 == pts.len() {
                        255
                    } else {
                        pts[i + 1][0] - 1
                    };
                    pts[i][0] = v.clamp(lo, hi);
                }
            }
            _ => self.values[c as usize] = v,
        }
        if c == Look {
            for &field in &ADJUST[1..] {
                self.values[field as usize] = field.spec().initial;
            }
            self.curves = default_curves();
            if v > 0 {
                let light = &PRESETS[v as usize - 1];
                for (field, key) in [
                    (Exposure, "exposure"),
                    (Bright, "brightness"),
                    (Contrast, "contrast"),
                    (Shadows, "shadows"),
                    (Highlights, "highlights"),
                    (Whites, "whites"),
                    (Blacks, "blacks"),
                    (Temperature, "temperature"),
                    (Tint, "tint"),
                    (Saturation, "saturation"),
                    (Sharpness, "sharpness"),
                    (Vibrance, "vibrance"),
                ] {
                    if let Some(num) = light.settings[key].as_f64() {
                        self.set(
                            field,
                            (num * if field == Exposure { 10. } else { 100. }).round() as i32,
                        );
                    }
                }
            }
        }
    }
    pub fn label(&self, c: Control) -> String {
        let n = self.get(c);
        if let Some(opts) = c.options() {
            return opts[n as usize].into();
        }
        match c {
            Bits => return format!("{}b / {}", n, 1 << n),
            Slot => return format!("{} / {}", n + 1, self.swatches.len()),
            Node => return format!("{} / {}", n + 1, self.points().len()),
            _ => (),
        }
        if c == Exposure {
            return format!("{:+.1} EV", n as f32 / 10.);
        }
        format!("{n}{}", c.spec().unit)
    }
    pub fn controls(&self, tab: usize, video: bool) -> Vec<Control> {
        match tab {
            0 => {
                let mut list = vec![Mode];
                list.extend(match self.get(Mode) {
                    0 => vec![Pitch, Angle, Shape, Size, Gain],
                    1 => vec![Gap, Diameter, Density, Jitter, Seed, Gain],
                    2 => vec![Pitch, Angle, Softness, Gain],
                    3 => vec![Pixel, Matrix, Threshold, Strength],
                    4..=6 => vec![Pixel, Threshold, Strength],
                    7 => vec![Pixel, Threshold, Strength, Seed],
                    8 => vec![Pixel, Threshold],
                    _ => vec![],
                });
                if self.get(Palette) == 1 {
                    if let Some(at) = list.iter().position(|&c| c == Angle) {
                        list.splice(at..at + 1, [RedAngle, GreenAngle, BlueAngle]);
                    }
                }
                list.extend([Palette, Invert]);
                if self.get(Palette) == 10
                    || (self.get(Palette) != 1 && self.get(Mode) < 9)
                    || (3..=8).contains(&self.get(Mode))
                {
                    list.push(Bits);
                }
                if self.get(Mode) != 9 {
                    list.push(Blend);
                }
                list
            }
            1 => ADJUST.to_vec(),
            2 => {
                let mut list = vec![Palette, Invert];
                if self.get(Palette) == 10
                    || (self.get(Palette) != 1 && self.get(Mode) < 9)
                    || (3..=8).contains(&self.get(Mode))
                {
                    list.push(Bits);
                }
                if self.get(Palette) != 1 && self.get(Mode) < 3 {
                    list.push(Edges);
                }
                if self.get(Palette) >= 5 && self.get(Mode) != 9 {
                    list.push(Blend);
                }
                if self.get(Palette) != 1 && !video {
                    list.push(Cutout);
                }
                if self.get(Palette) == 10 {
                    list.extend([Slot, Hue, Sat, Value]);
                }
                list
            }
            _ => {
                let mut list = vec![if video { VideoFormat } else { ImageFormat }, Scale];
                match self.extension(video) {
                    "mp4" | "mov" | "mkv" => list.extend([Crf, Audio]),
                    "jpg" => list.push(Quality),
                    _ => (),
                }
                list.push(Save);
                list
            }
        }
    }
    pub fn extension(&self, video: bool) -> &'static str {
        if video {
            ["mp4", "mov", "mkv", "png", "jpg", "webp"][self.get(VideoFormat) as usize]
        } else {
            ["png", "jpg", "webp"][self.get(ImageFormat) as usize]
        }
    }
    pub fn curve(&self, ch: usize) -> [u8; 256] {
        let mut lut = if self.get(Look) > 0 {
            interpolate_spline(&PRESETS[self.get(Look) as usize - 1].curve_points[ch])
        } else {
            std::array::from_fn(|i| i as u8)
        };
        if self.curves[ch] != BASE_CURVE {
            let edits = interpolate_spline(
                &self.curves[ch]
                    .iter()
                    .map(|[x, y]| Point {
                        x: *x as f32 / 255.,
                        y: *y as f32 / 255.,
                    })
                    .collect::<Vec<_>>(),
            );
            lut.iter_mut().for_each(|v| *v = edits[*v as usize]);
        }
        lut
    }
    pub fn neutral(&self) -> bool {
        self.curves.iter().all(|p| p == &BASE_CURVE)
            && ADJUST[..13]
                .iter()
                .all(|&c| self.get(c) == c.spec().initial)
    }
    pub fn palette(&self) -> [[u8; 3]; 256] {
        let pair = match self.get(Palette) {
            2 => [[0, 10, 9], [112, 255, 143]],
            3 => [[32, 28, 29], [252, 232, 187]],
            4 => [[34, 14, 75], [254, 153, 209]],

            _ => [[0; 3], [255; 3]],
        };
        let id = self.get(Palette);
        std::array::from_fn(|i| {
            let n = self.get(Levels) as usize;
            let index = (i * (n - 1) + 127) / 255;
            if id == 10 {
                return rgb(self.swatches[index].hsb);
            }
            let t = if self.get(Mode) == 9 {
                i as f32 / 255.
            } else {
                index as f32 / (n - 1) as f32
            };
            let (a, b, t) = if (5..=9).contains(&id) {
                let stops = &GRADIENTS[id as usize - 5].stops;
                let p = stops.windows(2).find(|p| p[1].pos >= t).unwrap();
                let rgb = |s: &Stop| [s.color[0], s.color[1], s.color[2]];
                (
                    rgb(&p[0]),
                    rgb(&p[1]),
                    (t - p[0].pos) / (p[1].pos - p[0].pos),
                )
            } else {
                (pair[0], pair[1], t)
            };
            std::array::from_fn(|k| (a[k] as f32 * (1. - t) + b[k] as f32 * t).round() as u8)
        })
    }
}

#[derive(Deserialize)]
struct Light {
    settings: serde_json::Value,
    curve_points: [Vec<Point>; 4],
}
#[derive(Deserialize)]
struct Stop {
    pos: f32,
    color: [u8; 4],
}
#[derive(Deserialize)]
struct Gradient {
    stops: Vec<Stop>,
}
macro_rules! preset {
    ($file:literal) => {
        include_str!(concat!("../../presets/", $file, ".json"))
    };
}
static PRESETS: LazyLock<[Light; 3]> = LazyLock::new(|| {
    [
        preset!("adjust/Dark Contrast"),
        preset!("adjust/Exposure"),
        preset!("adjust/Hot Test"),
    ]
    .map(|s| serde_json::from_str(s).unwrap())
});
static GRADIENTS: LazyLock<[Gradient; 5]> = LazyLock::new(|| {
    [
        preset!("gradients/Cyclops"),
        preset!("gradients/Pale Blue"),
        preset!("gradients/Purple-Green-Yellow"),
        preset!("gradients/CMYK"),
        preset!("gradients/RGB"),
    ]
    .map(|s| serde_json::from_str(s).unwrap())
});
const BASE_CURVE: [[i32; 2]; 5] = [[0, 0], [64, 64], [128, 128], [192, 192], [255, 255]];
fn default_curves() -> [Vec<[i32; 2]>; 4] {
    std::array::from_fn(|_| BASE_CURVE.to_vec())
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct Swatch {
    pub hsb: [i32; 3],
}
pub fn rgb([h, s, b]: [i32; 3]) -> [u8; 3] {
    let (h, s, b) = (h as f32 / 60., s as f32 / 100., b as f32 / 100.);
    [5., 3., 1.].map(|offset| {
        let k = (h + offset) % 6.;
        (255. * b * (1. - s * k.min(4. - k).clamp(0., 1.))).round() as u8
    })
}
impl Swatch {
    fn valid(&self) -> bool {
        (0..360).contains(&self.hsb[0]) && self.hsb[1..].iter().all(|v| (0..=100).contains(v))
    }
    fn from_rgb(color: [u8; 3]) -> Self {
        let [r, g, b] = color.map(|v| v as f32 / 255.);
        let max = r.max(g).max(b);
        let delta = max - r.min(g).min(b);
        let h = if delta == 0. {
            0.
        } else if max == r {
            (g - b) / delta
        } else if max == g {
            2. + (b - r) / delta
        } else {
            4. + (r - g) / delta
        };
        let sat = if max == 0. { 0. } else { delta / max };
        Self {
            hsb: [
                ((h * 60.).round() as i32).rem_euclid(360),
                (sat * 100.).round() as i32,
                (max * 100.).round() as i32,
            ],
        }
    }
}
impl Settings {
    pub fn load(bytes: &[u8]) -> anyhow::Result<Self> {
        let data: serde_json::Value = serde_json::from_slice(bytes)?;
        let s = if data.get("swatches").is_some() {
            serde_json::from_value::<Self>(data)?
        } else if let Some(stops) = data["stops"].as_array() {
            // Convert a 2.1 positional gradient to fixed, ordered palette slots.
            let values: Vec<i32> = serde_json::from_value(data["values"].clone())?;
            anyhow::ensure!(
                values.len() == CONTROLS.len() && stops.len() >= 2,
                "Invalid 2.1 look"
            );
            let mut result = Self {
                values,
                curves: serde_json::from_value(data["curves"].clone())?,
                ..Self::default()
            };
            let mut colors: Vec<Swatch> = serde_json::from_value(data["stops"].clone())?;
            anyhow::ensure!(colors.iter().all(Swatch::valid), "Invalid color");
            let count = if result.get(Palette) == 10 {
                colors.len()
            } else {
                result.values[Levels as usize].clamp(2, 16) as usize
            };
            let bits = count.min(16).next_power_of_two().ilog2() as i32;
            result.values[Bits as usize] = bits;
            result.values[Edges as usize] = 1;
            resize_swatches(&mut colors, 1 << bits);
            result.swatches = colors;
            result.set(Slot, result.get(Slot));
            result
        } else {
            // 2.0 stored two RGB endpoints and three Y values per channel.
            let values: Vec<i32> = serde_json::from_value(data["values"].clone())?;
            let curves: [[i32; 3]; 4] = serde_json::from_value(data["curves"].clone())?;
            anyhow::ensure!(values.len() == Cutout as usize + 1, "Unsupported look");
            let mut result = Self::default();
            for (i, &value) in values.iter().enumerate() {
                if !(Slot as usize..=Edges as usize).contains(&i)
                    && !(Node as usize..=Output as usize).contains(&i)
                {
                    result.values[i] = value;
                }
            }
            for i in 0..2 {
                result.swatches[i] = Swatch::from_rgb(std::array::from_fn(|k| {
                    values[Slot as usize + i * 3 + k] as u8
                }));
            }
            for (channel, points) in curves.iter().enumerate() {
                for (i, v) in points.iter().enumerate() {
                    result.curves[channel][i + 1][1] = *v;
                }
            }
            result
        };
        anyhow::ensure!(s.valid(), "Invalid look");
        Ok(s)
    }
    pub fn points(&self) -> &[[i32; 2]] {
        &self.curves[self.get(Channel) as usize]
    }
    pub fn swatch(&self) -> &Swatch {
        &self.swatches[self.get(Slot) as usize]
    }
    fn resize_palette(&mut self, bits: i32) {
        let old = self.swatches.len();
        let n = 1usize << bits;
        if old == n {
            return;
        }
        let selected = self.get(Slot) as usize;
        resize_swatches(&mut self.swatches, n);
        self.values[Bits as usize] = bits;
        self.set(
            Slot,
            ((selected * (n - 1) + (old - 1) / 2) / (old - 1)) as i32,
        );
    }
    pub fn curve_point(&mut self, at: Option<[i32; 2]>, remove: bool) {
        let ch = self.get(Channel) as usize;
        let i = self.get(Node) as usize;
        let pts = &mut self.curves[ch];
        if remove {
            if pts.len() > 2 {
                pts.remove(i);
                self.set(Node, i.saturating_sub(1) as i32);
            }
            return;
        }
        let p = at.unwrap_or_else(|| {
            let a = pts.windows(2).max_by_key(|p| p[1][0] - p[0][0]).unwrap();
            std::array::from_fn(|k| (a[0][k] + a[1][k]) / 2)
        });
        let idx = pts.partition_point(|v| v[0] < p[0]);
        if idx < pts.len() && pts[idx][0] == p[0] {
            pts[idx] = p;
        } else {
            pts.insert(idx, p);
        }
        self.set(Node, idx as i32);
    }
}

// When expanding, keep hand-picked colors exact and interpolate only vacant
// slots. Reducing to the previous depth picks the original slots back up.
fn resize_swatches(colors: &mut Vec<Swatch>, n: usize) {
    let m = colors.len();
    if m == n {
        return;
    }
    let mut next: Vec<_> = (0..n)
        .map(|i| {
            let x = i * (m - 1);
            if m > n {
                return colors[(x + (n - 1) / 2) / (n - 1)].clone();
            }
            let index = x / (n - 1);
            let a = rgb(colors[index].hsb);
            let b = rgb(colors[(index + 1).min(m - 1)].hsb);
            let t = (x % (n - 1)) as f32 / (n - 1) as f32;
            Swatch::from_rgb(std::array::from_fn(|k| {
                (a[k] as f32 * (1. - t) + b[k] as f32 * t).round() as u8
            }))
        })
        .collect();
    if m < n {
        for (i, color) in colors.iter().enumerate() {
            next[(i * (n - 1) + (m - 1) / 2) / (m - 1)] = color.clone();
        }
    }
    *colors = next;
}
