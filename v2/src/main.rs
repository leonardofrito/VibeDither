#![cfg_attr(not(test), windows_subsystem = "windows")]

mod ascii;
mod engine;
mod media;
mod player;
mod settings;
mod spline;
mod ui;
mod window;
use anyhow::{ensure, Context, Result};
use settings::{Control::*, Settings};
use std::{path::Path, time::Instant};
fn main() -> Result<()> {
    // The internal VT screen accepts ANSI even without a Windows console.
    std::env::set_var("TERM", "xterm-256color");
    let args: Vec<_> = std::env::args_os().collect();
    match args.get(1).and_then(|p| p.to_str()) {
        Some("--render" | "--benchmark") => batch(&args),
        _ => ui::run(args.get(1).map(std::path::PathBuf::from)),
    }
}
fn batch(args: &[std::ffi::OsString]) -> Result<()> {
    let input = args.get(2).context("Expected input")?;
    let path = Path::new(input);
    let mut s = Settings::default();
    let (video, img) = if input == "@demo" {
        (None, player::demo())
    } else if media::VIDEOS.contains(&media::extension(path).as_str()) {
        let v = media::Video::probe(&path.canonicalize()?)?;
        let img = media::preview(&v, 0).recv()??;
        (Some(v), img)
    } else {
        (None, image::open(path)?.into_rgba8())
    };
    if args[1] == "--benchmark" {
        for (index, method) in settings::METHODS.iter().enumerate() {
            s.set(Mode, index as i32);
            let start = Instant::now();
            for _ in 0..30 {
                std::hint::black_box(engine::render(&img, &s, 1));
            }
            println!(
                "{method:18} {:5.2} ms",
                start.elapsed().as_secs_f64() * 1000. / 30.
            );
        }
        return Ok(());
    }
    let dest = Path::new(args.get(3).context("Expected output")?);
    if let Some(m) = args.get(4) {
        if Path::new(m).is_file() {
            s = Settings::load(&std::fs::read(m)?)?;
            ensure!(s.valid(), "Invalid preset");
        } else {
            s.set(
                Mode,
                settings::METHODS
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(&m.to_string_lossy()))
                    .context("Unknown method")? as i32,
            );
        }
    }
    if video.is_some() {
        s.set(Cutout, 0);
    }
    media::export(&img, video.as_ref(), &s, dest, &media::Progress::default())
}
