use crate::{
    engine::render,
    settings::{Control::*, Settings},
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use crossbeam_channel::{bounded, Receiver};
use image::{DynamicImage, ImageOutputFormat, RgbaImage};
use std::os::windows::process::CommandExt;
use std::{
    fs,
    io::{BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        Arc,
    },
    thread,
};

pub const IMAGES: &[&str] = &["jpg", "jpeg", "png", "bmp", "tif", "tiff", "webp", "gif"];
pub const VIDEOS: &[&str] = &["mp4", "mov", "mkv", "avi", "webm", "m4v", "mts"];
pub fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}

fn tool(name: &str) -> Command {
    let bin = format!("{name}.exe");
    let local = std::env::current_exe()
        .unwrap_or_default()
        .with_file_name(&bin);
    let installed = Path::new(r"C:\ffmpeg\bin").join(&bin);
    let exe = if local.is_file() {
        local
    } else if installed.is_file() {
        installed
    } else {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|d| d.join(&bin))
            .find(|p| p.is_file())
            .unwrap_or_else(|| bin.into())
    };
    let mut cmd = Command::new(exe);
    cmd.creation_flags(0x08000000)
        .args(["-v", "error"])
        .stdin(Stdio::null());
    cmd
}
#[derive(Debug, Clone)]
pub struct Video {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub rate: String,
    pub fps: f64,
    pub duration: f64,
    pub audio: bool,
}
impl Video {
    pub fn probe(path: &Path) -> Result<Self> {
        let out = tool("ffprobe")
            .args(["-of", "json", "-show_streams", "-show_format", "-i"])
            .arg(path)
            .output()
            .context("Need ffprobe.exe for video")?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let meta: serde_json::Value = serde_json::from_slice(&out.stdout)?;
        let streams = meta["streams"].as_array().context("No video streams")?;
        let v = streams
            .iter()
            .find(|v| v["codec_type"] == "video" && v["disposition"]["attached_pic"] != 1)
            .context("No movie track")?;
        let mut width = v["width"].as_u64().unwrap_or_default() as u32;
        let mut height = v["height"].as_u64().unwrap_or_default() as u32;
        if v["side_data_list"].as_array().is_some_and(|list| {
            list.iter()
                .any(|d| d["rotation"].as_i64().unwrap_or(0) % 180 != 0)
        }) {
            std::mem::swap(&mut width, &mut height);
        }
        check_size(width, height, 1)?;
        let (rate, fps) = ["avg_frame_rate", "r_frame_rate"]
            .iter()
            .find_map(|key| {
                let rate = v[key].as_str()?;
                let (n, d) = rate.split_once('/')?;
                let f = n.parse::<u32>().ok()? as f64 / d.parse::<u32>().ok()? as f64;
                (f > 0. && f <= 480.).then(|| (rate.to_owned(), f))
            })
            .context("Unsupported frame rate")?;
        let duration = [&v["duration"], &meta["format"]["duration"]]
            .iter()
            .find_map(|val| {
                val.as_str()?
                    .parse::<f64>()
                    .ok()
                    .filter(|t| t.is_finite() && *t > 0.)
            })
            .context("Missing video length")?;
        let audio = streams.iter().any(|s| s["codec_type"] == "audio");
        Ok(Self {
            width,
            height,
            path: path.to_owned(),
            rate,
            fps,
            duration,
            audio,
        })
    }
    pub fn frames(&self) -> u64 {
        (self.fps * self.duration).round().max(1.) as u64
    }
}
pub fn check_size(w: u32, h: u32, scale: u32) -> Result<()> {
    ensure!(
        w > 0
            && h > 0
            && w <= 65536
            && h <= 65536
            && w as u64 * h as u64 * (scale as u64).pow(2) <= 100_000_000,
        "Output must be between 1 pixel and 100 megapixels"
    );
    Ok(())
}

// Pipe lifetimes include error and cancellation paths. Never leave a decoder
// writing to an abandoned queue, or report success before the encoder exits.
struct Process {
    child: Child,
    errors: Option<thread::JoinHandle<String>>,
}
impl Process {
    fn start(cmd: &mut Command) -> Result<Self> {
        let mut child = cmd
            .stderr(Stdio::piped())
            .spawn()
            .context("Cannot start ffmpeg.exe")?;
        let mut err = child.stderr.take().unwrap();
        let errors = thread::spawn(move || {
            let mut v = vec![];
            let _ = err.by_ref().take(8192).read_to_end(&mut v);
            let _ = std::io::copy(&mut err, &mut std::io::sink());
            String::from_utf8_lossy(&v).trim().to_owned()
        });
        Ok(Self {
            child,
            errors: Some(errors),
        })
    }
    fn finish(&mut self) -> Result<()> {
        let status = self.child.wait()?;
        let err = self.errors.take().unwrap().join().unwrap_or_default();
        ensure!(status.success(), "FFmpeg {status} {err}");
        Ok(())
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if self.errors.is_some() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
struct Decoder {
    process: Process,
    pipe: ChildStdout,
    w: u32,
    h: u32,
}
impl Decoder {
    fn new(m: &Video, start: u64, looped: bool) -> Result<Self> {
        let mut cmd = tool("ffmpeg");
        cmd.args(["-nostdin", "-xerror"]);
        if looped {
            cmd.args(["-stream_loop", "-1"]);
        }
        if start > 0 {
            cmd.args(["-ss", &format!("{:.9}", start as f64 / m.fps)]);
        }
        cmd.arg("-i")
            .arg(&m.path)
            .args([
                "-map",
                "0:V:0",
                "-an",
                "-sn",
                "-vf",
                &format!("fps={},scale={}:{}", m.rate, m.width, m.height),
                "-pix_fmt",
                "rgba",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdout(Stdio::piped());
        let mut process = Process::start(&mut cmd)?;
        let pipe = process.child.stdout.take().unwrap();
        Ok(Self {
            process,
            pipe,
            w: m.width,
            h: m.height,
        })
    }
    fn read(&mut self) -> Result<Option<RgbaImage>> {
        let mut frame = RgbaImage::new(self.w, self.h);
        let n = self.pipe.read(&mut frame)?;
        if n == 0 {
            self.process.finish()?;
            return Ok(None);
        }
        self.pipe
            .read_exact(&mut frame.as_mut()[n..])
            .context("Incomplete video frame")?;
        Ok(Some(frame))
    }
}
pub type Stream = Receiver<Result<RgbaImage>>;
pub fn preview(m: &Video, start: u64) -> Stream {
    let m = m.clone();
    let (tx, rx) = bounded(3);
    thread::spawn(move || {
        let read = || -> Result<()> {
            let mut decoder = Decoder::new(&m, start, true)?;
            while let Some(frame) = decoder.read()? {
                if tx.send(Ok(frame)).is_err() {
                    return Ok(());
                }
            }
            bail!("Playback stopped unexpectedly")
        };
        if let Err(e) = read() {
            let _ = tx.send(Err(e));
        }
    });
    rx
}

#[derive(Clone, Default)]
pub struct Progress {
    pub cancelled: Arc<AtomicBool>,
    pub frames: Arc<AtomicU64>,
}
impl Progress {
    pub fn check(&self) -> Result<()> {
        ensure!(!self.cancelled.load(Relaxed), "Export cancelled");
        Ok(())
    }
}
// Crop after rendering so dots, glyphs and diffusion match the preview exactly.
fn output(src: &RgbaImage, s: &Settings, scale: u32) -> RgbaImage {
    let frame = render(src, s, scale);
    if s.get(Crop) == 0 {
        return frame;
    }
    let [x, y, w, h] = s.crop(src.width(), src.height()).map(|n| n * scale);
    image::imageops::crop_imm(&frame, x, y, w, h).to_image()
}
fn movie(m: &Video, path: &Path, s: &Settings, scale: u32, progress: &Progress) -> Result<()> {
    let mut decoder = Decoder::new(m, 0, false)?;
    let gif = extension(path) == "gif";
    let [_, _, width, height] = s.crop(m.width, m.height);
    let rate = if gif {
        m.fps.min(s.get(GifRate) as f64)
    } else {
        m.fps
    };
    let input_rate = if rate < m.fps {
        rate.to_string()
    } else {
        m.rate.clone()
    };
    let mut cmd = tool("ffmpeg");
    cmd.args([
        "-nostdin",
        "-f",
        "rawvideo",
        "-pixel_format",
        "rgba",
        "-video_size",
        &format!("{}x{}", width * scale, height * scale),
        "-framerate",
        &input_rate,
        "-i",
        "pipe:0",
    ]);
    if !gif && m.audio && s.get(Audio) > 0 {
        cmd.arg("-i").arg(&m.path).args([
            "-map",
            "0:v:0",
            "-map",
            "1:a:0?",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-af",
            "apad",
            "-shortest",
        ]);
    } else {
        cmd.args(["-map", "0:v:0", "-an"]);
    }
    if extension(path) == "mp4" {
        cmd.args(["-movflags", "+faststart"]);
    }
    if gif {
        // One palette at a time bounds memory even on long clips. Preserve the
        // selected pattern instead of adding a second layer of GIF dithering.
        cmd.args(["-vf","split[a][b];[a]palettegen=stats_mode=single:reserve_transparent=0[p];[b][p]paletteuse=new=1:dither=none","-loop","0"]);
    } else {
        cmd.args([
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2,scale=in_range=pc:out_range=tv:out_color_matrix=bt709",
            "-c:v",
            "libx264",
            "-crf",
            &s.get(Crf).to_string(),
            "-preset",
            "fast",
            "-tune",
            "grain",
            "-pix_fmt",
            "yuv420p",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
        ]);
    }
    cmd.arg("-y")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
    let mut enc = Process::start(&mut cmd)?;
    let mut input = enc.child.stdin.take().unwrap();
    let mut written = 0u64;
    while let Some(raw) = decoder.read()? {
        progress.check()?;
        let index = progress.frames.load(Relaxed);
        if rate < m.fps && (index as f64) < (written as f64 * m.fps / rate).round() {
            progress.frames.fetch_add(1, Relaxed);
            continue;
        }
        written += 1;
        if let Err(e) = input.write_all(output(&raw, s, scale).as_raw()) {
            drop(input);
            enc.finish()?;
            return Err(e.into());
        }
        progress.frames.fetch_add(1, Relaxed);
    }
    drop(input);
    enc.finish()?;
    ensure!(progress.frames.load(Relaxed) > 0, "Video was empty");
    Ok(())
}
pub fn export(
    src: &RgbaImage,
    video: Option<&Video>,
    s: &Settings,
    dest: &Path,
    progress: &Progress,
) -> Result<()> {
    let scale = 1 << s.get(Scale);
    check_size(src.width(), src.height(), scale)?;
    let ext = extension(dest);
    ensure!(!dest.exists(), "File exists. Choose another name.");
    let parent = dest.parent().context("Missing output directory")?;
    let temp = parent.join(format!(
        ".vd-{}-{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos(),
        ext
    ));
    fs::File::create_new(&temp)?;
    let write = || -> Result<()> {
        progress.check()?;
        if matches!(ext.as_str(), "mp4" | "mkv" | "mov") || (ext == "gif" && video.is_some()) {
            let m = video.context("Load a video first")?;
            movie(m, &temp, s, scale, progress)?;
        } else {
            let format = match ext.as_str() {
                "png" => ImageOutputFormat::Png,
                "gif" => ImageOutputFormat::Gif,
                "jpg" | "jpeg" => ImageOutputFormat::Jpeg(s.get(Quality) as u8),
                "webp" => ImageOutputFormat::WebP,
                _ => bail!("Use GIF, PNG, JPG, WebP, MP4, MOV or MKV"),
            };
            let mut out = output(src, s, scale);
            if matches!(format, ImageOutputFormat::Jpeg(_)) {
                for p in out.pixels_mut() {
                    let a = p[3] as u16;
                    for v in &mut p.0[..3] {
                        *v = ((*v as u16 * a + 255 * (255 - a)) / 255) as u8;
                    }
                    p[3] = 255;
                }
            }
            let mut file = BufWriter::new(fs::File::create(&temp)?);
            DynamicImage::ImageRgba8(out).write_to(&mut file, format)?;
            file.flush()?;
        }
        progress.check()?;
        // Creating a hard link gives an atomic no-clobber commit on NTFS.
        if fs::hard_link(&temp, dest).is_err() {
            let mut dst = fs::File::create_new(dest)?;
            if let Err(e) = std::io::copy(&mut fs::File::open(&temp)?, &mut dst) {
                drop(dst);
                let _ = fs::remove_file(dest);
                return Err(anyhow!(e));
            }
        }
        Ok(())
    };
    let r = write();
    let _ = fs::remove_file(temp);
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Requires VD_MOVIE and FFmpeg"]
    fn animated_crop() -> Result<()> {
        use image::AnimationDecoder;
        let path =
            PathBuf::from(std::env::var_os("VD_MOVIE").context("Set VD_MOVIE")?).canonicalize()?;
        let movie = Video::probe(&path)?;
        let src = preview(&movie, 0).recv()??;
        let mut s = Settings::default();
        s.set(Mode, 10);
        s.set(Crop, 2);
        s.set(BoxScale, 20);
        s.set(GifRate, 12);
        let [_, _, w, h] = s.crop(movie.width, movie.height);
        let dest = std::env::temp_dir().join(format!("vibe-{}-test.gif", std::process::id()));
        let p = Progress::default();
        export(&src, Some(&movie), &s, &dest, &p)?;
        let gif = image::codecs::gif::GifDecoder::new(fs::File::open(&dest)?)?;
        let mut count = 0;
        let mut ms = 0.;
        for frame in gif.into_frames() {
            let frame = frame?;
            assert_eq!(frame.buffer().dimensions(), (w, h));
            let (n, d) = frame.delay().numer_denom_ms();
            ms += n as f64 / d as f64;
            count += 1;
        }
        fs::remove_file(dest)?;
        assert!(count > 1 && (ms / 1000. - movie.duration).abs() < 0.15);
        Ok(())
    }
    #[test]
    fn crop_is_exact_at_export_scale() {
        let mut s = Settings::default();
        let img = RgbaImage::from_fn(160, 90, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
        s.set(Crop, 2);
        s.set(BoxX, 100);
        s.set(BoxY, -100);
        s.set(BoxScale, 80);
        assert_eq!(s.crop(160, 90), [88, 0, 72, 72]);
        assert_eq!(
            output(&img, &s, 2),
            image::imageops::crop_imm(&render(&img, &s, 2), 176, 0, 144, 144).to_image()
        );
        for id in 0..=8 {
            s.set(Crop, id);
            for &(w, h) in &[(1, 1), (9, 87), (1080, 1920), (1920, 1080)] {
                let [x, y, a, b] = s.crop(w, h);
                assert!(a > 0 && b > 0 && x + a <= w && y + b <= h);
            }
        }
    }
    #[test]
    fn still_exports_are_safe_and_decodable() -> Result<()> {
        let tmp = std::env::temp_dir().join(format!("v2-test-{}", std::process::id()));
        fs::create_dir(&tmp)?;
        let img = RgbaImage::from_pixel(35, 49, image::Rgba([153, 12, 95, 192]));
        let mut s = Settings::default();
        s.set(Scale, 1);
        let progress = Progress::default();
        for ext in ["png", "webp", "jpg", "gif"] {
            let output = tmp.join(format!("art.{ext}"));
            export(&img, None, &s, &output, &progress)?;
            assert_eq!(image::image_dimensions(&output)?, (70, 98));
            let decoded = image::open(&output)?.into_rgba8();
            if ext != "jpg" && ext != "gif" {
                assert_eq!(decoded, render(&img, &s, 2));
            }
            assert!(export(&img, None, &s, &output, &progress).is_err());
            fs::remove_file(output)?;
        }
        progress.cancelled.store(true, Relaxed);
        assert!(export(&img, None, &s, &tmp.join("cancelled.png"), &progress).is_err());
        fs::remove_dir(tmp)?;
        Ok(())
    }
}
