use crate::{
    engine::render,
    media::{self, Stream, Video},
    settings::Settings,
    window::prepare_pixels,
};
use anyhow::{bail, Context, Result};
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use image::{Rgba, RgbaImage};
use std::{
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct Media {
    pub path: Option<PathBuf>,
    pub video: Option<Video>,
    pub raw: Arc<RgbaImage>,
}
impl Media {
    pub fn name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Clipboard".into())
    }
    fn open(path: PathBuf) -> Result<(Self, Option<Stream>)> {
        let path = path.canonicalize().context("Cannot find file")?;
        let (raw, video, rx) = if media::VIDEOS.contains(&media::extension(&path).as_str()) {
            let v = Video::probe(&path)?;
            let stream = media::preview(&v, 0);
            let raw = stream.recv()??;
            (raw, Some(v), Some(stream))
        } else {
            let (w, h) = image::image_dimensions(&path)?;
            media::check_size(w, h, 1)?;
            (image::open(&path)?.into_rgba8(), None, None)
        };
        Ok((
            Self {
                path: Some(path),
                video,
                raw: Arc::new(raw),
            },
            rx,
        ))
    }
}

pub enum Request {
    Open(PathBuf),
    Paste,
    Edit(Settings, bool),

    Play,
    Seek(f64),
    Step(i64),
    Jump(u64),
    Rate(f64),
    Home,
    Snapshot,
    Quit,
}
pub enum Notice {
    Loaded(Media),
    Snapshot(Media),
    Status(u64, bool, f32),
    Error(String),
    Quit,
}

// The timeline advances against a monotonic deadline. If rendering is late,
// discard obsolete decoded frames *before* applying the effect. Export never
// uses this clock and processes every frame in sequence.
struct Timeline {
    anchor: Instant,
    base: u64,
    current: u64,
    playing: bool,
    rate: f64,
}
impl Timeline {
    fn new(playing: bool) -> Self {
        Self {
            anchor: Instant::now(),
            base: 0,
            current: 0,
            playing,
            rate: 1.,
        }
    }
    fn sync(&mut self) {
        self.anchor = Instant::now();
        self.base = self.current;
    }
    fn due(&self, fps: f64) -> u64 {
        self.base + (self.anchor.elapsed().as_secs_f64() * fps * self.rate).floor() as u64
    }
    fn wait(&self, fps: f64) -> Duration {
        Duration::from_secs_f64((self.current - self.base + 1) as f64 / (fps * self.rate))
            .saturating_sub(self.anchor.elapsed())
    }
}
// Keep a short, memory-bounded history of the undithered frames. Walking
// backward doesn't restart FFmpeg on every key, and edits still work when paused.
#[derive(Default)]
struct History {
    frames: std::collections::VecDeque<Arc<RgbaImage>>,
    cursor: usize,
}
impl History {
    fn capacity(img: &RgbaImage) -> usize {
        (64 * 1024 * 1024 / img.as_raw().len()).clamp(2, 32)
    }
    fn reset(&mut self, img: Arc<RgbaImage>) {
        self.frames.clear();
        self.frames.push_back(img);
        self.cursor = 0;
    }
    fn push(&mut self, img: RgbaImage) -> Arc<RgbaImage> {
        let cap = Self::capacity(&img);
        if self.frames.len() >= cap {
            self.frames.pop_front();
        }
        let img = Arc::new(img);
        self.frames.push_back(img.clone());
        self.cursor = self.frames.len() - 1;
        img
    }
    fn forward(&mut self) -> Option<Arc<RgbaImage>> {
        let result = self.frames.get(self.cursor + 1)?.clone();
        self.cursor += 1;
        Some(result)
    }
    fn reposition(
        &mut self,
        media: &mut Media,
        stream: &mut Option<Stream>,
        current: u64,
        target: u64,
    ) -> Result<()> {
        let offset = target as i64 - current as i64;
        let index = self.cursor as i64 + offset;
        if index >= 0 && (index as usize) < self.frames.len() {
            self.cursor = index as usize;
            media.raw = self.frames[self.cursor].clone();
        } else if (1..=10).contains(&offset) && stream.is_some() {
            for _ in 0..offset {
                media.raw = if let Some(img) = self.forward() {
                    img
                } else {
                    self.push(stream.as_ref().unwrap().recv()??)
                };
            }
        } else {
            let v = media.video.as_ref().context("Missing video")?;
            let before = if (-10..0).contains(&offset) {
                Self::capacity(&media.raw).saturating_sub(1).min(10)
            } else {
                0
            };
            let start = target.saturating_sub(before as u64);
            let rx = media::preview(v, start);
            let mut next = Self::default();
            let mut img = next.push(rx.recv()??);
            for _ in start..target {
                img = next.push(rx.recv()??);
            }
            *self = next;
            media.raw = img;
            *stream = Some(rx);
        }
        Ok(())
    }
}
fn run(requests: Receiver<Request>, tx: &Sender<Notice>, frames: &Frames) -> Result<()> {
    let mut media = Media {
        path: Some("Orbit (demo)".into()),
        raw: Arc::new(demo()),
        video: None,
    };
    let mut stream: Option<Stream> = None;
    let mut history = History::default();
    let mut settings = Settings::default();
    let mut original = false;

    let mut clock = Timeline::new(false);
    let mut dirty = true;
    let mut pending = None;
    let mut stamp = Instant::now();
    let mut last_update = Instant::now();
    let mut shown = 0;
    let mut fps = 0.;
    tx.send(Notice::Loaded(media.clone()))?;
    loop {
        let mut notify = false;
        let mut reset_clock = false;
        while let Some(req) = pending.take().or_else(|| requests.try_recv().ok()) {
            match req {
                Request::Quit => return Ok(()),
                Request::Open(_) | Request::Paste => {
                    let load = match req {
                        Request::Open(p) => Media::open(p),
                        _ => clipboard().map(|raw| {
                            (
                                Media {
                                    path: None,
                                    video: None,
                                    raw: Arc::new(raw),
                                },
                                None,
                            )
                        }),
                    };
                    match load {
                        Ok((new, rx)) => {
                            media = new;
                            history.reset(media.raw.clone());
                            stream = rx;

                            original = false;
                            clock = Timeline::new(media.video.is_some());
                            dirty = true;
                            reset_clock = true;
                            shown = 0;
                            fps = 0.;
                            stamp = Instant::now();
                            tx.send(Notice::Loaded(media.clone()))?;
                        }
                        Err(e) => tx.send(Notice::Error(format!("{e:#}")))?,
                    }
                }
                Request::Edit(mut s, bypass) => {
                    if media.video.is_some() {
                        s.set(crate::settings::Control::Cutout, 0);
                    }
                    if s.same_preview(&settings) && original == bypass {
                        continue;
                    }
                    settings = s;
                    original = bypass;
                    dirty = true
                }
                Request::Play => {
                    if stream.is_some() {
                        clock.playing = !clock.playing;
                        clock.sync();
                        notify = true;
                        stamp = Instant::now();
                        shown = 0;
                    }
                }
                Request::Snapshot => {
                    clock.playing = false;
                    notify = true;
                    tx.send(Notice::Snapshot(media.clone()))?
                }
                Request::Rate(rate) => {
                    clock.rate = rate;
                    clock.sync();
                    notify = true;
                    stamp = Instant::now();
                    shown = 0;
                }
                Request::Step(_) | Request::Jump(_) | Request::Seek(_) | Request::Home => {
                    if let Some(m) = &media.video {
                        let current = clock.current % m.frames();
                        let target = match req {
                            Request::Seek(d) => {
                                current.saturating_add_signed((d * m.fps).round() as i64)
                            }
                            Request::Step(delta) => {
                                clock.playing = false;
                                current.saturating_add_signed(delta)
                            }
                            Request::Jump(n) => {
                                clock.playing = false;
                                n
                            }
                            _ => 0,
                        }
                        .min(m.frames() - 1);
                        match history.reposition(&mut media, &mut stream, current, target) {
                            Ok(()) => {
                                clock.current = target;
                                dirty = true;
                                reset_clock = true;
                            }
                            Err(e) => {
                                clock.playing = false;
                                notify = true;
                                tx.send(Notice::Error(format!("{e:#}")))?;
                            }
                        }
                    }
                }
            }
        }
        let mut starving = false;
        if let (Some(v), Some(rx)) = (&media.video, &stream) {
            if clock.playing && !reset_clock {
                let due = clock.due(v.fps);
                while clock.current < due {
                    if let Some(frame) = history.forward() {
                        media.raw = frame;
                        clock.current += 1;
                        dirty = true;
                        continue;
                    }
                    match rx.try_recv() {
                        Ok(Ok(raw)) => {
                            clock.current += 1;
                            media.raw = history.push(raw);
                            dirty = true
                        }
                        Err(TryRecvError::Empty) => {
                            starving = true;
                            break;
                        }
                        other => {
                            clock.playing = false;
                            notify = true;
                            tx.send(Notice::Error(match other {
                                Ok(Err(e)) => format!("{e:#}"),
                                _ => "Video ended".into(),
                            }))?;
                            break;
                        }
                    }
                }
                if due - clock.current > v.fps.ceil() as u64 {
                    clock.sync();
                }
            }
        }
        if dirty {
            let frame = if original {
                media.raw.as_ref().clone()
            } else {
                render(&media.raw, &settings, 1)
            };
            frames.publish(prepare_pixels(frame));
            dirty = false;
            if reset_clock {
                clock.sync();
                notify = true;
            }
            if clock.playing {
                shown += 1;
            }
        }
        if notify || (clock.playing && last_update.elapsed() >= Duration::from_millis(100)) {
            last_update = Instant::now();
            if stamp.elapsed() >= Duration::from_millis(500) {
                fps = shown as f32 / stamp.elapsed().as_secs_f32();
                stamp = Instant::now();
                shown = 0;
            }
            if let Some(m) = &media.video {
                tx.send(Notice::Status(
                    clock.current % m.frames(),
                    clock.playing,
                    fps,
                ))?;
            }
        }
        let mut wait = Duration::from_millis(16);
        if let Some(v) = &media.video {
            if clock.playing {
                wait = if starving {
                    Duration::from_millis(1)
                } else {
                    clock.wait(v.fps).min(wait)
                };
            }
        }
        match requests.recv_timeout(wait) {
            Ok(r) => pending = Some(r),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            _ => {}
        }
    }
    Ok(())
}
// Keep only the most recent completed frame while the UI is resizing or a
// native file dialog is open. Settings and progress travel separately.
#[derive(Clone, Default)]
pub struct Frames(Arc<std::sync::Mutex<Option<RgbaImage>>>);
impl Frames {
    fn publish(&self, frame: RgbaImage) {
        *self.0.lock().unwrap() = Some(frame);
    }
    pub fn take(&self) -> Option<RgbaImage> {
        self.0.lock().unwrap().take()
    }
}
pub fn spawn(rx: Receiver<Request>, tx: Sender<Notice>, frames: Frames) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        if let Err(e) = run(rx, &tx, &frames) {
            let _ = tx.send(Notice::Error(format!("{e:#}")));
        }
        let _ = tx.send(Notice::Quit);
    })
}
fn clipboard() -> Result<RgbaImage> {
    let mut board = arboard::Clipboard::new()?;
    let img = board.get_image().context("Copy an image first")?;
    media::check_size(img.width as u32, img.height as u32, 1)?;
    let Some(frame) =
        RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.into_owned())
    else {
        bail!("Invalid clipboard image")
    };
    Ok(frame)
}

// Built-in study with smooth gradients and hard silhouettes so every
// control works immediately, even on a fresh installation with no media.
pub fn demo() -> RgbaImage {
    RgbaImage::from_fn(1200, 800, |x, y| {
        let (x, y) = (x as f32 / 800., y as f32 / 800.);
        let u = x - 0.73;
        let v = y - 0.456;
        let r = u.hypot(v);
        let mut c = [0.09 + 0.4 * y, 0.05 + 0.54 * y, 0.23 + 0.5 * y];
        let a = u * 0.94 - v * 0.34;
        let b = u * 0.34 + v * 0.94;
        let ring = a.hypot(b * 5.);
        if r < 0.319 {
            let z = (0.319 * 0.319 - r * r).sqrt();
            let light = ((z * 0.53 - u * 0.71 - v * 0.46) / 0.319).max(0.).sqrt();
            let bands = 0.94 + 0.04 * (b * 90.).sin() + 0.02 * (b * 170.).cos();
            c = [
                0.06 + 0.94 * light,
                0.04 + 0.81 * light * bands,
                0.17 + 0.48 * light,
            ];
        }
        if (r > 0.319 || b > 0.)
            && ((0.395..0.53).contains(&ring) || (0.548..0.582).contains(&ring))
        {
            let t = 0.8 + 0.16 * (ring * 120.).cos();
            c = [t, t * 0.93, t];
        }
        if (x - 1.22).hypot(y - 0.155) < 0.064 {
            c = [1., 0.92, 0.74];
        }
        for j in 0..3 {
            let i = j as f32;
            if y > 0.78
                + 0.08 * i
                + 0.055 * (x * 8. + 1.6 * i).sin()
                + 0.043 * (x * 17. - 1.5 * i).cos()
                + 0.012 * (x * 35.).sin()
            {
                let t = 0.48 - 0.19 * i;
                c = [t, t * 0.8, t * 1.34];
            }
        }
        Rgba([
            (c[0] * 255.) as u8,
            (c[1] * 255.) as u8,
            (c[2] * 255.) as u8,
            255,
        ])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::unbounded;
    #[test]
    #[ignore = "requires a local test movie"]
    fn playback() -> Result<()> {
        let (req, inbox) = unbounded();
        let (tx, rx) = unbounded();
        let worker = spawn(inbox, tx, Frames::default());
        let next = || rx.recv_timeout(Duration::from_secs(10));
        let path = std::env::var_os("VD_MOVIE").context("Set VD_MOVIE")?;
        req.send(Request::Open(path.into()))?;
        let mut count = 0;
        let last = loop {
            match next()? {
                Notice::Status(n, true, fps) => {
                    println!("frame {n}  {fps:.2} fps");
                    count += 1;
                    if count == 9 {
                        break n;
                    }
                }
                Notice::Error(e) => bail!("{e}"),
                Notice::Quit => bail!("Closed"),
                _ => {}
            }
        };
        req.send(Request::Play)?;
        req.send(Request::Home)?;
        req.send(Request::Seek(5.))?;
        req.send(Request::Snapshot)?;
        loop {
            match next()? {
                Notice::Snapshot(m) => {
                    assert!(m.video.is_some());
                    break;
                }
                Notice::Error(e) => bail!("{e}"),
                _ => (),
            }
        }
        req.send(Request::Quit)?;
        worker.join().unwrap();
        assert!(last > 0);
        Ok(())
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    #[test]
    #[ignore = "requires a movie with at least 55 frames"]
    fn check_exact_steps() -> Result<()> {
        let path = PathBuf::from(std::env::var_os("VD_MOVIE").context("VD_MOVIE")?);
        let (mut media, mut stream) = Media::open(path)?;
        let mut history = History::default();
        history.reset(media.raw.clone());
        let mut index = 0;
        let mut first = None;
        for target in [10, 20, 30, 40, 41, 42, 52, 42, 41, 40, 30, 20, 10, 41] {
            history.reposition(&mut media, &mut stream, index, target)?;
            index = target;
            if target == 41 {
                if let Some(reference) = &first {
                    assert!(reference == &media.raw, "frame 41 changed after scrubbing");
                } else {
                    first = Some(media.raw.clone());
                }
            }
        }
        Ok(())
    }
}
