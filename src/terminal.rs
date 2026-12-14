//! A PTY-backed terminal pane.
//!
//! Three defects from the previous version are fixed here.
//!
//! * **Per-cell text layout.** It called `painter.text` once per cell, with a
//!   fresh `String` allocation from `cell.contents()` each time. At 80 × 24
//!   that is 1 920 layout passes a frame; maximised it is ten times that, and
//!   the pane visibly stalls. Runs of cells sharing a colour are now batched
//!   into one draw call per run.
//! * **Bright colours.** Palette indices 8–15 were masked with `% 8`, so bold
//!   output rendered identically to normal.
//! * **Fixed cell metrics.** 8 × 16 pixels was hard-coded, so the grid did not
//!   match the font at any other size or scale factor. Metrics now come from
//!   the font itself.

use eframe::egui;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

/// Scrollback retained by the parser.
const SCROLLBACK: usize = 5_000;

pub struct Terminal {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    writer: Box<dyn Write + Send>,
    parser: Arc<Mutex<vt100::Parser>>,
    size: (u16, u16),
    font_size: f32,
    /// Set when the reader thread sees EOF, meaning the shell exited.
    finished: Arc<std::sync::atomic::AtomicBool>,
}

impl Terminal {
    pub fn new() -> Result<Self, String> {
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("Could not allocate a pseudo-terminal: {e}"))?;

        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let mut cmd = CommandBuilder::new(&shell);
        cmd.env("TERM", "xterm-256color");
        // Without this, programs that ask the terminal for its colour support
        // fall back to monochrome.
        cmd.env("COLORTERM", "truecolor");
        if let Ok(dir) = std::env::current_dir() {
            cmd.cwd(dir);
        }

        let child = pty
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("Could not start {shell}: {e}"))?;
        // The slave handle must be dropped or the shell never sees EOF when
        // the master closes, and the process lingers after the pane is shut.
        drop(pty.slave);

        let mut reader = pty
            .master
            .try_clone_reader()
            .map_err(|e| format!("Could not read from the terminal: {e}"))?;
        let writer = pty
            .master
            .take_writer()
            .map_err(|e| format!("Could not write to the terminal: {e}"))?;

        let parser = Arc::new(Mutex::new(vt100::Parser::new(24, 80, SCROLLBACK)));
        let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let thread_parser = parser.clone();
        let thread_finished = finished.clone();
        std::thread::Builder::new()
            .name("geoversegis-pty-reader".into())
            .spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut p) = thread_parser.lock() {
                                p.process(&buf[..n]);
                            }
                        }
                    }
                }
                thread_finished.store(true, std::sync::atomic::Ordering::Relaxed);
            })
            .map_err(|e| format!("Could not start the terminal reader thread: {e}"))?;

        Ok(Self {
            master: pty.master,
            child,
            writer,
            parser,
            size: (24, 80),
            font_size: 13.0,
            finished,
        })
    }

    pub fn has_exited(&self) -> bool {
        self.finished.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Cell size for the current font, measured rather than assumed.
    fn cell_size(&self, ui: &egui::Ui) -> egui::Vec2 {
        let font = egui::FontId::monospace(self.font_size);
        let width = ui.fonts(|f| f.glyph_width(&font, 'M')).max(1.0);
        let height = ui.fonts(|f| f.row_height(&font)).max(1.0);
        egui::Vec2::new(width, height)
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let cell = self.cell_size(ui);
        let available = ui.available_size();
        let rows = ((available.y / cell.y).floor() as u16).clamp(4, 500);
        let cols = ((available.x / cell.x).floor() as u16).clamp(20, 1000);

        if self.size != (rows, cols) {
            let _ = self.master.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
            if let Ok(mut p) = self.parser.lock() {
                p.set_size(rows, cols);
            }
            self.size = (rows, cols);
        }

        let (rect, response) = ui.allocate_exact_size(available, egui::Sense::click());
        if response.clicked() {
            response.request_focus();
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, egui::Color32::from_gray(16));

        let font = egui::FontId::monospace(self.font_size);
        if let Ok(parser) = self.parser.lock() {
            let screen = parser.screen();
            for row in 0..rows {
                // Batch each row into runs sharing a foreground and
                // background, so a line of plain output is one text call
                // instead of eighty.
                let mut run = String::new();
                let mut run_start = 0u16;
                let mut run_fg = egui::Color32::LIGHT_GRAY;
                let mut run_bg = egui::Color32::TRANSPARENT;

                let flush = |text: &mut String, start: u16, fg, bg| {
                    if text.is_empty() {
                        return;
                    }
                    let origin = rect.min + egui::vec2(start as f32 * cell.x, row as f32 * cell.y);
                    if bg != egui::Color32::TRANSPARENT {
                        painter.rect_filled(
                            egui::Rect::from_min_size(
                                origin,
                                egui::vec2(text.chars().count() as f32 * cell.x, cell.y),
                            ),
                            0.0,
                            bg,
                        );
                    }
                    if text.trim().is_empty() {
                        text.clear();
                        return;
                    }
                    painter.text(origin, egui::Align2::LEFT_TOP, &*text, font.clone(), fg);
                    text.clear();
                };

                for col in 0..cols {
                    let Some(c) = screen.cell(row, col) else {
                        continue;
                    };
                    let mut fg = to_color(c.fgcolor(), egui::Color32::from_gray(205));
                    let mut bg = to_color(c.bgcolor(), egui::Color32::TRANSPARENT);
                    if c.inverse() {
                        std::mem::swap(&mut fg, &mut bg);
                        if bg == egui::Color32::TRANSPARENT {
                            bg = egui::Color32::from_gray(205);
                        }
                    }
                    if c.bold() {
                        fg = brighten(fg);
                    }
                    if run.is_empty() {
                        run_start = col;
                        run_fg = fg;
                        run_bg = bg;
                    } else if fg != run_fg || bg != run_bg {
                        flush(&mut run, run_start, run_fg, run_bg);
                        run_start = col;
                        run_fg = fg;
                        run_bg = bg;
                    }
                    let contents = c.contents();
                    if contents.is_empty() {
                        run.push(' ');
                    } else {
                        run.push_str(&contents);
                    }
                }
                flush(&mut run, run_start, run_fg, run_bg);
            }

            if !screen.hide_cursor() {
                let (r, c) = screen.cursor_position();
                let origin =
                    rect.min + egui::vec2(c as f32 * cell.x, r as f32 * cell.y + cell.y - 2.0);
                let cursor_color = if response.has_focus() {
                    egui::Color32::from_rgb(120, 200, 255)
                } else {
                    egui::Color32::from_gray(110)
                };
                painter.rect_filled(
                    egui::Rect::from_min_size(origin, egui::vec2(cell.x, 2.0)),
                    0.0,
                    cursor_color,
                );
            }
        }

        if self.has_exited() {
            painter.text(
                rect.left_bottom() + egui::vec2(6.0, -4.0),
                egui::Align2::LEFT_BOTTOM,
                "shell exited — close and reopen the terminal to start a new one",
                egui::FontId::proportional(11.0),
                egui::Color32::from_rgb(230, 160, 120),
            );
            return;
        }

        if response.has_focus() {
            self.handle_input(ui);
        }
    }

    fn handle_input(&mut self, ui: &mut egui::Ui) {
        let events = ui.input(|i| i.events.clone());
        let mut bytes: Vec<u8> = Vec::new();
        for event in events {
            use egui::{Event, Key};
            match event {
                Event::Text(s) | Event::Paste(s) => bytes.extend_from_slice(s.as_bytes()),
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if modifiers.ctrl || modifiers.command {
                        // Ctrl-letter maps to the control code at the
                        // letter's position in the alphabet.
                        if let Some(c) = key_letter(key) {
                            bytes.push((c as u8 - b'a') + 1);
                        }
                    } else if modifiers.alt {
                        if let Some(c) = key_letter(key) {
                            bytes.push(0x1b);
                            bytes.push(c as u8);
                        }
                    } else {
                        bytes.extend_from_slice(match key {
                            Key::Enter => b"\r",
                            Key::Backspace => b"\x7f",
                            Key::Tab => b"\t",
                            Key::Escape => b"\x1b",
                            Key::ArrowUp => b"\x1b[A",
                            Key::ArrowDown => b"\x1b[B",
                            Key::ArrowRight => b"\x1b[C",
                            Key::ArrowLeft => b"\x1b[D",
                            Key::Home => b"\x1b[H",
                            Key::End => b"\x1b[F",
                            Key::PageUp => b"\x1b[5~",
                            Key::PageDown => b"\x1b[6~",
                            Key::Delete => b"\x1b[3~",
                            Key::Insert => b"\x1b[2~",
                            _ => b"",
                        });
                    }
                }
                _ => {}
            }
        }
        if !bytes.is_empty() {
            let _ = self.writer.write_all(&bytes);
            let _ = self.writer.flush();
        }
    }
}

fn key_letter(key: egui::Key) -> Option<char> {
    use egui::Key;
    Some(match key {
        Key::A => 'a',
        Key::B => 'b',
        Key::C => 'c',
        Key::D => 'd',
        Key::E => 'e',
        Key::F => 'f',
        Key::G => 'g',
        Key::H => 'h',
        Key::I => 'i',
        Key::J => 'j',
        Key::K => 'k',
        Key::L => 'l',
        Key::M => 'm',
        Key::N => 'n',
        Key::O => 'o',
        Key::P => 'p',
        Key::Q => 'q',
        Key::R => 'r',
        Key::S => 's',
        Key::T => 't',
        Key::U => 'u',
        Key::V => 'v',
        Key::W => 'w',
        Key::X => 'x',
        Key::Y => 'y',
        Key::Z => 'z',
        _ => return None,
    })
}

fn brighten(c: egui::Color32) -> egui::Color32 {
    let f = |v: u8| ((v as u16 * 5 / 4).min(255)) as u8;
    egui::Color32::from_rgba_unmultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
}

/// The xterm 256-colour palette.
fn to_color(c: vt100::Color, default: egui::Color32) -> egui::Color32 {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => egui::Color32::from_rgb(r, g, b),
        vt100::Color::Idx(i) => indexed(i),
    }
}

fn indexed(i: u8) -> egui::Color32 {
    // 0-7 normal, 8-15 bright. Masking with %8, as the previous version did,
    // threw the bright half away.
    const NORMAL: [(u8, u8, u8); 8] = [
        (0, 0, 0),
        (205, 49, 49),
        (13, 188, 121),
        (229, 229, 16),
        (36, 114, 200),
        (188, 63, 188),
        (17, 168, 205),
        (229, 229, 229),
    ];
    const BRIGHT: [(u8, u8, u8); 8] = [
        (102, 102, 102),
        (241, 76, 76),
        (35, 209, 139),
        (245, 245, 67),
        (59, 142, 234),
        (214, 112, 214),
        (41, 184, 219),
        (255, 255, 255),
    ];
    if i < 8 {
        let (r, g, b) = NORMAL[i as usize];
        egui::Color32::from_rgb(r, g, b)
    } else if i < 16 {
        let (r, g, b) = BRIGHT[(i - 8) as usize];
        egui::Color32::from_rgb(r, g, b)
    } else if i < 232 {
        // 6 × 6 × 6 colour cube.
        let v = i - 16;
        let level = |n: u8| if n == 0 { 0u8 } else { 55 + 40 * n };
        egui::Color32::from_rgb(level(v / 36), level((v / 6) % 6), level(v % 6))
    } else {
        // 24-step greyscale ramp.
        egui::Color32::from_gray(8u8.saturating_add(10u8.saturating_mul(i - 232)))
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
