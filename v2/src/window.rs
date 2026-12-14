//! One native window with an ANSI terminal on the left and pixels on the right.
use anyhow::{ensure, Result};
use image::RgbaImage;
use rayon::prelude::*;
use std::{
    ffi::OsString,
    mem::{size_of, zeroed},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    ptr::null_mut,
};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        Media::{timeBeginPeriod, timeEndPeriod},
        System::LibraryLoader::GetModuleHandleW,
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
};

#[derive(Default, Clone, Copy, PartialEq)]
pub struct View {
    pub crop: Option<[u32; 4]>,
    pub zoom: i32,
    pub x: i32,
    pub y: i32,
}

// 0 selects fit. Positive zoom is an integer magnification, negative
// zoom is the reciprocal of an integer. Ratios stay exact even at 1:3.
pub fn pixel_fit((w, h): (u32, u32), (cw, ch): (i32, i32)) -> i32 {
    if w == 0 || h == 0 {
        return 1;
    }
    let (cw, ch) = (cw.max(1) as u32, ch.max(1) as u32);
    if w <= cw && h <= ch {
        (cw / w).min(ch / h).min(32) as i32
    } else {
        -(w.div_ceil(cw).max(h.div_ceil(ch)) as i32)
    }
}
pub fn factor(zoom: i32) -> f32 {
    if zoom < 0 {
        1. / (-zoom as f32)
    } else {
        zoom as f32
    }
}
pub fn next_zoom(z: i32, dir: i32) -> i32 {
    match (z, dir > 0) {
        (-2, true) => 1,
        (1, false) => -2,
        (_, true) => (z + 1).min(32),
        (_, false) if z > -128 => z - 1,
        _ => z,
    }
}
pub fn dimensions(w: i32, h: i32, z: i32) -> (i32, i32, i32, i32) {
    if z > 0 {
        return (w, h, w * z, h * z);
    }
    let divisor = (-z).max(1);
    let (dw, dh) = ((w / divisor).max(1), (h / divisor).max(1));
    ((dw * divisor).min(w), (dh * divisor).min(h), dw, dh)
}

use crossterm::event::{KeyCode::*, KeyEvent, KeyModifiers};
use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use std::num::NonZeroIsize;

pub const COLS: u16 = 52;
pub struct Window {
    hwnd: HWND,
    bitmap: RgbaImage,
    view: View,
    screen: vt100::Parser,
    fonts: [HFONT; 2],
    font_size: i32,
    baseline_pad: [i32; 2],
    cw: i32,
    ch: i32,
    cols: u16,
    rows: u16,
    panel: i32,
    width: i32,
    height: i32,
    drag: Option<(i32, i32)>,
    side_drag: bool,
    dirty: bool,
    art_dirty: bool,
}
pub enum Action {
    Close,
    Drop(PathBuf),
    Resize,
    Key(KeyEvent),
    Tap(i32, i32, bool),
    Release,
    Pan(i32, i32),
    Wheel(i32, i32, i32),
    Fit,
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let handle = Win32WindowHandle::new(NonZeroIsize::new(self.hwnd as isize).unwrap());
        // The top-level HWND is owned until Drop on this thread.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}
unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_GETMINMAXINFO => {
            let limits = &mut *(lp as *mut MINMAXINFO);
            limits.ptMinTrackSize = POINT { x: 800, y: 640 };
            0
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
pub fn prepare_pixels(mut image: RgbaImage) -> RgbaImage {
    let w = image.width() as usize;
    image
        .par_chunks_mut(w * 4)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, p) in row.chunks_exact_mut(4).enumerate() {
                if p[3] < 255 {
                    let bg = if ((x / 12) ^ (y / 12)) & 1 == 0 {
                        49
                    } else {
                        76
                    };
                    let a = p[3] as u16;
                    for c in &mut p[..3] {
                        *c = ((*c as u16 * a + bg * (255 - a)) / 255) as u8;
                    }
                }
                p.swap(0, 2);
            }
        });

    image
}
fn color(c: vt100::Color, default: u32) -> u32 {
    match c {
        vt100::Color::Rgb(r, g, b) => u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16),
        vt100::Color::Idx(0) => 0,
        _ => default,
    }
}
fn xy(lp: isize) -> (i32, i32) {
    (lp as i16 as i32, (lp >> 16) as i16 as i32)
}
fn key(msg: &MSG) -> Option<KeyEvent> {
    let mut mods = KeyModifiers::empty();
    if unsafe { GetKeyState(VK_SHIFT as i32) } < 0 {
        mods |= KeyModifiers::SHIFT;
    }
    if unsafe { GetKeyState(VK_CONTROL as i32) } < 0 {
        mods |= KeyModifiers::CONTROL;
    }
    let shift = mods.contains(KeyModifiers::SHIFT);
    let vk = msg.wParam as u16;
    let code = match vk {
        VK_BACK => Backspace,
        VK_LEFT => Left,
        VK_RIGHT => Right,
        VK_UP => Up,
        VK_DOWN => Down,
        VK_HOME => Home,
        VK_ESCAPE => Esc,
        VK_RETURN => Enter,
        VK_DELETE => Delete,
        VK_INSERT => Insert,
        VK_SPACE => Char(' '),
        VK_TAB if shift => BackTab,
        VK_TAB => Tab,
        VK_F1 => F(1),
        VK_OEM_COMMA => Char(','),
        VK_OEM_PERIOD => Char('.'),
        VK_ADD => Char('+'),
        VK_SUBTRACT => Char('-'),
        0x41..=0x5a | 0x30..=0x39 => Char((vk as u8 as char).to_ascii_lowercase()),
        _ => return None,
    };
    Some(KeyEvent::new(code, mods))
}
impl Window {
    pub fn new() -> Result<Self> {
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let instance = GetModuleHandleW(null_mut());
            let class = w!("VibeDitherStudio22");
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: class,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                ..zeroed()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_ACCEPTFILES | WS_EX_APPWINDOW,
                class,
                w!("Vibe Dither  /  2.3"),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                1320,
                840,
                null_mut(),
                null_mut(),
                instance,
                null_mut(),
            );
            ensure!(
                !hwnd.is_null(),
                "Cannot open Vibe Dither: {}",
                std::io::Error::last_os_error()
            );
            timeBeginPeriod(1);
            ShowWindow(hwnd, SW_SHOWMAXIMIZED);
            let mut window = Self {
                hwnd,
                bitmap: RgbaImage::new(0, 0),
                view: View::default(),
                screen: vt100::Parser::default(),
                fonts: [null_mut(); 2],
                font_size: 0,
                baseline_pad: [0; 2],
                cw: 0,
                ch: 0,
                cols: COLS,
                rows: 40,
                panel: 0,
                width: 0,
                height: 0,
                drag: None,
                side_drag: false,
                dirty: true,
                art_dirty: true,
            };
            window.measure();
            Ok(window)
        }
    }
    pub fn cells(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }
    pub fn canvas(&self) -> (i32, i32) {
        ((self.width - self.panel).max(1), self.height.max(1))
    }
    pub fn fit(&self) -> i32 {
        pixel_fit(self.bitmap.dimensions(), self.canvas())
    }
    fn measure(&mut self) -> bool {
        unsafe {
            let mut rc: RECT = zeroed();
            GetClientRect(self.hwnd, &mut rc);
            if rc.right <= 0
                || rc.bottom <= 0
                || (self.width == rc.right && self.height == rc.bottom)
            {
                return false;
            }
            self.width = rc.right;
            self.height = rc.bottom;
            // Request only a logical font height. A forced width distorts
            // Cascadia Mono. Measure both weights, including their descenders.
            let height = (self.width / 104)
                .clamp(13, 22)
                .min((self.height / 54).max(13));
            if self.font_size != height {
                self.font_size = height;
                let dc = GetDC(self.hwnd);
                let mut metrics: [TEXTMETRICW; 2] = zeroed();
                for (i, font) in self.fonts.iter_mut().enumerate() {
                    if !font.is_null() {
                        DeleteObject(*font);
                    }
                    *font = CreateFontW(
                        -height,
                        0,
                        0,
                        0,
                        if i == 0 { 400 } else { 700 },
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET as u32,
                        0,
                        0,
                        CLEARTYPE_QUALITY as u32,
                        FIXED_PITCH as u32,
                        w!("Cascadia Mono"),
                    );
                    let original = SelectObject(dc, *font);
                    GetTextMetricsW(dc, &mut metrics[i]);
                    SelectObject(dc, original);
                }
                ReleaseDC(self.hwnd, dc);
                let ascent = metrics[0].tmAscent.max(metrics[1].tmAscent);
                let descent = metrics[0].tmDescent.max(metrics[1].tmDescent);
                self.cw = metrics[0]
                    .tmAveCharWidth
                    .max(metrics[1].tmAveCharWidth)
                    .max(6);
                self.ch = (ascent + descent + 2).max(height + 2);
                self.baseline_pad = metrics.map(|m| 1 + ascent - m.tmAscent);
            }
            self.panel = self.cw * i32::from(self.cols) + 16;
            self.rows = ((self.height - 16) / self.ch).max(22) as u16;
            self.dirty = true;
            self.art_dirty = true;
            true
        }
    }
    pub fn poll(&mut self, typing: bool) -> Option<Action> {
        if self.measure() {
            return Some(Action::Resize);
        }
        unsafe {
            let mut msg: MSG = zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                let (x, y) = xy(msg.lParam);
                match msg.message {
                    WM_QUIT => return Some(Action::Close),
                    WM_DROPFILES => {
                        let drop = msg.wParam as HDROP;
                        let mut path = vec![0; DragQueryFileW(drop, 0, null_mut(), 0) as usize + 1];
                        let len = DragQueryFileW(drop, 0, path.as_mut_ptr(), path.len() as u32);
                        DragFinish(drop);
                        return Some(Action::Drop(
                            OsString::from_wide(&path[..len as usize]).into(),
                        ));
                    }
                    WM_KEYDOWN => {
                        if let Some(k) = key(&msg) {
                            if !typing
                                || !matches!(k.code, Char(_))
                                || k.modifiers.contains(KeyModifiers::CONTROL)
                            {
                                return Some(Action::Key(k));
                            }
                        }
                        TranslateMessage(&msg);
                    }
                    WM_CHAR => {
                        if let Some(c) =
                            char::from_u32(msg.wParam as u32).filter(|v| !v.is_control())
                        {
                            return Some(Action::Key(KeyEvent::new(Char(c), KeyModifiers::NONE)));
                        }
                    }
                    WM_MOUSEWHEEL => {
                        let mut point = POINT { x, y };
                        ScreenToClient(self.hwnd, &mut point);
                        let delta = (msg.wParam >> 16) as i16;
                        return Some(Action::Wheel(
                            delta.signum() as i32,
                            point.x - self.panel,
                            point.y,
                        ));
                    }
                    WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                        SetCapture(self.hwnd);
                        if x < self.panel {
                            self.side_drag = true;
                            return Some(Action::Tap((x - 8) / self.cw, (y - 8) / self.ch, false));
                        }
                        if msg.message == WM_LBUTTONDBLCLK {
                            return Some(Action::Fit);
                        }
                        self.drag = Some((x, y));
                    }
                    WM_LBUTTONUP => {
                        self.drag = None;
                        self.side_drag = false;
                        ReleaseCapture();
                        return Some(Action::Release);
                    }
                    WM_MOUSEMOVE if msg.wParam & 1 == 1 => {
                        if self.side_drag {
                            return Some(Action::Tap((x - 8) / self.cw, (y - 8) / self.ch, true));
                        }
                        if let Some((ox, oy)) = self.drag {
                            self.drag = Some((x, y));
                            return Some(Action::Pan(x - ox, y - oy));
                        }
                    }
                    WM_PAINT => {
                        self.dirty = true;
                        self.art_dirty = true;
                        ValidateRect(self.hwnd, null_mut());
                    }
                    _ => {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
        None
    }
    pub fn show(&mut self, pixels: RgbaImage) {
        self.bitmap = pixels;
        self.art_dirty = true;
    }
    pub fn terminal(&mut self, parser: vt100::Parser) {
        self.screen = parser;
        self.dirty = true;
    }
    pub fn present(&mut self, view: View) {
        if self.view != view {
            self.view = view;
            self.art_dirty = true;
        }
        if !self.dirty && !self.art_dirty {
            return;
        }
        unsafe {
            let dc = GetDC(self.hwnd);
            if self.dirty {
                self.draw_panel(dc);
            }
            if self.art_dirty {
                self.draw_art(dc);
            }
            ReleaseDC(self.hwnd, dc);
        }
        self.dirty = false;
        self.art_dirty = false;
    }
    unsafe fn draw_panel(&self, dc: HDC) {
        // One blit per update. The only source for the panel is the VT screen.
        let mem = CreateCompatibleDC(dc);
        let back = CreateCompatibleBitmap(dc, self.panel, self.height);
        let old = SelectObject(mem, back);
        PatBlt(mem, 0, 0, self.panel, self.height, BLACKNESS);
        let old_font = SelectObject(mem, self.fonts[0]);
        let screen = self.screen.screen();
        let mut text = Vec::with_capacity(64);
        let spacing = [self.cw; 128];
        for row in 0..self.rows {
            let mut col = 0;
            while col < self.cols {
                let start = col;
                let Some(cell) = screen.cell(row, col) else {
                    break;
                };
                let style = |c: &vt100::Cell| (c.fgcolor(), c.bgcolor(), c.bold());
                let (fg, bg, bold) = style(cell);
                text.clear();
                while col < self.cols {
                    let Some(c) = screen.cell(row, col) else {
                        break;
                    };
                    if style(c) != (fg, bg, bold) {
                        break;
                    }
                    text.extend(
                        c.contents()
                            .chars()
                            .next()
                            .unwrap_or(' ')
                            .encode_utf16(&mut [0; 2])
                            .iter()
                            .copied(),
                    );
                    col += 1;
                }
                SetTextColor(mem, color(fg, 0xffffff));
                SetBkColor(mem, color(bg, 0));
                SelectObject(mem, self.fonts[bold as usize]);
                let x = 8 + i32::from(start) * self.cw;
                let y = 8 + i32::from(row) * self.ch;
                let rect = RECT {
                    left: x,
                    top: y,
                    right: 8 + i32::from(col) * self.cw,
                    bottom: y + self.ch,
                };
                ExtTextOutW(
                    mem,
                    x,
                    y + self.baseline_pad[bold as usize],
                    ETO_OPAQUE,
                    &rect,
                    text.as_ptr(),
                    text.len() as u32,
                    spacing.as_ptr(),
                );
            }
        }
        BitBlt(dc, 0, 0, self.panel, self.height, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old_font);
        SelectObject(mem, old);
        DeleteObject(back);
        DeleteDC(mem);
    }
    unsafe fn draw_art(&self, dc: HDC) {
        let save = SaveDC(dc);
        IntersectClipRect(dc, self.panel, 0, self.width, self.height);
        SetViewportOrgEx(dc, self.panel, 0, null_mut());
        let (cw, ch) = self.canvas();
        let (w, h) = (self.bitmap.width() as i32, self.bitmap.height() as i32);
        if w > 0 && h > 0 {
            let zoom = if self.view.zoom == 0 {
                self.fit()
            } else {
                self.view.zoom
            };
            let (sw, sh, dw, dh) = dimensions(w, h, zoom);
            let pos = |size: i32, img: i32, pan: i32| {
                if img <= size {
                    (size - img) / 2
                } else {
                    (size - img) / 2 + pan.clamp(-(img - size) / 2, (img - size) / 2)
                }
            };
            let (x, y) = (pos(cw, dw, self.view.x), pos(ch, dh, self.view.y));
            // Only clear letterboxing. Clearing the full surface between frames flickers.
            if dw < cw {
                PatBlt(dc, 0, 0, x, ch, BLACKNESS);
                PatBlt(dc, x + dw, 0, cw - x - dw, ch, BLACKNESS);
            }
            if dh < ch {
                PatBlt(dc, 0, 0, cw, y, BLACKNESS);
                PatBlt(dc, 0, y + dh, cw, ch - y - dh, BLACKNESS);
            }
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..zeroed()
            };
            SetStretchBltMode(dc, COLORONCOLOR);
            StretchDIBits(
                dc,
                x,
                y,
                dw,
                dh,
                0,
                0,
                sw,
                sh,
                self.bitmap.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            if let Some([left, top, bw, bh]) = self.view.crop {
                let edge = |n: u32, d: i32, src: i32| {
                    (n as i64 * d as i64 / src as i64).min(d as i64) as i32
                };
                let mut rect = RECT {
                    left: x + edge(left, dw, sw),
                    top: y + edge(top, dh, sh),
                    right: x + edge(left + bw, dw, sw),
                    bottom: y + edge(top + bh, dh, sh),
                };
                for rgb in [0x000000, 0x6dff3d, 0x6dff3d, 0x000000] {
                    if rect.right <= rect.left || rect.bottom <= rect.top {
                        break;
                    }
                    let brush = CreateSolidBrush(rgb);
                    FrameRect(dc, &rect, brush);
                    DeleteObject(brush);
                    InflateRect(&mut rect, -1, -1);
                }
            }
        } else {
            PatBlt(dc, 0, 0, cw, ch, BLACKNESS);
        }

        RestoreDC(dc, save);
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            for font in self.fonts {
                DeleteObject(font);
            }
            DestroyWindow(self.hwnd);
            timeEndPeriod(1);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zoom_is_exact_at_every_step() {
        assert_eq!(pixel_fit((1200, 800), (1332, 1000)), 1);
        assert_eq!(pixel_fit((640, 360), (1500, 900)), 2);
        assert_eq!(pixel_fit((3840, 2160), (1200, 800)), -4);
        for (a, b) in [
            (-4, -3),
            (-3, -2),
            (-2, 1),
            (1, 2),
            (2, 3),
            (3, 4),
            (31, 32),
        ] {
            assert_eq!(next_zoom(a, 1), b);
            assert_eq!(next_zoom(b, -1), a);
        }
        assert_eq!(dimensions(323, 241, 3), (323, 241, 969, 723));
        assert_eq!(dimensions(323, 241, -2), (322, 240, 161, 120));
        assert_eq!(dimensions(1920, 1080, -3), (1920, 1080, 640, 360));
    }
}
