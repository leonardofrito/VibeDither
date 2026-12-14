use crate::{
    media::{self, Progress},
    player::{self, Media, Notice, Request},
    settings::{
        Control::{self, *},
        Settings,
    },
    window::{Action, View, Window},
};
use anyhow::{Context, Result};
use crossbeam_channel::{unbounded, Receiver, Sender};
use crossterm::event::{KeyCode::*, KeyEvent, KeyModifiers};
use ratatui::{prelude::*, widgets::Paragraph};
use std::{path::PathBuf, sync::atomic::Ordering::Relaxed, thread, time::Duration};

const GREEN: Color = Color::Rgb(61, 255, 109);
const DARK: Color = Color::Rgb(0, 10, 4);
const DIM: Color = Color::Rgb(89, 172, 113);
const WHITE: Color = Color::Rgb(213, 255, 222);
const AMBER: Color = Color::Rgb(255, 198, 94);
const RATES: [f64; 4] = [0.25, 0.5, 1., 2.];
const TABS: [&str; 4] = ["[D] Dither", "[A] Adjust", "[I] Ink", "[E] Export"];
type Row = Line<'static>;
fn txt(text: impl Into<String>, c: Color) -> Span<'static> {
    Span::styled(text.into(), Style::new().fg(c))
}
fn badge(text: impl Into<String>) -> Span<'static> {
    txt(text, DARK).bg(GREEN).bold()
}
fn clean(t: &str) -> String {
    t.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}
fn tail(t: &str, w: usize) -> String {
    let t = clean(t);
    let n = t.chars().count();
    if n <= w {
        t
    } else {
        format!(
            "...{}",
            t.chars().skip(n - w.saturating_sub(3)).collect::<String>()
        )
    }
}
fn rule(name: &str, w: usize) -> Row {
    let label = format!(" [ {name} ] ");
    let l = w.saturating_sub(label.len()) / 2;
    Row::from(vec![
        txt("-".repeat(l), DIM),
        txt(&label, GREEN),
        txt("-".repeat(w.saturating_sub(l + label.len())), DIM),
    ])
}
fn swatches(s: &Settings, width: usize, editing: bool) -> Row {
    let palette = s.palette();
    let count = s.get(Levels) as usize;
    Row::from(
        (0..width)
            .map(|x| {
                let i = x * count / width;
                let index = if !editing && s.get(Invert) > 0 {
                    count - 1 - i
                } else {
                    i
                };
                let [r, g, b] = palette[index * 255 / (count - 1)];
                let center = (i * width).div_ceil(count)
                    + (((i + 1) * width).div_ceil(count) - (i * width).div_ceil(count)) / 2;
                let mark = if editing && i == s.get(Slot) as usize && x == center {
                    "*"
                } else {
                    " "
                };
                txt(
                    mark,
                    if r as u32 * 3 + g as u32 * 6 + b as u32 > 1280 {
                        Color::Black
                    } else {
                        Color::White
                    },
                )
                .bg(Color::Rgb(r, g, b))
            })
            .collect::<Vec<_>>(),
    )
}
fn field(s: &Settings, c: Control, focus: bool, w: usize) -> Row {
    let spec = c.spec();
    let label = if c == BoxScale && s.get(Crop) == 8 {
        "Width"
    } else {
        spec.name
    };
    let name = format!(" {label:<13}");
    let mut line = vec![if focus {
        badge(format!(">{name}"))
    } else {
        txt(format!(" {name}"), WHITE)
    }];
    let value = s.label(c);
    let color = if focus { GREEN } else { DIM };
    if c == CustomText {
        line.push(txt(" [Enter] Type or paste...", color));
        return Row::from(line);
    }
    if c == Save {
        return Row::from(if focus {
            badge(" > Save as...   [Ctrl+S] ")
        } else {
            txt(" [Ctrl+S] Save as...", GREEN)
        });
    }
    if c == Bits {
        line.push(txt(
            format!(" < {} bit  /  {:>2} colors >", s.get(Bits), s.get(Levels)),
            color,
        ));
        return Row::from(line);
    }
    if c.options().is_some() || matches!(c, Node | Slot) {
        let width = w.saturating_sub(21);
        line.push(txt(format!(" < {value:^width$} >"), color));
    } else {
        let width = w.saturating_sub(28).clamp(3, 38);
        let i = ((s.get(c) - spec.min) as usize * (width - 1)) / (spec.max - spec.min) as usize;
        if matches!(c, Hue | Sat | Value) {
            line.push(txt(" [", DIM));
            for x in 0..width {
                let mut hsb = s.swatch().hsb;
                hsb[c as usize - Hue as usize] = (x * spec.max as usize / (width - 1)) as i32;
                if c == Hue {
                    hsb[1] = 100;
                    hsb[2] = 100;
                }
                let [r, g, b] = crate::settings::rgb(hsb);
                line.push(
                    txt(
                        if x == i { "|" } else { " " },
                        if u16::from(g) + u16::from(r) > 235 {
                            Color::Black
                        } else {
                            Color::White
                        },
                    )
                    .bg(Color::Rgb(r, g, b)),
                );
            }
            line.push(txt(format!("]{value:>9}"), color));
            return Row::from(line);
        }
        line.extend([
            txt(" [", DIM),
            txt(".".repeat(i), DIM),
            txt(if focus { "#" } else { "|" }, GREEN),
            txt(".".repeat(width - i - 1), DIM),
            txt("]", DIM),
            txt(format!("{value:>9}"), color),
        ]);
    }
    Row::from(line)
}
fn time(seconds: f64) -> String {
    format!("{:02}:{:04.1}", seconds as u32 / 60, seconds % 60.)
}
fn help(c: Control) -> &'static str {
    match c {
        Mode => "Enter lists methods. Left/right previews.",
        Blend => "Mix original tones into the pattern.",
        Cutout => "Make paper transparent in PNG and WebP.",
        Gap | Diameter | Pitch => "Ctrl + Left/Right adjusts by 0.1 px.",
        Angle | RedAngle | GreenAngle | BlueAngle => "Ctrl + Left/Right rotates by 0.1 degrees.",
        Crop => "Choose a ratio, then adjust size and position.",
        BoxScale | BoxX | BoxY | BoxHeight => "Left/right resize or move. Ctrl+arrows pan crop.",
        GlyphSet | CustomText => "Edit set opens the character editor.",
        AutoMap => "Sort glyphs by actual coverage, light to dark.",
        Paper => "Choose which tones become empty cells.",
        Blank => "Include a space for empty background cells.",
        FontSize => "Height in source pixels. Width follows font.",
        GifRate => "Loop forever, silent. Capped at source fps.",
        Jitter | Seed => "The pattern stays fixed across frames.",
        Palette => "Choose Custom in Ink to edit each color.",
        Bits => "1, 2, 3 or 4 bits: 2, 4, 8 or 16 colors.",
        Edges => "Hard uses the palette colors only.",
        Gain => "Add ink to close gaps in the shadows.",
        Crf => "Lower CRF keeps more detail, larger file.",
        Scale => "2x and 4x redraw dots at higher resolution.",
        Channel | Node | Input | Output => "Click graph to add. Ins / Del to add or remove.",
        Slot | Hue | Sat | Value => "Pick a swatch, then change its HSB values.",
        Size => "Resize dots without moving their centers.",
        Softness => "Smooth changes in line thickness.",
        ImageFormat | VideoFormat => "Left/right changes format. Ctrl+S saves.",

        Look => "Light presets replace current adjustments.",
        Strength => "Blend in more or less of the pattern.",
        _ => "Shift + arrows moves faster. R resets one.",
    }
}

struct Job {
    progress: Progress,
    done: Receiver<Result<PathBuf>>,
    total: u64,
}
struct App {
    tx: Sender<Request>,
    s: Settings,
    media: Option<Media>,
    view: View,
    original: bool,
    tab: usize,
    cursor: usize,
    typing: Option<String>,
    menu: Option<Settings>,
    opening: bool,
    large_curve: bool,
    drag: Option<Hit>,
    fit: i32,
    rate: usize,
    canvas: (i32, i32),
    frame: u64,
    playing: bool,
    fps: f32,
    status: String,
    help: bool,
    job: Option<Job>,
    snapshot: Option<Media>,
    history: Vec<Settings>,
    redo: Vec<Settings>,
    quit: bool,
}
impl App {
    fn new(tx: Sender<Request>) -> Self {
        Self {
            tx,
            s: Settings::default(),
            media: None,
            view: View::default(),
            original: false,
            tab: 0,
            cursor: 0,
            typing: None,
            menu: None,
            opening: false,
            large_curve: false,
            drag: None,
            fit: 1,
            rate: 2,
            canvas: (1, 1),
            frame: 0,
            playing: false,
            fps: 0.,
            status: "Starting preview...".into(),
            help: false,
            job: None,
            snapshot: None,
            history: vec![],
            redo: vec![],
            quit: false,
        }
    }
    fn send(&self, r: Request) {
        let _ = self.tx.send(r);
    }
    fn video(&self) -> Option<&media::Video> {
        self.media.as_ref()?.video.as_ref()
    }
    fn fields(&self) -> Vec<Control> {
        self.s.controls(self.tab, self.video().is_some())
    }
    fn edit(&mut self) {
        if self.video().is_some() {
            self.s.set(Cutout, 0);
        }
        self.original = false;
        self.send(Request::Edit(self.s.clone(), false));
        self.cursor = self.cursor.min(self.fields().len() - 1);
    }
    fn remember(&mut self, before: Settings) {
        if before == self.s {
            return;
        }
        self.record(before);
    }
    fn record(&mut self, before: Settings) {
        if self.history.len() >= 100 {
            self.history.remove(0);
        }
        self.history.push(before);
        self.redo.clear();
    }
    fn change(&mut self, c: Control, d: i32) {
        let prev = self.s.clone();
        let field = c.spec();
        let value = if matches!(c, Node | Slot) {
            let n = if c == Node {
                self.s.points().len()
            } else {
                self.s.swatches.len()
            };
            (self.s.get(c) + d.signum()).rem_euclid(n as i32)
        } else if let Some(options) = c.options() {
            (self.s.get(c) + d.signum()).rem_euclid(options.len() as i32)
        } else {
            (self.s.get(c) + d).clamp(field.min, field.max)
        };
        if c.fine().is_some() {
            self.s.nudge(c, d * 10);
        } else {
            self.s.set(c, value);
        }
        self.follow(c);
        if self.menu.is_none() {
            self.remember(prev);
        }
        self.edit();
    }
    fn follow(&mut self, field: Control) {
        // Changing an option can insert rows before the current field.
        // Keep the list attached to the same control when that happens.
        if let Some(i) = self.fields().iter().position(|&c| c == field) {
            self.cursor = i;
        }
    }
    fn folder(&self) -> PathBuf {
        if let Some(dir) = self
            .media
            .as_ref()
            .and_then(|m| m.path.as_ref())
            .and_then(|p| p.parent())
            .filter(|p| p.is_dir())
        {
            let clean = dir.to_string_lossy();
            if let Some(network) = clean.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{network}"));
            }
            return PathBuf::from(clean.trim_start_matches(r"\\?\"));
        }
        let here = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(PathBuf::from))
            .unwrap_or_default();
        for dir in [here.join("examples"), here.join("../../../examples")] {
            if dir.is_dir() {
                return dir;
            }
        }
        here
    }
    fn notice(&mut self, notice: Notice) {
        match notice {
            Notice::Loaded(m) => {
                if m.video.is_some() {
                    self.s.set(Cutout, 0);
                }
                self.menu = None;
                self.send(Request::Edit(self.s.clone(), false));
                self.playing = m.video.is_some();
                self.rate = 2;
                self.fps = 0.;
                self.frame = 0;
                self.view = View::default();
                self.original = false;
                self.status = if m.path.as_ref().is_some_and(|p| !p.is_absolute()) {
                    "Demo ready. O opens your own file.".into()
                } else {
                    "Loaded. B compares with the original.".into()
                };
                self.media = Some(m);
                self.cursor = self.cursor.min(self.fields().len() - 1);
            }
            Notice::Snapshot(m) => self.snapshot = Some(m),
            Notice::Status(f, p, r) => {
                self.frame = f;
                self.playing = p;
                self.fps = r;
            }
            Notice::Error(e) => self.status = e,
            Notice::Quit => self.quit = true,
        }
    }
    fn export(&mut self, dest: PathBuf) -> Result<()> {
        let m = self.snapshot.take().context("No image loaded")?;
        let progress = Progress::default();
        let p = progress.clone();
        let s = self.s.clone();
        let total = m.video.as_ref().map_or(1, |v| v.frames());
        let (tx, done) = unbounded();
        thread::spawn(move || {
            let result = media::export(&m.raw, m.video.as_ref(), &s, &dest, &p);
            let _ = tx.send(result.map(|_| dest));
        });
        self.job = Some(Job {
            progress,
            done,
            total,
        });
        self.status = "Exporting. Esc cancels.".into();
        Ok(())
    }
    fn slot(&mut self, save: bool) -> Result<()> {
        let folder = PathBuf::from(std::env::var_os("APPDATA").context("Missing AppData")?)
            .join("VibeDither");
        let path = folder.join("V2-look.json");
        if save {
            std::fs::create_dir_all(folder)?;
            std::fs::write(&path, serde_json::to_vec_pretty(&self.s)?)?;
            self.status = "Look saved. L recalls it.".into();
        } else {
            let s = Settings::load(&std::fs::read(path).context("Use P to save a look first")?)?;
            let old = std::mem::replace(&mut self.s, s);
            self.remember(old);
            self.edit();
            self.status = "Look restored.".into();
        }
        Ok(())
    }
    fn edit_text(&mut self, k: KeyEvent) -> Result<()> {
        let text = self.typing.as_mut().unwrap();
        match k.code {
            Esc => self.typing = None,
            Enter if !text.is_empty() => {
                let before = self.s.clone();
                self.s.chars = self.typing.take().unwrap();
                self.s.set(GlyphSet, 5);
                self.remember(before);
                self.edit();
            }
            Backspace => {
                text.pop();
            }
            Delete => text.clear(),
            Char(c) => {
                let input = if k.modifiers.contains(KeyModifiers::CONTROL) {
                    if c != 'v' {
                        return Ok(());
                    }
                    arboard::Clipboard::new()?.get_text()?
                } else {
                    c.to_string()
                };
                for glyph in input.chars().take(4096) {
                    if !glyph.is_control()
                        && !glyph.is_whitespace()
                        && text.chars().count() < 128
                        && !text.contains(glyph)
                    {
                        text.push(glyph);
                    }
                }
            }
            _ => (),
        }
        Ok(())
    }
    fn key(&mut self, k: KeyEvent) -> Result<()> {
        if self.typing.is_some() {
            return self.edit_text(k);
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let key = match k.code {
            Char(c) => Char(c.to_ascii_lowercase()),
            v => v,
        };
        if ctrl && key == Char('c') {
            self.quit = true;
            return Ok(());
        }
        if self.help {
            self.help = false;
            return Ok(());
        }
        if matches!(key, Char('+' | '=' | '-')) {
            self.zoom(if key == Char('-') { -1 } else { 1 }, None);
            return Ok(());
        }
        let fields = self.fields();
        let c = fields[self.cursor];
        if self.menu.is_some() {
            match key {
                Up | Left | Char('w') | Char('a') => self.change(c, -1),
                Down | Right | Char('s') | Char('d') => self.change(c, 1),
                Esc => {
                    self.s = self.menu.take().unwrap();
                    self.follow(c);
                    self.edit();
                }
                Enter | Char(' ') => {
                    let before = self.menu.take().unwrap();
                    self.remember(before);
                }
                _ => (),
            }
            return Ok(());
        }
        let tab = match key {
            Tab => Some((self.tab + 1) % 4),
            BackTab => Some((self.tab + 3) % 4),
            Char('d') => Some(0),
            Char('a') => Some(1),
            Char('i') => Some(2),
            Char('e') => Some(3),
            _ => None,
        };
        if let Some(tab) = tab {
            self.tab = tab;
            self.large_curve = false;
            self.cursor = 0;
            return Ok(());
        }
        let step = if shift { 10 } else { 1 };
        match key {
            Char('q') => self.quit = true,
            Char('c') => {
                self.large_curve = !(self.tab == 1 && self.large_curve);
                self.cursor = if self.large_curve { 13 } else { 0 };
                self.tab = 1;
            }
            Char('?') | F(1) => self.help = true,
            Char('o') => self.opening = true,
            Char('v') => self.send(Request::Paste),
            Char('s') if ctrl => {
                if self.job.is_none() {
                    self.send(Request::Snapshot)
                } else {
                    self.status = "Already exporting.".into()
                }
            }
            Esc => {
                if let Some(j) = &self.job {
                    j.progress.cancelled.store(true, Relaxed);
                    self.status = "Cancelling...".into()
                } else {
                    self.tab = 0;
                    self.cursor = 0;
                }
            }
            Char('z') | Char('y') if ctrl => {
                let (from, to) = if key == Char('z') {
                    (&mut self.history, &mut self.redo)
                } else {
                    (&mut self.redo, &mut self.history)
                };
                if let Some(prev) = from.pop() {
                    to.push(std::mem::replace(&mut self.s, prev));
                    self.edit();
                }
            }
            Char('p') => self.slot(true)?,
            Char('l') => self.slot(false)?,
            Char('r') => {
                let prev = self.s.clone();
                if shift {
                    self.s = Settings::default();
                } else {
                    match c {
                        Input | Output => {
                            let ch = self.s.get(Channel) as usize;
                            self.s.curves[ch] = Settings::default().curves[ch].clone();
                            self.s.set(Node, 0);
                        }
                        _ => self.s.set(c, c.spec().initial),
                    }
                }
                self.remember(prev);
                self.follow(c);
                self.edit();
            }
            Char('b') => {
                self.original = !self.original;
                self.send(Request::Edit(self.s.clone(), self.original));
            }
            Char(' ') => self.send(Request::Play),
            Char(',') => self.send(Request::Step(if shift { -10 } else { -1 })),
            Char('.') => self.send(Request::Step(if shift { 10 } else { 1 })),
            Char('t') if self.video().is_some() => {
                self.rate = (self.rate + 1) % RATES.len();
                self.send(Request::Rate(RATES[self.rate]));
            }
            Char('[') => self.send(Request::Seek(-5.)),
            Char(']') => self.send(Request::Seek(5.)),
            Home => self.send(Request::Home),
            Char('z') => self.toggle_zoom(),
            Char('1') => self.zoom(-1, None),
            Char('2') => self.zoom(1, None),
            Char('3') => {
                self.view = View {
                    zoom: 1,
                    ..View::default()
                }
            }
            Char('4') => self.view = View::default(),
            Insert if self.point_mode() => self.point(false),
            Delete if self.point_mode() => self.point(true),
            Enter if c == CustomText => {
                self.typing = Some(if self.s.get(GlyphSet) == 5 {
                    self.s.chars.clone()
                } else {
                    String::new()
                })
            }
            Enter if c == Blank => self.change(Blank, 1),
            Enter if c == Bits => self.change(Bits, 1),
            Enter if c == Save => self.key(KeyEvent::new(Char('s'), KeyModifiers::CONTROL))?,
            Left | Right if ctrl && c.fine().is_some() => {
                let before = self.s.clone();
                self.s.nudge(c, if key == Left { -1 } else { 1 });
                self.remember(before);
                self.edit();
            }
            Left | Right | Up | Down if ctrl && self.tab == 3 && self.s.get(Crop) != 0 => {
                let before = self.s.clone();
                let axis = if matches!(key, Left | Right) {
                    BoxX
                } else {
                    BoxY
                };
                self.s.set(
                    axis,
                    self.s.get(axis)
                        + if matches!(key, Left | Up) {
                            -step
                        } else {
                            step
                        },
                );
                self.remember(before);
                self.edit();
            }
            Left | Right | Up | Down if ctrl => {
                match key {
                    Left => self.view.x += 80,
                    Right => self.view.x -= 80,
                    Up => self.view.y += 80,
                    _ => self.view.y -= 80,
                }
                self.clamp_pan();
            }
            Up | Char('w') => self.cursor = (self.cursor + fields.len() - 1) % fields.len(),
            Down | Char('s') => self.cursor = (self.cursor + 1) % fields.len(),
            Left => self.change(c, -step),
            Right => self.change(c, step),
            Enter if c.options().is_some() => self.menu = Some(self.s.clone()),
            Enter => self.cursor = (self.cursor + 1) % fields.len(),
            _ => (),
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Hit {
    ApplyText,
    CancelText,
    None,
    Header,
    Tools,
    Tabs,
    Field(usize),
    Option(usize),
    Zoom,
    Points,
    Plot(i32, i32),
    Swatches,
    AddColors,
    RemoveColors,
    Shuttle,
    Timeline,
    Play,
    CurveFocus(bool),
}
#[derive(Default)]
struct Panel(Vec<(Row, Hit)>);
impl Panel {
    fn line(&mut self, r: impl Into<Row>) {
        self.0.push((r.into(), Hit::None))
    }
    fn button(&mut self, r: impl Into<Row>, hit: Hit) {
        self.0.push((r.into(), hit))
    }
    fn curve(&mut self, s: &Settings, w: usize, height: usize) {
        let samples = s.curve(s.get(Channel) as usize);
        let dx = w - 7;
        let dy = height - 1;
        for row in (0..height).rev() {
            let mut line = vec![txt(format!("{:3} |", row * 255 / dy), DIM)];
            for col in 0..=dx {
                let y = samples[(col * 255 + dx / 2) / dx] as usize;
                let point = s.points().iter().position(|[x, y]| {
                    (*x as usize * dx + 127) / 255 == col && (*y as usize * dy + 127) / 255 == row
                });
                line.push(match point {
                    Some(i) if i == s.get(Node) as usize => badge("@"),
                    Some(_) => txt("O", AMBER),
                    None if (y * dy + 127) / 255 == row => txt("*", GREEN),
                    _ if col % (dx / 4) == 0 || row % (dy / 4).max(1) == 0 => txt(".", DIM),
                    _ => txt(" ", DIM),
                });
            }
            line.push(txt("|", DIM));
            self.button(Row::from(line), Hit::Plot(row as i32, dy as i32));
        }
    }
    fn parser(&self, cols: u16, rows: u16) -> Result<vt100::Parser> {
        // The gradient and HSB controls depend on color inside our own terminal.
        crossterm::style::force_color_output(true);
        let mut parser = vt100::Parser::new(rows.try_into()?, cols.try_into()?, 0);
        let area = Rect::new(0, 0, cols, rows);
        {
            let backend = CrosstermBackend::new(&mut parser);
            let mut terminal = Terminal::with_options(
                backend,
                ratatui::TerminalOptions {
                    viewport: ratatui::Viewport::Fixed(area),
                },
            )?;
            let lines = self.0.iter().map(|(l, _)| l.clone()).collect::<Vec<_>>();
            terminal.draw(|f| {
                f.render_widget(
                    Paragraph::new(lines).bg(Color::Black),
                    Rect::new(1, 0, cols - 2, rows),
                )
            })?;
        }
        Ok(parser)
    }
}

impl App {
    fn panel(&self, w: usize, h: usize) -> Panel {
        let mut p = Panel::default();
        p.button(
            Row::from(vec![
                badge(" VIBE DITHER "),
                txt("  v2.3 ", GREEN),
                txt(
                    format!("{:>len$}", "[?] Help   [Q] Quit", len = w - 20),
                    DIM,
                ),
            ]),
            Hit::Header,
        );
        p.line(txt("=".repeat(w), GREEN));
        if let Some(text) = &self.typing {
            p.line(rule("ASCII / Custom characters", w));
            p.line(txt(" Type here or paste with Ctrl+V", WHITE));
            p.line(txt(" Use Add blank for a background space.", DIM));
            p.line(Row::default());
            for chunk in format!("{text}_").chars().collect::<Vec<_>>().chunks(w - 4) {
                p.line(txt(
                    format!("  {}", chunk.iter().collect::<String>()),
                    GREEN,
                ));
            }
            p.line(txt(
                format!(" {} / 128 unique characters", text.chars().count()),
                DIM,
            ));
            p.line(txt(" Backspace erase one    Delete clear all", WHITE));
            p.button(badge(" [Enter] Apply set "), Hit::ApplyText);
            p.button(txt(" [Esc] Cancel", WHITE), Hit::CancelText);
            return p;
        }
        if self.help {
            p.line(rule("Keyboard", w));
            for (key, action) in [
                ("O / V", "Open file / paste image"),
                ("D A I E", "Dither, Adjust, Ink, Export"),
                ("Up Down", "Select control"),
                ("Left Right", "Change value"),
                ("Shift + arrows", "Large steps"),
                ("Ctrl + arrows", "Fine step / move crop"),
                ("Enter / Esc", "List or accept / back"),
                ("R / Shift R", "Reset one / reset all"),
                ("Ctrl Z / Y", "Undo / redo"),
                ("P / L", "Store / recall one look"),
                ("B", "Compare original"),
                ("Z / wheel", "Fit or 100% / zoom"),
                ("1 / 2", "Zoom out / in"),
                ("Drag preview", "Pan at zoom"),
                ("+ / -", "Pixel zoom in / out"),
                ("Ins / Del", "Palette depth or curve points"),
                ("C", "Expand curves"),
                ("Space", "Play / pause (silent)"),
                (", / .", "Back / forward 1 frame"),
                ("Shift + , / .", "Back / forward 10 frames"),
                ("T", "Cycle playback speed"),
                ("[ ] / Home", "Seek 5s / restart"),
                ("Ctrl S", "Save in selected format"),
                ("Esc", "Cancel export"),
                ("Drop a file", "Anywhere in this window"),
            ] {
                p.line(Row::from(vec![
                    txt(format!(" {key:<16}"), GREEN),
                    txt(action, WHITE),
                ]));
            }
            p.line(rule("Any key returns", w));
            return p;
        }
        p.button(
            txt(" [O] Open     [V] Paste     [Ctrl+S] Save as", GREEN),
            Hit::Tools,
        );
        if let Some(m) = &self.media {
            let info = format!("{} x {} ", m.raw.width(), m.raw.height());
            let name = tail(&m.name(), w - info.len() - 3);
            p.line(Row::from(vec![
                txt(format!(" {name:<len$}", len = w - info.len() - 1), WHITE),
                txt(info, DIM),
            ]));
        }
        if let Some(v) = self.video() {
            let now = self.frame as f64 / v.fps;
            p.button(
                txt(
                    format!(
                        " [{}]  {} / {}    {}",
                        if self.playing { "Pause" } else { "Play " },
                        time(now),
                        time(v.duration),
                        if self.playing {
                            format!("{:.1} fps", self.fps)
                        } else {
                            "Paused".into()
                        }
                    ),
                    GREEN,
                ),
                Hit::Play,
            );
            p.button(
                txt(
                    format!(
                        " [-10]  [-1]  [+1]  [+10]   [T] Speed  {}x",
                        RATES[self.rate]
                    ),
                    GREEN,
                ),
                Hit::Shuttle,
            );
            p.line(txt(
                format!(
                    " Frame {} / {}     , . step   Shift 10",
                    self.frame + 1,
                    v.frames()
                ),
                WHITE,
            ));
            let pos = ((w - 5) as f64 * self.frame as f64
                / v.frames().saturating_sub(1).max(1) as f64)
                .round() as usize;
            p.button(
                txt(
                    format!(
                        " [{}>{}]",
                        "=".repeat(pos),
                        ".".repeat((w - 4).saturating_sub(pos))
                    ),
                    DIM,
                ),
                Hit::Timeline,
            );
        }
        let z = self.actual_zoom();
        let ratio = if z < 0 {
            format!("1:{}", -z)
        } else {
            format!("{}%", z * 100)
        };
        let zoom = if self.view.zoom == 0 {
            format!("Fit {ratio}")
        } else {
            ratio
        };
        p.button(
            Row::from(vec![
                txt(" [ - ]  [ + ]  [Z] ", GREEN),
                txt(format!("{zoom:<12}"), WHITE),
                if self.original {
                    badge(" [B] Original ")
                } else {
                    txt(" [B] Compare", DIM)
                },
            ]),
            Hit::Zoom,
        );
        p.line(txt("-".repeat(w), DIM));
        p.button(
            Row::from(
                TABS.iter()
                    .enumerate()
                    .map(|(i, n)| {
                        if i == self.tab {
                            badge(format!(" {n:<10} "))
                        } else {
                            txt(format!(" {n:<10} "), WHITE)
                        }
                    })
                    .collect::<Vec<_>>(),
            ),
            Hit::Tabs,
        );
        p.line(txt("  Tab > next       Shift+Tab < previous", DIM));

        let fields = self.fields();
        let selected = fields[self.cursor];
        let mut body = Panel::default();
        let mut focus = 0;
        let footer = if self.job.is_some() { 6 } else { 5 };
        let space = h.saturating_sub(footer + p.0.len());
        if self.menu.is_some() {
            body.line(rule(selected.spec().name, w));
            for (i, opt) in selected.options().unwrap().iter().enumerate() {
                let active = i == self.s.get(selected) as usize;
                if active {
                    focus = body.0.len()
                }
                let name = format!(" {} {opt} ", if active { ">" } else { "|" });
                body.button(
                    if active {
                        badge(name)
                    } else {
                        txt(name, WHITE)
                    },
                    Hit::Option(i),
                );
            }
            if selected == Palette {
                body.line(swatches(&self.s, w, false));
            }
        } else {
            let solo = self.tab == 1 && self.cursor >= 13 && (self.large_curve || space < 32);
            let expanded = self.tab == 1 && (solo || space >= 32);
            if solo {
                body.button(
                    txt(" [C] Back to light and color", WHITE),
                    Hit::CurveFocus(false),
                );
            }
            for (i, &c) in fields.iter().enumerate() {
                if solo && i < 13 {
                    continue;
                }
                let group = match c {
                    Mode => Some("Dither controls"),
                    Crop => Some("Crop   /   Ctrl + arrows to move"),
                    Look => Some("Light"),
                    Temperature => Some("Color"),
                    Channel => Some(if solo {
                        "Curves"
                    } else {
                        "Curves   [C] Enlarge"
                    }),
                    Palette => Some("Ink & paper"),
                    Slot => Some("Custom palette"),
                    ImageFormat | VideoFormat => Some("Export settings"),
                    _ => None,
                };
                if let Some(name) = group {
                    if c == Channel && !solo {
                        body.button(rule(name, w), Hit::CurveFocus(true));
                    } else {
                        body.line(rule(name, w));
                    }
                }
                if i == self.cursor {
                    focus = body.0.len();
                }
                body.button(field(&self.s, c, i == self.cursor, w), Hit::Field(i));
                if c == GlyphSet {
                    body.line(txt(format!("  {}", tail(self.s.glyphs(), w - 4)), DIM));
                }
                if c == Slot {
                    body.button(swatches(&self.s, w, true), Hit::Swatches);
                    let n = self.s.get(Levels);
                    let [r, g, b] = crate::settings::rgb(self.s.swatch().hsb);
                    body.line(Row::from(vec![
                        txt("      ", WHITE).bg(Color::Rgb(r, g, b)),
                        txt(
                            format!("  #{r:02X}{g:02X}{b:02X}     * selected color"),
                            WHITE,
                        ),
                    ]));
                    if n < 16 {
                        body.button(
                            txt(
                                format!(" [Ins] Add colors      -> {:2} slots", n * 2),
                                GREEN,
                            ),
                            Hit::AddColors,
                        );
                    } else {
                        body.line(txt("       Add colors         maximum", DIM));
                    }
                    if n > 2 {
                        body.button(
                            txt(
                                format!(" [Del] Remove colors   -> {:2} slots", n / 2),
                                GREEN,
                            ),
                            Hit::RemoveColors,
                        );
                    } else {
                        body.line(txt("       Remove colors      minimum", DIM));
                    }
                }
            }
            match self.tab {
                0 | 2 => {
                    if self.s.get(Palette) != 1 && (self.tab == 0 || self.s.get(Palette) != 10) {
                        body.line(Row::default());
                        body.line(swatches(&self.s, w, false));
                        if self.tab == 2 {
                            body.line(txt(" Choose Custom to edit individual colors.", DIM));
                        }
                    }
                    if self.tab == 0 {
                        body.line(Row::default());
                        body.line(txt(
                            match self.s.get(Mode) {
                                0 => " Dot size and spacing are independent.",
                                1 => " Scattered dots vary in size and density.",
                                2 => " Transition softens changes in line width.",
                                3 => " Ordered dots repeat in a square matrix.",
                                4 => " Error spreads to four neighboring pixels.",
                                5 => " Six neighbors share part of the error.",
                                6 => " Error spreads across three rows.",
                                7 => " Grain stays fixed during playback.",
                                8 => " Hard steps between tones, without noise.",
                                10 => " Auto map measures each glyph in this font.",
                                _ => " Smooth tones without dither.",
                            },
                            DIM,
                        ));
                    }
                }
                1 => {
                    if expanded {
                        body.button(
                            txt(" [Ins] Add point     [Del] Remove point", GREEN),
                            Hit::Points,
                        );
                        let height = space.saturating_sub(body.0.len() + 1).clamp(5, 22);
                        body.curve(&self.s, w, height);
                        body.line(txt("     0                Input                  255", DIM));
                    } else {
                        body.button(
                            txt(" [C] Open large curve editor", GREEN),
                            Hit::CurveFocus(true),
                        );
                    }
                }
                3 => {
                    let ext = self.s.extension(self.video().is_some());
                    if let Some(m) = &self.media {
                        let scale = 1 << self.s.get(Scale);
                        let [_, _, width, height] = self.s.crop(m.raw.width(), m.raw.height());
                        let size = |n: u32| {
                            if matches!(ext, "mp4" | "mkv" | "mov") {
                                (n * scale).div_ceil(2) * 2
                            } else {
                                n * scale
                            }
                        };
                        body.line(txt(
                            format!(" Output   {} x {}   .{ext}", size(width), size(height)),
                            WHITE,
                        ));
                    }
                    body.line(Row::default());
                    body.line(txt(
                        if self.video().is_some() {
                            " MP4 MOV MKV GIF   or PNG / JPEG / WebP frame"
                        } else {
                            " PNG / JPEG / WebP / GIF"
                        },
                        DIM,
                    ));
                    body.line(txt(" Change Format above, then choose Save as.", DIM));
                }
                _ => (),
            }
        }
        let start = (focus + 2)
            .saturating_sub(space)
            .min(body.0.len().saturating_sub(space));
        p.0.extend(body.0.into_iter().skip(start).take(space));
        while p.0.len() + footer < h {
            p.line(Row::default());
        }
        if let Some(j) = &self.job {
            let n = (j.progress.frames.load(Relaxed) * 100 / j.total).min(99);
            p.line(txt(format!(" Export {n:>2}%   [Esc] Cancel"), AMBER));
        }
        p.line(txt("-".repeat(w), DIM));
        p.line(txt(
            if self.menu.is_some() {
                " Up/Down preview   Enter apply   Esc cancel"
            } else {
                help(selected)
            },
            WHITE,
        ));
        p.line(txt(" Up/Dn select    < > adjust    Shift faster", GREEN));
        p.line(txt(
            if self.video().is_some() {
                " Space play/pause   [ ] seek   Home restart"
            } else {
                " [P] Store look    [L] Recall    [R] Reset"
            },
            DIM,
        ));
        p.line(txt(tail(&self.status, w), AMBER));
        p
    }
}

impl App {
    fn actual_zoom(&self) -> i32 {
        if self.view.zoom == 0 {
            self.fit
        } else {
            self.view.zoom
        }
    }
    fn scale(&self) -> f32 {
        crate::window::factor(self.actual_zoom())
    }
    fn clamp_pan(&mut self) {
        if let Some(m) = &self.media {
            let clamp = |v: i32, size: u32, space: i32| {
                let bound = ((size as f32 * self.scale()).round() as i32 - space).max(0) / 2;
                v.clamp(-bound, bound)
            };
            let (x, y) = (
                clamp(self.view.x, m.raw.width(), self.canvas.0),
                clamp(self.view.y, m.raw.height(), self.canvas.1),
            );
            self.view.x = x;
            self.view.y = y;
        }
    }
    fn toggle_zoom(&mut self) {
        self.view = View {
            zoom: if self.view.zoom == 0 { 1 } else { 0 },
            ..View::default()
        };
    }
    fn zoom(&mut self, dir: i32, at: Option<(i32, i32)>) {
        let old = self.scale().max(0.001);
        let zoom = crate::window::next_zoom(self.actual_zoom(), dir);
        let (x, y) = at.unwrap_or((self.canvas.0 / 2, self.canvas.1 / 2));
        let pan = |v: i32, p: i32, space: i32| {
            let delta = (p - space / 2) as f32;
            (delta + (v as f32 - delta) * crate::window::factor(zoom) / old).round() as i32
        };
        self.view = View {
            zoom,
            crop: None,
            x: pan(self.view.x, x, self.canvas.0),
            y: pan(self.view.y, y, self.canvas.1),
        };
        self.clamp_pan();
    }
    fn point_mode(&self) -> bool {
        (self.tab == 2 && self.s.get(Palette) == 10) || (self.tab == 1 && self.cursor >= 13)
    }
    fn point(&mut self, remove: bool) {
        let old = self.s.clone();
        if self.tab == 1 {
            self.cursor = 14;
            self.s.curve_point(None, remove)
        } else {
            self.follow(Slot);
            self.s
                .set(Bits, self.s.get(Bits) + if remove { -1 } else { 1 });
        }
        self.remember(old);
        self.edit();
    }
    fn tap(&mut self, panel: &Panel, x: i32, y: i32, drag: bool, w: i32) -> Result<()> {
        if self.help {
            self.help = false;
            return Ok(());
        }
        let x = (x - 1).clamp(0, w - 1);
        let here = panel.0.get(y as usize).map_or(Hit::None, |(_, hit)| *hit);
        let hit = if drag {
            self.drag.unwrap_or(Hit::None)
        } else {
            here
        };
        let press = |c| KeyEvent::new(Char(c), KeyModifiers::NONE);
        match hit {
            Hit::ApplyText => self.key(KeyEvent::new(Enter, KeyModifiers::NONE))?,
            Hit::CancelText => self.typing = None,
            Hit::Tabs => {
                let tab = (x / 12).min(3) as usize;
                if let Some(prev) = self.menu.take() {
                    self.s = prev;
                    self.edit();
                }
                self.tab = tab;
                self.large_curve = false;
                self.cursor = 0;
            }
            Hit::Option(i) => {
                let c = self.fields()[self.cursor];
                let old = self.menu.take().unwrap();
                self.s.set(c, i as i32);
                self.follow(c);
                self.remember(old);
                self.edit();
            }
            Hit::Header if x > w - 10 => self.quit = true,
            Hit::Header if x > w - 20 => self.help = true,
            Hit::Tools => {
                if let Some(prev) = self.menu.take() {
                    self.s = prev;
                    self.edit();
                }
                if x < 13 {
                    self.opening = true
                } else if x < 27 {
                    self.send(Request::Paste)
                } else {
                    self.key(KeyEvent::new(Char('s'), KeyModifiers::CONTROL))?
                }
            }
            Hit::Zoom => match x {
                0..=6 => self.zoom(-1, None),
                7..=13 => self.zoom(1, None),
                14..=29 => self.toggle_zoom(),
                _ => self.key(press('b'))?,
            },
            Hit::Play => self.send(Request::Play),
            Hit::Shuttle => match x {
                0..=6 => self.send(Request::Step(-10)),
                7..=12 => self.send(Request::Step(-1)),
                13..=18 => self.send(Request::Step(1)),
                19..=25 => self.send(Request::Step(10)),
                _ => self.key(press('t'))?,
            },
            Hit::Timeline => {
                if let Some(v) = self.video() {
                    let frac = ((x - 2) as f64 / (w - 5) as f64).clamp(0., 1.);
                    self.send(Request::Jump(
                        (frac * (v.frames() - 1) as f64).round() as u64
                    ));
                }
            }
            Hit::CurveFocus(expand) => {
                self.large_curve = expand;
                self.cursor = if self.large_curve { 13 } else { 0 };
            }
            Hit::Field(i) => {
                self.cursor = i;
                let c = self.fields()[i];
                if c == CustomText {
                    self.key(KeyEvent::new(Enter, KeyModifiers::NONE))?;
                } else if c == Save {
                    self.key(KeyEvent::new(Char('s'), KeyModifiers::CONTROL))?;
                } else if c == Blank {
                    self.change(Blank, 1);
                } else if c == Bits {
                    self.change(Bits, if x < w / 2 { -1 } else { 1 });
                } else if c.options().is_some() {
                    if (15..=18).contains(&x) || x >= w - 3 {
                        self.change(c, if x < 19 { -1 } else { 1 });
                    } else {
                        self.menu = Some(self.s.clone());
                    }
                } else if matches!(c, Node | Slot) {
                    self.change(c, if x < w / 2 { -1 } else { 1 });
                } else if x >= 16 || drag {
                    let spec = c.spec();
                    let old = self.s.clone();
                    let fraction = ((x - 17) as f32 / (w - 29) as f32).clamp(0., 1.);
                    self.s.set(
                        c,
                        spec.min + (fraction * (spec.max - spec.min) as f32).round() as i32,
                    );
                    if !drag {
                        self.record(old);
                        self.drag = Some(hit);
                    }
                    self.edit();
                }
            }
            Hit::Points => self.point(x >= 20),
            Hit::AddColors => self.point(false),
            Hit::RemoveColors => self.point(true),
            Hit::Swatches => {
                self.follow(Slot);
                self.s.set(Slot, x * self.s.get(Levels) / w);
            }
            Hit::Plot(row, dy) => {
                let (row, dy) = match here {
                    Hit::Plot(v, d) => (v, d),
                    _ => (row, dy),
                };
                let dx = w - 7;
                let col = (x - 5).clamp(0, dx);
                let at = [(col * 255 + dx / 2) / dx, (row * 255 + dy / 2) / dy];
                self.cursor = 14;
                if drag {
                    if !matches!(here, Hit::Plot(..)) {
                        return Ok(());
                    }
                    self.s.set(Input, at[0]);
                    self.s.set(Output, at[1]);
                } else {
                    let prev = self.s.clone();
                    if let Some(i) = self.s.points().iter().position(|[u, v]| {
                        (u * dx + 127) / 255 == col && (v * dy + 127) / 255 == row
                    }) {
                        self.s.set(Node, i as i32)
                    } else {
                        self.s.curve_point(Some(at), false);
                    }
                    self.record(prev);
                    self.drag = Some(hit);
                }
                self.edit()
            }
            _ => (),
        }
        Ok(())
    }
    fn dialogs(&mut self, win: &Window) -> Result<()> {
        if std::mem::take(&mut self.opening) {
            let all = media::IMAGES
                .iter()
                .chain(media::VIDEOS)
                .copied()
                .collect::<Vec<_>>();
            let dialog = rfd::FileDialog::new()
                .set_parent(win)
                .set_title("Open Media")
                .set_directory(self.folder())
                .add_filter("Images and videos", &all)
                .add_filter("Images", media::IMAGES)
                .add_filter("Videos", media::VIDEOS);
            if let Some(path) = dialog.pick_file() {
                self.status = "Opening...".into();
                self.send(Request::Open(path));
            }
        }
        if let Some(m) = &self.snapshot {
            let ext = self.s.extension(m.video.is_some());
            let stem = m
                .path
                .as_ref()
                .filter(|p| p.is_absolute())
                .and_then(|p| p.file_stem())
                .unwrap_or_else(|| std::ffi::OsStr::new("VibeDither"))
                .to_string_lossy();
            let dir = self.folder();
            let mut name = format!("{stem}-V2.{ext}");
            for n in 2.. {
                if !dir.join(&name).exists() {
                    break;
                }
                name = format!("{stem}-V2-{n}.{ext}");
            }
            let save = rfd::FileDialog::new()
                .set_parent(win)
                .set_directory(dir)
                .set_title(format!(
                    "Save as {}  /  Choose format in Export",
                    ext.to_uppercase()
                ))
                .add_filter(ext.to_uppercase(), &[ext])
                .set_file_name(name)
                .save_file();
            if let Some(mut dest) = save {
                dest.set_extension(ext);
                self.export(dest)?;
            } else {
                self.snapshot = None;
            }
        }
        Ok(())
    }
}
fn events(
    app: &mut App,
    win: &mut Window,
    rx: &Receiver<Notice>,
    frames: &player::Frames,
) -> Result<()> {
    let mut panel = Panel::default();
    let mut dirty = true;
    let mut progress_at = std::time::Instant::now();
    while !app.quit {
        while let Ok(n) = rx.try_recv() {
            app.notice(n);
            dirty = true;
        }
        if let Some(j) = &app.job {
            match j.done.try_recv() {
                Ok(result) => {
                    app.status = match result {
                        Ok(p) => format!("Saved {}", p.display()),
                        Err(e) => format!("{e:#}"),
                    };
                    app.job = None;
                    dirty = true;
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    app.status = "Export stopped".into();
                    app.job = None;
                    dirty = true;
                }
                _ => {
                    if progress_at.elapsed() > Duration::from_millis(150) {
                        dirty = true;
                        progress_at = std::time::Instant::now();
                    }
                }
            }
        }
        if let Some(img) = frames.take() {
            win.show(img);
        }
        if app.fit != win.fit() || app.canvas != win.canvas() {
            app.fit = win.fit();
            app.canvas = win.canvas();
            app.clamp_pan();
            dirty = true;
        }
        if app.opening || app.snapshot.is_some() {
            if let Err(e) = app.dialogs(win) {
                app.status = format!("{e:#}");
            }
            dirty = true;
        }
        let (cols, rows) = win.cells();
        if dirty {
            panel = app.panel((cols - 2) as usize, rows as usize);
            win.terminal(panel.parser(cols, rows)?);
            dirty = false;
        }
        let mut view = app.view;
        if app.tab == 3 && app.s.get(Crop) != 0 {
            view.crop = app
                .media
                .as_ref()
                .map(|m| app.s.crop(m.raw.width(), m.raw.height()));
        }
        win.present(view);
        if let Some(action) = win.poll(app.typing.is_some()) {
            dirty = true;
            let result = match action {
                Action::Close => break,
                Action::Drop(path) => {
                    app.status = "Opening...".into();
                    app.send(Request::Open(path));
                    Ok(())
                }
                Action::Resize => Ok(()),
                Action::Key(k) => app.key(k),
                Action::Tap(x, y, drag) => app.tap(&panel, x, y, drag, i32::from(cols) - 2),
                Action::Release => {
                    app.drag = None;
                    Ok(())
                }
                Action::Fit => {
                    app.toggle_zoom();
                    Ok(())
                }
                Action::Pan(x, y) => {
                    app.view.x += x;
                    app.view.y += y;
                    app.clamp_pan();
                    dirty = false;
                    Ok(())
                }
                Action::Wheel(delta, x, y) => {
                    if x >= 0 {
                        app.zoom(delta, Some((x, y)));
                    } else if !app.help && app.typing.is_none() {
                        app.change(app.fields()[app.cursor], delta);
                    }
                    Ok(())
                }
            };
            if let Err(e) = result {
                app.status = format!("{e:#}");
            }
        } else {
            thread::sleep(Duration::from_millis(if app.playing { 1 } else { 7 }));
        }
    }
    Ok(())
}
pub fn run(path: Option<PathBuf>) -> Result<()> {
    let mut win = Window::new()?;
    let (tx, requests) = unbounded();
    let (notices, rx) = unbounded();
    let frames = player::Frames::default();
    let worker = player::spawn(requests, notices, frames.clone());
    let mut app = App::new(tx);
    if let Some(path) = path {
        app.send(Request::Open(path));
    }
    let result = events(&mut app, &mut win, &rx, &frames);
    app.send(Request::Quit);
    if let Some(j) = app.job {
        j.progress.cancelled.store(true, Relaxed);
        let _ = j.done.recv();
    }
    let _ = worker.join();
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    fn app() -> App {
        let (tx, _) = unbounded();
        App::new(tx)
    }
    fn press(a: &mut App, k: crossterm::event::KeyCode) {
        a.key(KeyEvent::new(k, KeyModifiers::NONE)).unwrap();
    }
    #[test]
    fn real_terminal_and_keyboard() {
        std::env::set_var("TERM", "xterm-256color");
        let mut a = app();
        let vt = a.panel(50, 43).parser(52, 43).unwrap();
        let text = vt.screen().contents();
        assert!(text.contains("Halftone") && text.contains("Tab > next"));
        assert!(matches!(
            vt.screen().cell(0, 1).unwrap().bgcolor(),
            vt100::Color::Rgb(..)
        ));
        for k in [Enter, Down, Esc] {
            press(&mut a, k)
        }
        assert_eq!(a.s.get(Mode), 0);
        a.follow(Palette);
        for k in [Enter, Down, Up, Down, Esc] {
            press(&mut a, k);
            let _ = a.panel(50, 40);
            assert_eq!(a.fields()[a.cursor], Palette);
        }
        press(&mut a, Char('o'));
        assert!(a.opening);
        press(&mut a, Char('c'));
        let graph = a.panel(50, 45);
        assert!(
            graph
                .0
                .iter()
                .filter(|(_, h)| matches!(h, Hit::Plot(..)))
                .count()
                >= 18
        );
        press(&mut a, Insert);
        assert_eq!(a.s.points().len(), 6);
        press(&mut a, Delete);
        assert_eq!(a.s.points().len(), 5);
        press(&mut a, Char('e'));
        press(&mut a, Right);
        assert_eq!(a.s.extension(false), "jpg");
        for (i, ext) in ["mp4", "mov", "mkv", "png", "jpg", "webp"]
            .iter()
            .enumerate()
        {
            a.s.set(VideoFormat, i as i32);
            assert_eq!(a.s.extension(true), *ext);
        }
    }
    #[test]
    fn custom_slots_and_zoom() -> Result<()> {
        let mut a = app();
        press(&mut a, Char('i'));
        press(&mut a, Left);
        assert_eq!(a.s.get(Palette), 10);
        for _ in 0..20 {
            press(&mut a, Insert);
        }
        assert_eq!(a.s.swatches.len(), 16);
        let panel = a.panel(50, 42);
        let row = panel
            .0
            .iter()
            .position(|(_, h)| matches!(h, Hit::Swatches))
            .unwrap() as i32;
        a.tap(&panel, 23, row, false, 50)?;
        assert_eq!(a.s.get(Slot), 7);
        a.s.set(Hue, 120);
        a.s.set(Sat, 100);
        a.s.set(Value, 100);
        assert_eq!(a.s.palette()[7 * 17], [0, 255, 0]);
        let saved = a.s.clone();
        press(&mut a, Char('+'));
        press(&mut a, Char('-'));
        assert_eq!(a.s, saved);
        assert_eq!(a.s, Settings::load(&serde_json::to_vec(&a.s)?)?);
        for _ in 0..20 {
            press(&mut a, Delete);
        }
        assert_eq!(a.s.swatches.len(), 2);
        Ok(())
    }
    #[test]
    fn fine_ascii_and_export_keys() {
        let mut a = app();
        a.follow(Angle);
        a.key(KeyEvent::new(Left, KeyModifiers::CONTROL)).unwrap();
        assert_eq!(a.s.label(Angle), "29.9deg");
        press(&mut a, Right);
        assert_eq!(a.s.label(Angle), "30.9deg");
        a.s.set(Mode, 10);
        a.follow(CustomText);
        for k in [Enter, Char('Q'), Char('+'), Char('E'), Char('a'), Enter] {
            press(&mut a, k);
        }
        assert!(!a.quit && a.tab == 0);
        assert_eq!(a.s.glyphs(), "Q+Ea");
        a.follow(Blank);
        press(&mut a, Enter);
        assert_eq!(a.s.get(Blank), 0);
        press(&mut a, Char('e'));
        press(&mut a, Left);
        assert_eq!(a.s.extension(false), "gif");
        a.follow(Crop);
        press(&mut a, Right);
        press(&mut a, Right);
        a.follow(BoxScale);
        press(&mut a, Left);
        a.key(KeyEvent::new(Right, KeyModifiers::CONTROL)).unwrap();
        assert_eq!(a.s.crop(300, 100), [102, 1, 99, 99]);
        assert_eq!(
            Settings::load(&serde_json::to_vec(&a.s).unwrap()).unwrap(),
            a.s
        );
    }
    #[test]
    fn old_looks_upgrade() {
        let s = Settings::default();
        let mut v = serde_json::to_value(s).unwrap();
        v["values"]
            .as_array_mut()
            .unwrap()
            .truncate(Save as usize + 1);
        for key in ["fractions", "chars"] {
            v.as_object_mut().unwrap().remove(key);
        }
        assert_eq!(
            Settings::load(&serde_json::to_vec(&v).unwrap()).unwrap(),
            Settings::default()
        );
        v.as_object_mut().unwrap().remove("swatches");
        v["values"]
            .as_array_mut()
            .unwrap()
            .truncate(Cutout as usize + 1);
        v["curves"] = serde_json::to_value([[64, 128, 192]; 4]).unwrap();
        let s = Settings::load(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert_eq!(s.swatches.len(), 2);
        assert_eq!(s.points().len(), 5);
    }
    #[test]
    fn zoom_preserves_pointer() {
        let mut a = app();
        a.media = Some(Media {
            path: None,
            video: None,
            raw: std::sync::Arc::new(player::demo()),
        });
        a.canvas = (600, 400);
        a.fit = -2;
        a.zoom(1, Some((450, 200)));
        assert_eq!(a.view.zoom, 1);
        assert_eq!(a.view.x, -150);
        a.toggle_zoom();
        assert_eq!(a.view.zoom, 0);
        a.toggle_zoom();
        assert_eq!(a.view.zoom, 1);
    }
}
