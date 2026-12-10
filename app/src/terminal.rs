//! The embedded terminal panel, built like Zed's: alacritty_terminal parses
//! the shell's output into a cell grid and GPUI paints that grid directly,
//! so colors, cursor and selection match the editor rather than a WebView.
//!
//! PowerShell starts with editor-style syntax colors (commands, types,
//! strings, variables…) and Ctrl+click opens `path:line:col` references in
//! the user's editor, resolved against the prompt's directory.
use std::cell::RefCell;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, LazyLock, Mutex};

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color as AnsiColor, CursorShape, NamedColor, Processor, Rgb};
use futures::channel::mpsc;
use futures::StreamExt as _;
use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::ButtonVariants as _,
    h_flex,
    input::{InputEvent, Textarea, TextareaState},
    v_flex, Sizable as _,
};
use gpui_kit_assets::IconName as KitIcon;
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use regex::Regex;

use crate::backend::{self, AppHandle};
use crate::palette as c;
use crate::MONO;

const DEFAULT_FONT_SIZE: f32 = 13.;
const LINE_HEIGHT: f32 = 1.35;
const SCROLLBACK: usize = 10_000;
/// How far above a link to look for the prompt that names its directory.
const PROMPT_SCAN_ROWS: i32 = 2_000;

/// Output from the session's threads, coalesced on the UI thread.
enum Msg {
    Wakeup,
    Title(String),
    Exited,
}

/// Answers the terminal's queries (cursor position, device attributes) on
/// the PTY and forwards title changes. ConPTY waits on these replies.
#[derive(Clone)]
struct Listener {
    write_tx: std::sync::mpsc::Sender<Vec<u8>>,
    tx: mpsc::UnboundedSender<Msg>,
}

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        match event {
            TermEvent::PtyWrite(text) => {
                let _ = self.write_tx.send(text.into_bytes());
            }
            TermEvent::Title(title) => drop(self.tx.unbounded_send(Msg::Title(title))),
            TermEvent::ResetTitle => drop(self.tx.unbounded_send(Msg::Title(String::new()))),
            _ => {}
        }
    }
}

/// A live shell: its PTY, the parsed grid, and a handle to kill it.
struct Session {
    term: Arc<Mutex<Term<Listener>>>,
    write_tx: std::sync::mpsc::Sender<Vec<u8>>,
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.killer.kill();
    }
}

/// Where the grid was last painted, for mapping the mouse to cells.
#[derive(Clone, Copy)]
struct Layout {
    origin: Point<Pixels>,
    cell: Size<Pixels>,
}

#[derive(Clone, PartialEq)]
enum LinkTarget {
    File {
        path: PathBuf,
        row: Option<u32>,
        column: Option<u32>,
    },
    Url(String),
}

/// A Ctrl+hovered file or URL reference: its grid row, columns and target.
#[derive(Clone, PartialEq)]
struct Link {
    line: i32,
    start: usize,
    end: usize,
    target: LinkTarget,
}

/// Raised when the user closes the terminal or Ctrl+clicks a file or URL reference.
pub enum TerminalEvent {
    Close,
    ToggleMaximize,
    OpenLocation {
        path: PathBuf,
        row: Option<u32>,
        column: Option<u32>,
    },
    OpenUrl(String),
}

impl EventEmitter<TerminalEvent> for TerminalPanel {}

pub struct TerminalPanel {
    focus: FocusHandle,
    session: Option<Session>,
    workspace: String,
    #[allow(dead_code)]
    app: Option<AppHandle>,
    shell_profile: String,
    show_header: bool,
    label: String,
    title: String,
    exited: bool,
    error: Option<String>,
    font_size: f32,
    size: (usize, usize),
    layout: Rc<RefCell<Option<Layout>>>,
    selecting: bool,
    scroll_lines: f32,
    link: Option<Link>,
    search_highlight: Option<(i32, usize, usize)>,
    _pump: Option<Task<()>>,
}

impl TerminalPanel {
    pub fn with_profile(
        workspace: String,
        app: Option<AppHandle>,
        profile: &str,
        show_header: bool,
        font_size: f32,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            focus: cx.focus_handle(),
            session: None,
            workspace,
            app,
            shell_profile: profile.to_owned(),
            show_header,
            label: String::new(),
            title: String::new(),
            exited: false,
            error: None,
            font_size: clamp_font_size(font_size),
            size: (80, 24),
            layout: Rc::new(RefCell::new(None)),
            selecting: false,
            scroll_lines: 0.,
            link: None,
            search_highlight: None,
            _pump: None,
        };
        this.start(cx);
        this
    }

    pub fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let clamped = clamp_font_size(size);
        if (self.font_size - clamped).abs() > 0.01 {
            self.font_size = clamped;
            cx.notify();
        }
    }

    pub fn set_search_highlight(
        &mut self,
        hit: Option<(i32, usize, usize)>,
        cx: &mut Context<Self>,
    ) {
        self.search_highlight = hit;
        cx.notify();
    }

    pub fn find_in_scrollback(&self, query: &str) -> Vec<(i32, usize, usize)> {
        if query.trim().is_empty() {
            return Vec::new();
        }
        self.with_term(|term| {
            let top = -(term.grid().history_size() as i32);
            let bottom = term.grid().screen_lines() as i32 - 1;
            let mut rows = Vec::new();
            for line in top..=bottom {
                rows.push((line, row_text(term, Line(line))));
            }
            find_scrollback_matches(&rows, query)
        })
        .unwrap_or_default()
    }

    pub fn scroll_to_grid_line(&mut self, target_line: i32, cx: &mut Context<Self>) {
        self.with_term(|term| {
            let current_offset = term.grid().display_offset() as i32;
            let screen_rows = term.grid().screen_lines() as i32;
            let history_size = term.grid().history_size() as i32;
            let delta = scroll_delta_for_target_line(
                target_line,
                current_offset,
                screen_rows,
                history_size,
            );
            if delta != 0 {
                term.scroll_display(Scroll::Delta(delta));
            }
        });
        cx.notify();
    }

    pub fn tab_label(&self) -> String {
        if !self.title.is_empty() {
            self.title.clone()
        } else if !self.label.is_empty() {
            self.label.clone()
        } else {
            "Terminal".into()
        }
    }

    pub fn is_exited(&self) -> bool {
        self.exited
    }

    pub fn send_text(&self, text: &str) {
        self.write(text.as_bytes());
    }

    pub fn shell_profile(&self) -> &str {
        &self.shell_profile
    }

    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self.start(cx);
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// (Re)starts the shell in the workspace, replacing any running one.
    fn start(&mut self, cx: &mut Context<Self>) {
        self.session = None;
        self.exited = false;
        self.title.clear();
        match self.spawn(cx) {
            Ok(()) => self.error = None,
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    fn spawn(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let (program, args, label) = resolve_profile_shell(&self.shell_profile);
        self.label = label;
        let (cols, rows) = self.size;
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: rows as u16,
                cols: cols as u16,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("Couldn't open a terminal: {e}"))?;
        let mut cmd = CommandBuilder::new(&program);
        cmd.args(&args);
        if std::path::Path::new(&self.workspace).is_dir() {
            cmd.cwd(&self.workspace);
        }
        cmd.env("VELUM_SHELL", "1");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "Velum");
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("Couldn't start {program}: {e}"))?;
        drop(pair.slave);
        let killer = child.clone_killer();
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let mut writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let (write_tx, write_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::Builder::new()
            .name("velum-terminal-write".into())
            .spawn(move || {
                while let Ok(bytes) = write_rx.recv() {
                    if writer.write_all(&bytes).is_err() {
                        break;
                    }
                    while let Ok(more) = write_rx.try_recv() {
                        if writer.write_all(&more).is_err() {
                            return;
                        }
                    }
                    if writer.flush().is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;

        let (tx, mut rx) = mpsc::unbounded();
        let listener = Listener {
            write_tx: write_tx.clone(),
            tx: tx.clone(),
        };
        let config = Config {
            scrolling_history: SCROLLBACK,
            ..Config::default()
        };
        let term = Arc::new(Mutex::new(Term::new(
            config,
            &TermSize::new(cols, rows),
            listener,
        )));

        let parsed = term.clone();
        let output = tx.clone();
        std::thread::Builder::new()
            .name("velum-terminal-read".into())
            .spawn(move || {
                let mut parser: Processor = Processor::new();
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if let Ok(mut term) = parsed.lock() {
                                parser.advance(&mut *term, &buf[..n]);
                            }
                            if output.unbounded_send(Msg::Wakeup).is_err() {
                                break;
                            }
                        }
                    }
                }
                let _ = output.unbounded_send(Msg::Exited);
            })
            .map_err(|e| e.to_string())?;
        // ConPTY keeps its output pipe open after the shell exits, so the
        // exit is observed on the process rather than as EOF.
        std::thread::Builder::new()
            .name("velum-terminal-wait".into())
            .spawn(move || {
                let _ = child.wait();
                let _ = tx.unbounded_send(Msg::Exited);
            })
            .map_err(|e| e.to_string())?;

        self._pump = Some(cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                }
                let alive = this.update(cx, |this, cx| {
                    for msg in batch {
                        match msg {
                            Msg::Wakeup => {}
                            Msg::Title(title) => this.title = title,
                            Msg::Exited => this.exited = true,
                        }
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
        self.session = Some(Session {
            term,
            write_tx,
            master: pair.master,
            killer,
        });
        Ok(())
    }

    fn write(&self, bytes: &[u8]) {
        if let Some(session) = &self.session {
            let _ = session.write_tx.send(bytes.to_vec());
        }
    }

    /// Fits the PTY and grid to the painted area.
    fn resize(&mut self, cols: usize, rows: usize) {
        if self.size == (cols, rows) {
            return;
        }
        self.size = (cols, rows);
        if let Some(session) = &self.session {
            let _ = session.master.resize(PtySize {
                rows: rows as u16,
                cols: cols as u16,
                pixel_width: 0,
                pixel_height: 0,
            });
            if let Ok(mut term) = session.term.lock() {
                term.resize(TermSize::new(cols, rows));
            }
        }
    }

    fn with_term<R>(&self, f: impl FnOnce(&mut Term<Listener>) -> R) -> Option<R> {
        let session = self.session.as_ref()?;
        let mut term = session.term.lock().ok()?;
        Some(f(&mut term))
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let m = keystroke.modifiers;
        if self.exited {
            if keystroke.key == "enter" {
                self.start(cx);
                cx.stop_propagation();
            }
            return;
        }
        let key = keystroke.key.as_str();
        // Ctrl+C copies when text is selected (else it interrupts), Ctrl+V
        // pastes, Shift+PageUp/PageDown scroll the history.
        if m.control && !m.alt && (key == "c" || key == "insert") {
            let copied = self.with_term(|term| {
                let text = term.selection_to_string().filter(|t| !t.is_empty());
                if text.is_some() {
                    term.selection = None;
                }
                text
            });
            if let Some(Some(text)) = copied {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if m.shift {
                cx.stop_propagation();
                return;
            }
        }
        if (m.control && !m.alt && key == "v") || (m.shift && key == "insert") {
            self.paste(cx);
            cx.stop_propagation();
            return;
        }
        if m.shift && !m.control && (key == "pageup" || key == "pagedown") {
            let scroll = if key == "pageup" {
                Scroll::PageUp
            } else {
                Scroll::PageDown
            };
            self.with_term(|term| term.scroll_display(scroll));
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let app_cursor = self
            .with_term(|term| term.mode().contains(TermMode::APP_CURSOR))
            .unwrap_or(false);
        if let Some(bytes) = key_bytes(keystroke, app_cursor) {
            self.with_term(|term| {
                term.selection = None;
                term.scroll_display(Scroll::Bottom);
            });
            self.write(&bytes);
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let bracketed = self
            .with_term(|term| term.mode().contains(TermMode::BRACKETED_PASTE))
            .unwrap_or(false);
        if bracketed {
            self.write(format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).as_bytes());
        } else {
            self.write(text.as_bytes());
        }
    }

    /// The grid cell under `position`, and which half of it.
    fn grid_point(&self, position: Point<Pixels>) -> Option<(GridPoint, Side)> {
        let layout = (*self.layout.borrow())?;
        let (cols, rows) = self.size;
        let x = f32::from(position.x - layout.origin.x).max(0.) / f32::from(layout.cell.width);
        let y = f32::from(position.y - layout.origin.y).max(0.) / f32::from(layout.cell.height);
        let col = (x as usize).min(cols.saturating_sub(1));
        let row = (y as usize).min(rows.saturating_sub(1));
        let side = if x.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        let offset = self
            .with_term(|term| term.grid().display_offset())
            .unwrap_or(0);
        Some((
            GridPoint::new(Line(row as i32 - offset as i32), Column(col)),
            side,
        ))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let Some((point, side)) = self.grid_point(event.position) else {
            return;
        };
        if event.modifiers.control {
            if let Some(link) = self.link_at(point) {
                self.open_link(&link, cx);
                return;
            }
        }
        let kind = match event.click_count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        self.with_term(|term| term.selection = Some(Selection::new(kind, point, side)));
        self.selecting = true;
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some((point, side)) = self.grid_point(event.position) else {
            return;
        };
        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            self.with_term(|term| {
                if let Some(selection) = term.selection.as_mut() {
                    selection.update(point, side);
                }
            });
            cx.notify();
        }
        let link = if event.modifiers.control {
            self.link_at(point)
        } else {
            None
        };
        if link != self.link {
            self.link = link;
            cx.notify();
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.selecting = false;
        self.with_term(|term| {
            if term.selection.as_ref().is_some_and(|s| s.is_empty()) {
                term.selection = None;
            }
        });
        cx.notify();
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line_height = self
            .layout
            .borrow()
            .map(|l| l.cell.height)
            .unwrap_or(px(self.font_size * LINE_HEIGHT));
        self.scroll_lines +=
            f32::from(event.delta.pixel_delta(line_height).y) / f32::from(line_height);
        let lines = self.scroll_lines.trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scroll_lines -= lines as f32;
        let alternate = self
            .with_term(|term| {
                term.mode()
                    .contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
            })
            .unwrap_or(false);
        if alternate {
            // Full-screen apps (less, vim) scroll with arrow keys.
            let arrow: &[u8] = if lines > 0 { b"\x1bOA" } else { b"\x1bOB" };
            for _ in 0..lines.unsigned_abs() {
                self.write(arrow);
            }
        } else {
            self.with_term(|term| term.scroll_display(Scroll::Delta(lines)));
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The existing file or HTTP/HTTPS URL referenced under `point`, if any.
    fn link_at(&self, point: GridPoint) -> Option<Link> {
        let (text, base) = self.with_term(|term| {
            let text = row_text(term, point.line);
            let top = -(term.grid().history_size() as i32);
            let base = (top.max(point.line.0 - PROMPT_SCAN_ROWS)..=point.line.0)
                .rev()
                .find_map(|line| prompt_directory(&row_text(term, Line(line))));
            (text, base)
        })?;
        if let Some((start, end, url)) = find_url_candidates(&text)
            .into_iter()
            .find(|(s, e, _)| (*s..*e).contains(&point.column.0))
        {
            return Some(Link {
                line: point.line.0,
                start,
                end,
                target: LinkTarget::Url(url),
            });
        }
        let candidate = find_path_candidates(&text)
            .into_iter()
            .find(|c| (c.start..c.end).contains(&point.column.0))?;
        let base = base
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&self.workspace));
        let path = backend::resolve_terminal_path(Some(&base), &candidate.path)?;
        Some(Link {
            line: point.line.0,
            start: candidate.start,
            end: candidate.end,
            target: LinkTarget::File {
                path,
                row: candidate.line,
                column: candidate.column,
            },
        })
    }

    fn open_link(&self, link: &Link, cx: &mut Context<Self>) {
        match &link.target {
            LinkTarget::File { path, row, column } => {
                cx.emit(TerminalEvent::OpenLocation {
                    path: path.clone(),
                    row: *row,
                    column: *column,
                });
            }
            LinkTarget::Url(url) => {
                cx.emit(TerminalEvent::OpenUrl(url.clone()));
            }
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = if self.title.is_empty() {
            self.label.clone()
        } else {
            self.title.clone()
        };
        h_flex()
            .h(px(30.))
            .flex_none()
            .px_2()
            .gap_2()
            .bg(c::surface())
            .border_b_1()
            .border_color(c::border())
            .text_xs()
            .child(
                Icon::new(IconName::SquareTerminal)
                    .xsmall()
                    .text_color(c::accent()),
            )
            .child(div().text_color(c::text()).child(title))
            .child(
                div()
                    .text_color(c::text_placeholder())
                    .truncate()
                    .child(self.workspace.clone()),
            )
            .when(self.exited, |d| {
                d.child(
                    div()
                        .text_color(c::yellow())
                        .child("· exited — Enter restarts"),
                )
            })
            .child(div().flex_1())
            .child(
                Button::new("terminal-restart")
                    .ghost()
                    .xsmall()
                    .icon(KitIcon::RotateCcw)
                    .tooltip("Restart shell")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.start(cx);
                        this.focus.focus(window, cx);
                    })),
            )
            .child(
                Button::new("terminal-close")
                    .ghost()
                    .xsmall()
                    .icon(KitIcon::X)
                    .tooltip("Close terminal")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalEvent::Close))),
            )
    }
}

use gpui_component::{button::Button, Icon, IconName};

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let term = self.session.as_ref().map(|s| s.term.clone());
        let layout = self.layout.clone();
        let link = self.link.clone();
        let search_hit = self.search_highlight;
        let focused = self.focus.is_focused(window);
        let font_size_val = self.font_size;
        let palette = c::terminal_palette();
        let grid = canvas(
            move |bounds, window, cx| {
                let font_size = px(font_size_val);
                let text_system = window.text_system().clone();
                let font_id = text_system.resolve_font(&font(MONO));
                let cell_width = text_system
                    .advance(font_id, font_size, 'm')
                    .map(|s| s.width)
                    .unwrap_or(px(8.));
                let line_height = px((font_size_val * LINE_HEIGHT).round());
                let cols = ((f32::from(bounds.size.width) / f32::from(cell_width)) as usize).max(2);
                let rows =
                    ((f32::from(bounds.size.height) / f32::from(line_height)) as usize).max(1);
                *layout.borrow_mut() = Some(Layout {
                    origin: bounds.origin,
                    cell: size(cell_width, line_height),
                });
                entity.update(cx, |this, _| this.resize(cols, rows));
                let Some(term) = term else {
                    return Frame::default();
                };
                let metrics = GridMetrics {
                    cols,
                    rows,
                    cell_width,
                    line_height,
                };
                // Hold the PTY mutex only while copying grid cells; perform
                // DirectWrite text shaping outside the lock.
                let snapshot = {
                    let Ok(term) = term.lock() else {
                        return Frame::default();
                    };
                    snapshot_grid(&term, metrics, focused, link.as_ref(), search_hit, &palette)
                };
                shape_snapshot(snapshot, font_size, cell_width, window)
            },
            move |bounds, frame, window, cx| {
                let line_height = px((font_size_val * LINE_HEIGHT).round());
                for quad in frame.backgrounds {
                    window.paint_quad(fill(quad.0, quad.1));
                }
                if let Some((cursor, color)) = frame.cursor {
                    window.paint_quad(fill(cursor, color));
                }
                for (row, line) in frame.lines.into_iter().enumerate() {
                    let origin = point(bounds.origin.x, bounds.origin.y + line_height * row as f32);
                    let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
                }
                if let Some((cursor, color)) = frame.hollow_cursor {
                    window.paint_quad(outline(cursor, color, BorderStyle::Solid));
                }
            },
        )
        .size_full();

        let scrolled_up = self
            .with_term(|term| term.grid().display_offset() > 0)
            .unwrap_or(false);

        v_flex()
            .relative()
            .size_full()
            .bg(rgb(palette.background))
            .when(self.show_header, |d| d.child(self.header(cx)))
            .child(
                div()
                    .id("terminal-grid")
                    .flex_1()
                    .min_h_0()
                    .px_2()
                    .py_1()
                    .track_focus(&self.focus)
                    .key_context("Terminal")
                    .when(self.link.is_some(), |d| d.cursor_pointer())
                    .when(self.link.is_none(), |d| d.cursor_text())
                    .on_key_down(cx.listener(Self::key_down))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
                    .on_scroll(cx.listener(Self::scroll))
                    .when_some(self.error.clone(), |d, error| {
                        d.child(div().text_sm().text_color(c::red()).child(error))
                    })
                    .when(self.error.is_none(), |d| d.child(grid)),
            )
            .when(scrolled_up, |d| {
                d.child(
                    h_flex()
                        .id("terminal-jump-bottom")
                        .absolute()
                        .right_3()
                        .bottom_2()
                        .px_2()
                        .py_1()
                        .gap_1()
                        .rounded_full()
                        .border_1()
                        .border_color(c::border_strong())
                        .bg(c::surface())
                        .shadow_md()
                        .cursor_pointer()
                        .text_xs()
                        .text_color(c::text())
                        .hover(|s| s.bg(c::element_hover()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.with_term(|term| term.scroll_display(Scroll::Bottom));
                            cx.notify();
                        }))
                        .child(Icon::new(IconName::ArrowDown).xsmall())
                        .child("Bottom"),
                )
            })
    }
}

fn clamp_font_size(size: f32) -> f32 {
    if size.is_finite() {
        size.clamp(9., 28.)
    } else {
        DEFAULT_FONT_SIZE
    }
}

#[derive(Clone, Copy)]
struct GridMetrics {
    cols: usize,
    rows: usize,
    cell_width: Pixels,
    line_height: Pixels,
}

/// Unshaped row text, text runs, background quads, and cursor captured under
/// the PTY mutex so text shaping runs lock-free on the UI thread.
struct GridSnapshot {
    texts: Vec<String>,
    runs: Vec<Vec<TextRun>>,
    backgrounds: Vec<(Bounds<Pixels>, Hsla)>,
    cursor: Option<(Bounds<Pixels>, Hsla)>,
    hollow_cursor: Option<(Bounds<Pixels>, Hsla)>,
}

/// One frame's worth of shaped rows and quads ready to paint.
#[derive(Default)]
struct Frame {
    lines: Vec<ShapedLine>,
    backgrounds: Vec<(Bounds<Pixels>, Hsla)>,
    cursor: Option<(Bounds<Pixels>, Hsla)>,
    hollow_cursor: Option<(Bounds<Pixels>, Hsla)>,
}

fn snapshot_grid(
    term: &Term<Listener>,
    metrics: GridMetrics,
    focused: bool,
    link: Option<&Link>,
    search_hit: Option<(i32, usize, usize)>,
    palette: &c::TerminalPalette,
) -> GridSnapshot {
    let GridMetrics {
        cols,
        rows,
        cell_width,
        line_height,
    } = metrics;
    let content = term.renderable_content();
    let offset = content.display_offset as i32;
    let colors = content.colors;
    let cursor_point = content.cursor.point;
    let show_cursor = content.cursor.shape != CursorShape::Hidden && offset == 0;
    let mut backgrounds: Vec<(Bounds<Pixels>, Hsla)> = Vec::new();
    let mut cursor = None;
    let mut hollow_cursor = None;
    let mut texts: Vec<String> = vec![String::new(); rows];
    let mut runs: Vec<Vec<TextRun>> = vec![Vec::new(); rows];
    let default_bg: Hsla = rgb(palette.background).into();
    let selection_bg: Hsla = Hsla::from(rgb(palette.selection)).opacity(0.3);
    let cursor_color: Hsla = rgb(palette.cursor).into();

    for indexed in content.display_iter {
        let row = (indexed.point.line.0 + offset) as usize;
        let col = indexed.point.column.0;
        if row >= rows || col >= cols {
            continue;
        }
        let cell = indexed.cell;
        let flags = cell.flags;
        let mut fg = resolve(cell.fg, colors, palette);
        let mut bg = resolve(cell.bg, colors, palette);
        if flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if flags.contains(Flags::DIM) {
            fg = fg.opacity(0.7);
        }
        if flags.contains(Flags::HIDDEN) {
            fg = bg;
        }
        let is_cursor = show_cursor
            && focused
            && indexed.point == cursor_point
            && content.cursor.shape == CursorShape::Block;
        if is_cursor {
            fg = default_bg;
        }
        let selected = content.selection.is_some_and(|s| s.contains(indexed.point));
        let is_search_hit = search_hit.is_some_and(|(line, start, end)| {
            line == indexed.point.line.0 && (start..end).contains(&col)
        });
        let linked =
            link.is_some_and(|l| l.line == indexed.point.line.0 && (l.start..l.end).contains(&col));
        if linked {
            fg = cursor_color;
        }
        let x = cell_width * col as f32;
        let y = line_height * row as f32;
        let background = if is_search_hit {
            Some(c::yellow().opacity(0.4))
        } else if selected {
            Some(selection_bg)
        } else if bg != default_bg {
            Some(bg)
        } else {
            None
        };
        if let Some(color) = background {
            let origin = point(x, y);
            match backgrounds.last_mut() {
                // Extend the previous run of the same color on this row.
                Some((bounds, last))
                    if *last == color && bounds.origin.y == y && bounds.right() == x =>
                {
                    bounds.size.width += cell_width;
                }
                _ => backgrounds.push((Bounds::new(origin, size(cell_width, line_height)), color)),
            }
        }

        // One character per column keeps `force_width` aligned to the grid;
        // wide characters' spacer cells become spaces.
        let ch = if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            || cell.c == '\0'
        {
            ' '
        } else {
            cell.c
        };
        let text = &mut texts[row];
        let before = text.len();
        text.push(ch);
        if let Some(extra) = cell.zerowidth() {
            text.extend(extra.iter());
        }
        let len = text.len() - before;
        let mut run_font = font(MONO);
        if flags.contains(Flags::BOLD) {
            run_font.weight = FontWeight::BOLD;
        }
        if flags.contains(Flags::ITALIC) {
            run_font.style = FontStyle::Italic;
        }
        let underline =
            (linked || flags.intersects(Flags::ALL_UNDERLINES)).then(|| UnderlineStyle {
                thickness: px(1.),
                color: Some(fg),
                wavy: false,
            });
        let strikethrough = flags
            .contains(Flags::STRIKEOUT)
            .then(|| StrikethroughStyle {
                thickness: px(1.),
                color: Some(fg),
            });
        let row_runs = &mut runs[row];
        match row_runs.last_mut() {
            Some(last)
                if last.color == fg
                    && last.font == run_font
                    && last.underline == underline
                    && last.strikethrough == strikethrough =>
            {
                last.len += len;
            }
            _ => row_runs.push(TextRun {
                len,
                font: run_font,
                color: fg,
                background_color: None,
                underline,
                strikethrough,
            }),
        }
    }

    if show_cursor {
        let row = (cursor_point.line.0 + offset) as usize;
        let col = cursor_point.column.0;
        if row < rows && col < cols {
            let origin = point(cell_width * col as f32, line_height * row as f32);
            if !focused {
                hollow_cursor = Some((
                    Bounds::new(origin, size(cell_width, line_height)),
                    cursor_color,
                ));
            } else {
                let bounds = match content.cursor.shape {
                    CursorShape::Beam => Bounds::new(origin, size(px(2.), line_height)),
                    CursorShape::Underline => Bounds::new(
                        point(origin.x, origin.y + line_height - px(2.)),
                        size(cell_width, px(2.)),
                    ),
                    CursorShape::HollowBlock => {
                        hollow_cursor = Some((
                            Bounds::new(origin, size(cell_width, line_height)),
                            cursor_color,
                        ));
                        Bounds::default()
                    }
                    _ => Bounds::new(origin, size(cell_width, line_height)),
                };
                cursor = Some((bounds, cursor_color));
            }
        }
    }

    GridSnapshot {
        texts,
        runs,
        backgrounds,
        cursor,
        hollow_cursor,
    }
}

fn shape_snapshot(
    snapshot: GridSnapshot,
    font_size: Pixels,
    cell_width: Pixels,
    window: &mut Window,
) -> Frame {
    let text_system = window.text_system().clone();
    let lines = snapshot
        .texts
        .into_iter()
        .zip(snapshot.runs)
        .map(|(text, runs)| text_system.shape_line(text.into(), font_size, &runs, Some(cell_width)))
        .collect();
    Frame {
        lines,
        backgrounds: snapshot.backgrounds,
        cursor: snapshot.cursor,
        hollow_cursor: snapshot.hollow_cursor,
    }
}

/// Resolves a terminal cell color against the active theme's ANSI palette,
/// honoring explicit program overrides.
fn resolve(color: AnsiColor, colors: &Colors, palette: &c::TerminalPalette) -> Hsla {
    let rgb_of =
        |c: Rgb| -> Hsla { rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into() };
    match color {
        AnsiColor::Spec(c) => rgb_of(c),
        AnsiColor::Indexed(i) => colors[i as usize]
            .map(rgb_of)
            .unwrap_or_else(|| indexed(i, palette)),
        AnsiColor::Named(name) => {
            if let Some(c) = colors[name] {
                return rgb_of(c);
            }
            match name {
                NamedColor::Foreground | NamedColor::BrightForeground => {
                    rgb(palette.foreground).into()
                }
                NamedColor::Background => rgb(palette.background).into(),
                NamedColor::DimForeground => Hsla::from(rgb(palette.foreground)).opacity(0.7),
                NamedColor::Cursor => rgb(palette.cursor).into(),
                n if (n as usize) < 16 => rgb(palette.ansi[n as usize]).into(),
                // Dim variants of the 8 base colors.
                n => {
                    let base = (n as usize)
                        .saturating_sub(NamedColor::DimBlack as usize)
                        .min(7);
                    Hsla::from(rgb(palette.ansi[base])).opacity(0.7)
                }
            }
        }
    }
}

/// xterm's 256-color table: 16 theme ANSI colors, a 6×6×6 cube, then 24 grays.
fn indexed(i: u8, palette: &c::TerminalPalette) -> Hsla {
    let i = i as u32;
    let value = if i < 16 {
        palette.ansi[i as usize]
    } else if i < 232 {
        let n = i - 16;
        let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
        (level(n / 36) << 16) | (level((n / 6) % 6) << 8) | level(n % 6)
    } else {
        let g = 8 + (i - 232) * 10;
        (g << 16) | (g << 8) | g
    };
    rgb(value).into()
}

/// The visible text of one grid row, one character per column.
fn row_text(term: &Term<Listener>, line: Line) -> String {
    let grid = term.grid();
    if line.0 >= grid.screen_lines() as i32 || line.0 < -(grid.history_size() as i32) {
        return String::new();
    }
    let row = &grid[line];
    (0..grid.columns())
        .map(|col| {
            let cell = &row[Column(col)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                || cell.c == '\0'
            {
                ' '
            } else {
                cell.c
            }
        })
        .collect()
}

/// Bytes a key sends to the shell, as xterm encodes them.
fn key_bytes(keystroke: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    let m = keystroke.modifiers;
    let code = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.control as u8;
    let named = |s: String| Some(s.into_bytes());
    match keystroke.key.as_str() {
        "enter" => {
            return Some(if m.alt {
                b"\x1b\r".to_vec()
            } else {
                b"\r".to_vec()
            })
        }
        "backspace" => {
            return Some(match (m.control, m.alt) {
                (true, _) => b"\x08".to_vec(),
                (_, true) => b"\x1b\x7f".to_vec(),
                _ => b"\x7f".to_vec(),
            })
        }
        "tab" => {
            return Some(if m.shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            })
        }
        "escape" => return Some(b"\x1b".to_vec()),
        "space" if m.control => return Some(vec![0]),
        key @ ("up" | "down" | "right" | "left" | "home" | "end") => {
            let f = match key {
                "up" => 'A',
                "down" => 'B',
                "right" => 'C',
                "left" => 'D',
                "home" => 'H',
                _ => 'F',
            };
            return if code > 1 {
                named(format!("\x1b[1;{code}{f}"))
            } else if app_cursor {
                named(format!("\x1bO{f}"))
            } else {
                named(format!("\x1b[{f}"))
            };
        }
        key @ ("insert" | "delete" | "pageup" | "pagedown") => {
            let n = match key {
                "insert" => 2,
                "delete" => 3,
                "pageup" => 5,
                _ => 6,
            };
            return if code > 1 {
                named(format!("\x1b[{n};{code}~"))
            } else {
                named(format!("\x1b[{n}~"))
            };
        }
        key if key.len() >= 2 && key.starts_with('f') && key[1..].parse::<u8>().is_ok() => {
            let n: u8 = key[1..].parse().ok()?;
            return match n {
                1..=4 => {
                    let f = b"PQRS"[n as usize - 1] as char;
                    if code > 1 {
                        named(format!("\x1b[1;{code}{f}"))
                    } else {
                        named(format!("\x1bO{f}"))
                    }
                }
                5..=12 => {
                    let v = [15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5];
                    if code > 1 {
                        named(format!("\x1b[{v};{code}~"))
                    } else {
                        named(format!("\x1b[{v}~"))
                    }
                }
                _ => None,
            };
        }
        _ => {}
    }
    // Ctrl+letter → C0 control (AltGr arrives as Ctrl+Alt and types text).
    // Leave Ctrl+Shift+<letter> unhandled so IDE shortcuts (Palette, Search, etc.) fire.
    if m.control && !m.alt {
        let mut chars = keystroke.key.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            let byte = match ch.to_ascii_lowercase() {
                c @ 'a'..='z' if !m.shift => c as u8 & 0x1f,
                '@' | '2' => 0,
                '[' if !m.shift => 0x1b,
                '\\' if !m.shift => 0x1c,
                ']' if !m.shift => 0x1d,
                '^' | '6' => 0x1e,
                '_' | '-' => 0x1f,
                _ => return None,
            };
            return Some(vec![byte]);
        }
        return None;
    }
    let text = keystroke
        .key_char
        .clone()
        .or_else(|| (keystroke.key == "space").then(|| " ".into()))?;
    let mut bytes = Vec::new();
    if m.alt && !m.control {
        bytes.push(0x1b);
    }
    bytes.extend(text.into_bytes());
    Some(bytes)
}

/// Finds `http://` and `https://` URLs on a terminal line as `(start_col, end_col, url)`.
pub(crate) fn find_url_candidates(line: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset < line.len() {
        let rest = &line[offset..];
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let rel = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => break,
        };
        let start_byte = offset + rel;
        let tail = &line[start_byte..];
        let end_rel = tail
            .find(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | '<' | '>' | '`'))
            .unwrap_or(tail.len());
        let raw = tail[..end_rel].trim_end_matches(['.', ',', ';', ')', ']', '}']);
        if raw.len() > "https://".len() {
            let start_col = line[..start_byte].chars().count();
            let end_col = start_col + raw.chars().count();
            out.push((start_col, end_col, raw.to_owned()));
        }
        offset = start_byte + end_rel.max(1);
    }
    out
}

/// A file reference printed in terminal output, e.g. `src/app.ts:12:4`.
#[derive(Debug, PartialEq)]
pub(crate) struct PathCandidate {
    /// Column range of the whole reference.
    pub start: usize,
    pub end: usize,
    pub path: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

// Optional drive/relative/home prefix, folders, then a name with a letter-led
// extension (so `1.2.3` is not a path), then `:line:col` or `(line,col)`.
static PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:[A-Za-z]:[\\/]|\.{1,2}[\\/]|~[\\/])?(?:[\w.@+-]+[\\/])*[\w@+-][\w.@+-]*\.[A-Za-z]\w*(?::(\d+)(?::(\d+))?|\((\d+)(?:,\s*(\d+))?\))?")
        .expect("path pattern")
});
static PROMPT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^(?:PS )?([A-Za-z]:\\[^<>|"?*]*?)>"#).expect("prompt pattern"));

/// Every plausible file reference in a row; existence is checked separately.
pub(crate) fn find_path_candidates(text: &str) -> Vec<PathCandidate> {
    let col = |byte: usize| text[..byte].chars().count();
    PATH.captures_iter(text)
        .filter_map(|caps| {
            let whole = caps.get(0)?;
            // Part of a URL or a longer token (`https://x.com/a.js`, `a:b.c`).
            if text[..whole.start()]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || "_:/\\".contains(c))
            {
                return None;
            }
            let num = |i: usize| caps.get(i).and_then(|m| m.as_str().parse().ok());
            // The first `:N` or `(N` after the drive letter starts the suffix.
            let s = whole.as_str();
            let suffix = s.char_indices().find(|&(i, c)| {
                i > 1
                    && (c == ':' || c == '(')
                    && s[i + 1..].starts_with(|d: char| d.is_ascii_digit())
            });
            let path = suffix.map_or(s, |(i, _)| &s[..i]);
            Some(PathCandidate {
                start: col(whole.start()),
                end: col(whole.end()),
                path: path.to_owned(),
                line: num(1).or_else(|| num(3)),
                column: num(2).or_else(|| num(4)),
            })
        })
        .collect()
}

/// The working directory shown by a PowerShell (`PS C:\x>`) or cmd prompt.
pub(crate) fn prompt_directory(text: &str) -> Option<String> {
    PROMPT.captures(text).map(|caps| caps[1].to_owned())
}

fn resolve_profile_shell(profile: &str) -> (String, Vec<String>, String) {
    if profile == "bash" {
        let git_bash = [
            r"C:\Program Files\Git\bin\bash.exe",
            r"C:\Program Files\Git\usr\bin\bash.exe",
            r"C:\Program Files (x86)\Git\bin\bash.exe",
        ]
        .into_iter()
        .find(|p| std::path::Path::new(p).is_file());
        if let Some(p) = git_bash {
            return (
                p.to_owned(),
                vec!["--login".into(), "-i".into()],
                "Git Bash".into(),
            );
        }
        return (
            "bash.exe".into(),
            vec!["--login".into(), "-i".into()],
            "Bash".into(),
        );
    }
    backend::user_shell(profile, true)
}

struct TerminalTab {
    id: u64,
    panel: Entity<TerminalPanel>,
    _sub: Subscription,
    split: Option<(Entity<TerminalPanel>, Subscription)>,
    split_focused: bool,
}

/// Multi-tab bottom terminal dock hosting one or more persistent `TerminalPanel`
/// sessions (PowerShell, Git Bash, CMD) while bubbling up Ctrl+click links.
pub struct TerminalDock {
    workspace: String,
    app: Option<AppHandle>,
    font_size: f32,
    tabs: Vec<TerminalTab>,
    active: usize,
    next_id: u64,
    maximized: bool,
    find_open: bool,
    find_input: Entity<TextareaState>,
    _find_sub: Subscription,
    find_matches: Vec<(i32, usize, usize)>,
    find_current: usize,
}

impl EventEmitter<TerminalEvent> for TerminalDock {}

impl TerminalDock {
    pub fn new(
        workspace: String,
        app: Option<AppHandle>,
        font_size: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let find_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 1)
                .placeholder("Find in terminal output — Enter next, Shift+Enter prev")
        });
        let find_sub = cx.subscribe_in(
            &find_input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => this.run_find(cx),
                InputEvent::PressEnter { shift, .. } => this.step_find(!shift, cx),
                _ => {}
            },
        );
        let mut this = Self {
            workspace,
            app,
            font_size: clamp_font_size(font_size),
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            maximized: false,
            find_open: false,
            find_input,
            _find_sub: find_sub,
            find_matches: Vec::new(),
            find_current: 0,
        };
        this.add_tab("auto", None, cx);
        this
    }

    fn active_panel(&self) -> Option<Entity<TerminalPanel>> {
        let tab = self.tabs.get(self.active)?;
        if tab.split_focused {
            if let Some((split, _)) = &tab.split {
                return Some(split.clone());
            }
        }
        Some(tab.panel.clone())
    }

    fn set_split_focused(&mut self, split_focused: bool) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.split_focused = split_focused && tab.split.is_some();
        }
    }

    fn sync_split_focus_from_window(&mut self, window: &Window, cx: &App) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if let Some((split, _)) = &tab.split {
                if split.read(cx).focus_handle().is_focused(window) {
                    tab.split_focused = true;
                } else if tab.panel.read(cx).focus_handle().is_focused(window) {
                    tab.split_focused = false;
                }
            } else {
                tab.split_focused = false;
            }
        }
    }

    pub fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_split_focus_from_window(window, cx);
        self.find_open = !self.find_open;
        if self.find_open {
            self.find_input.update(cx, |s, cx| s.focus(window, cx));
            self.run_find(cx);
        } else {
            self.clear_find_highlight(cx);
            self.focus_active(window, cx);
        }
        cx.notify();
    }

    fn clear_find_highlight(&mut self, cx: &mut Context<Self>) {
        self.find_matches.clear();
        self.find_current = 0;
        for tab in &self.tabs {
            tab.panel
                .update(cx, |p, cx| p.set_search_highlight(None, cx));
            if let Some((split, _)) = &tab.split {
                split.update(cx, |p, cx| p.set_search_highlight(None, cx));
            }
        }
    }

    fn run_find(&mut self, cx: &mut Context<Self>) {
        let query = self.find_input.read(cx).value().to_string();
        let Some(panel) = self.active_panel() else {
            return;
        };
        self.find_matches = panel.read(cx).find_in_scrollback(&query);
        if self.find_matches.is_empty() {
            self.find_current = 0;
            panel.update(cx, |p, cx| p.set_search_highlight(None, cx));
        } else {
            self.find_current = self.find_matches.len() - 1;
            let hit = self.find_matches[self.find_current];
            panel.update(cx, |p, cx| {
                p.set_search_highlight(Some(hit), cx);
                p.scroll_to_grid_line(hit.0, cx);
            });
        }
        cx.notify();
    }

    fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.find_matches.is_empty() {
            self.run_find(cx);
            return;
        }
        let len = self.find_matches.len();
        self.find_current = if forward {
            (self.find_current + 1) % len
        } else if self.find_current == 0 {
            len - 1
        } else {
            self.find_current - 1
        };
        let hit = self.find_matches[self.find_current];
        if let Some(panel) = self.active_panel() {
            panel.update(cx, |p, cx| {
                p.set_search_highlight(Some(hit), cx);
                p.scroll_to_grid_line(hit.0, cx);
            });
        }
        cx.notify();
    }

    pub fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let clamped = clamp_font_size(size);
        if (self.font_size - clamped).abs() <= 0.01 {
            return;
        }
        self.font_size = clamped;
        for tab in &self.tabs {
            tab.panel.update(cx, |p, cx| p.set_font_size(clamped, cx));
            if let Some((split, _)) = &tab.split {
                split.update(cx, |p, cx| p.set_font_size(clamped, cx));
            }
        }
        cx.notify();
    }

    pub fn notify_theme_changed(&self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.panel.update(cx, |_, cx| cx.notify());
            if let Some((split, _)) = &tab.split {
                split.update(cx, |_, cx| cx.notify());
            }
        }
        cx.notify();
    }

    pub fn toggle_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        if tab.split.is_some() {
            tab.split = None;
            tab.split_focused = false;
            tab.panel.read(cx).focus_handle().focus(window, cx);
            cx.notify();
            return;
        }
        let id = tab.id;
        let profile = tab.panel.read(cx).shell_profile().to_owned();
        let workspace = self.workspace.clone();
        let app = self.app.clone();
        let font_size = self.font_size;
        let panel = cx
            .new(|cx| TerminalPanel::with_profile(workspace, app, &profile, false, font_size, cx));
        let sub = cx.subscribe(
            &panel,
            move |this, _, event: &TerminalEvent, cx| match event {
                TerminalEvent::Close => {
                    if let Some(t) = this.tabs.iter_mut().find(|t| t.id == id) {
                        t.split = None;
                        t.split_focused = false;
                        cx.notify();
                    }
                }
                TerminalEvent::OpenLocation { path, row, column } => {
                    cx.emit(TerminalEvent::OpenLocation {
                        path: path.clone(),
                        row: *row,
                        column: *column,
                    });
                }
                TerminalEvent::OpenUrl(url) => {
                    cx.emit(TerminalEvent::OpenUrl(url.clone()));
                }
                TerminalEvent::ToggleMaximize => {}
            },
        );
        panel.read(cx).focus_handle().focus(window, cx);
        tab.split = Some((panel, sub));
        tab.split_focused = true;
        cx.notify();
    }

    pub fn add_tab(&mut self, profile: &str, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let id = self.next_id;
        self.next_id += 1;
        let workspace = self.workspace.clone();
        let app = self.app.clone();
        let prof = profile.to_owned();
        let font_size = self.font_size;
        let panel =
            cx.new(|cx| TerminalPanel::with_profile(workspace, app, &prof, false, font_size, cx));
        let sub = cx.subscribe(
            &panel,
            move |this, _, event: &TerminalEvent, cx| match event {
                TerminalEvent::Close => {
                    if let Some(ix) = this.tabs.iter().position(|t| t.id == id) {
                        this.close_tab(ix, cx);
                    }
                }
                TerminalEvent::OpenLocation { path, row, column } => {
                    cx.emit(TerminalEvent::OpenLocation {
                        path: path.clone(),
                        row: *row,
                        column: *column,
                    });
                }
                TerminalEvent::OpenUrl(url) => {
                    cx.emit(TerminalEvent::OpenUrl(url.clone()));
                }
                TerminalEvent::ToggleMaximize => {}
            },
        );
        self.tabs.push(TerminalTab {
            id,
            panel: panel.clone(),
            _sub: sub,
            split: None,
            split_focused: false,
        });
        self.active = self.tabs.len() - 1;
        if let Some(window) = window {
            panel.read(cx).focus_handle().focus(window, cx);
        }
        cx.notify();
    }

    pub fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.active_panel() {
            panel.read(cx).focus_handle().focus(window, cx);
        }
    }

    pub fn send_input_to_active(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.active_panel() {
            panel.read(cx).send_text(text);
            panel.read(cx).focus_handle().focus(window, cx);
        }
    }

    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.tabs.iter().any(|t| {
            t.panel.read(cx).focus_handle().is_focused(window)
                || t.split
                    .as_ref()
                    .is_some_and(|(p, _)| p.read(cx).focus_handle().is_focused(window))
        })
    }

    pub fn set_workspace(&mut self, workspace: String) {
        self.workspace = workspace;
    }

    fn select_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.active = ix;
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    fn close_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() {
            return;
        }
        self.tabs.remove(ix);
        if self.tabs.is_empty() {
            cx.emit(TerminalEvent::Close);
            return;
        }
        if ix < self.active {
            self.active -= 1;
        } else if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        cx.notify();
    }

    fn restart_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_split_focus_from_window(window, cx);
        if let Some(panel) = self.active_panel() {
            panel.update(cx, |p, cx| p.restart(cx));
            panel.read(cx).focus_handle().focus(window, cx);
            cx.notify();
        }
    }
}

impl Render for TerminalDock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active_panes = self
            .tabs
            .get(self.active)
            .map(|t| (t.panel.clone(), t.split.as_ref().map(|(p, _)| p.clone())));
        let has_split = active_panes.as_ref().is_some_and(|(_, s)| s.is_some());
        let profile_btn = |id: &'static str, label: &'static str| {
            h_flex()
                .id(id)
                .px_1p5()
                .h(px(20.))
                .rounded_sm()
                .text_xs()
                .text_color(c::text_muted())
                .cursor_pointer()
                .hover(|s| s.bg(c::element_hover()).text_color(c::text()))
                .child(label)
        };

        v_flex()
            .size_full()
            .bg(c::editor_dark())
            .child(
                h_flex()
                    .h(px(30.))
                    .flex_none()
                    .px_2()
                    .gap_1()
                    .bg(c::surface())
                    .border_b_1()
                    .border_color(c::border())
                    .text_xs()
                    .child(
                        Icon::new(IconName::SquareTerminal)
                            .xsmall()
                            .text_color(c::accent()),
                    )
                    .child(
                        h_flex()
                            .id("terminal-tab-strip")
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .overflow_x_scroll()
                            .children(self.tabs.iter().enumerate().map(|(ix, tab)| {
                                let is_active = ix == self.active;
                                let panel = tab.panel.read(cx);
                                let label = format!("{}: {}", ix + 1, panel.tab_label());
                                let exited = panel.is_exited()
                                    || tab
                                        .split
                                        .as_ref()
                                        .is_some_and(|(p, _)| p.read(cx).is_exited());
                                h_flex()
                                    .id(("term-tab", tab.id))
                                    .h(px(22.))
                                    .px_2()
                                    .gap_1()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .when(is_active, |d| {
                                        d.bg(c::element_selected()).text_color(c::text())
                                    })
                                    .when(!is_active, |d| {
                                        d.text_color(c::text_muted()).hover(|s| {
                                            s.bg(c::element_hover()).text_color(c::text())
                                        })
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.select_tab(ix, window, cx);
                                    }))
                                    .child(label)
                                    .when(exited, |d| {
                                        d.child(div().text_color(c::yellow()).child("· exited"))
                                    })
                                    .child(
                                        div()
                                            .id(("term-tab-close", tab.id))
                                            .p_0p5()
                                            .rounded_sm()
                                            .text_color(c::text_placeholder())
                                            .hover(|s| s.bg(c::element()).text_color(c::text()))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.close_tab(ix, cx);
                                            }))
                                            .child(Icon::new(IconName::Close).xsmall()),
                                    )
                            })),
                    )
                    .child(profile_btn("term-add-ps", "+PS").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.add_tab("auto", Some(window), cx);
                        },
                    )))
                    .child(profile_btn("term-add-bash", "+Bash").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.add_tab("bash", Some(window), cx);
                        },
                    )))
                    .child(profile_btn("term-add-cmd", "+CMD").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.add_tab("cmd", Some(window), cx);
                        },
                    )))
                    .child(
                        Button::new("terminal-find-toggle")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Search)
                            .tooltip("Find in terminal output (Ctrl+Shift+F)")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_find(window, cx);
                            })),
                    )
                    .child(
                        div()
                            .rounded_sm()
                            .when(has_split, |d| d.bg(c::element_selected()))
                            .child(
                                Button::new("terminal-split-toggle")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Frame)
                                    .tooltip(if has_split {
                                        "Close split terminal pane"
                                    } else {
                                        "Split terminal right"
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_split(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        Button::new("terminal-maximize")
                            .ghost()
                            .xsmall()
                            .icon(if self.maximized {
                                IconName::Minimize
                            } else {
                                IconName::Maximize
                            })
                            .tooltip(if self.maximized {
                                "Restore terminal height"
                            } else {
                                "Maximize terminal height"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.maximized = !this.maximized;
                                cx.emit(TerminalEvent::ToggleMaximize);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("terminal-restart")
                            .ghost()
                            .xsmall()
                            .icon(KitIcon::RotateCcw)
                            .tooltip("Restart active shell")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.restart_active(window, cx);
                            })),
                    )
                    .child(
                        Button::new("terminal-close")
                            .ghost()
                            .xsmall()
                            .icon(KitIcon::X)
                            .tooltip("Close terminal dock")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalEvent::Close))),
                    ),
            )
            .when(self.find_open, |d| {
                let query_non_empty = !self.find_input.read(cx).value().trim().is_empty();
                let status = if self.find_matches.is_empty() {
                    if query_non_empty {
                        "No matches".to_owned()
                    } else {
                        String::new()
                    }
                } else {
                    format!("{} / {}", self.find_current + 1, self.find_matches.len())
                };
                d.child(
                    h_flex()
                        .h(px(30.))
                        .flex_none()
                        .px_2()
                        .gap_1p5()
                        .bg(c::surface())
                        .border_b_1()
                        .border_color(c::border())
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                this.toggle_find(window, cx);
                                cx.stop_propagation();
                            }
                        }))
                        .child(
                            Icon::new(IconName::Search)
                                .xsmall()
                                .text_color(c::text_placeholder()),
                        )
                        .child(
                            div()
                                .w(px(260.))
                                .rounded_sm()
                                .border_1()
                                .border_color(c::border_strong())
                                .bg(c::bg())
                                .px_1p5()
                                .child(
                                    Textarea::new(&self.find_input)
                                        .appearance(false)
                                        .bordered(false),
                                ),
                        )
                        .when(!status.is_empty(), |bar| {
                            bar.child(div().text_xs().text_color(c::text_muted()).child(status))
                        })
                        .child(
                            Button::new("term-find-prev")
                                .ghost()
                                .xsmall()
                                .label("Prev")
                                .on_click(cx.listener(|this, _, _, cx| this.step_find(false, cx))),
                        )
                        .child(
                            Button::new("term-find-next")
                                .ghost()
                                .xsmall()
                                .label("Next")
                                .on_click(cx.listener(|this, _, _, cx| this.step_find(true, cx))),
                        )
                        .child(div().flex_1())
                        .child(
                            Button::new("term-find-close")
                                .ghost()
                                .xsmall()
                                .icon(KitIcon::X)
                                .tooltip("Close find bar (Esc)")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_find(window, cx);
                                })),
                        ),
                )
            })
            .when_some(active_panes, |d, (primary, split)| {
                d.child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, _| this.set_split_focused(false)),
                                )
                                .child(primary),
                        )
                        .when_some(split, |row, secondary| {
                            row.child(div().w(px(1.)).h_full().bg(c::border())).child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, _| this.set_split_focused(true)),
                                    )
                                    .child(secondary),
                            )
                        }),
                )
            })
    }
}

/// Case-insensitive substring search across terminal scrollback rows, returning
/// `(grid_line, start_col, end_col)` in character column coordinates.
fn find_scrollback_matches(rows: &[(i32, String)], query: &str) -> Vec<(i32, usize, usize)> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let needle_cols = needle.chars().count();
    let mut hits = Vec::new();
    for (line, text) in rows {
        let lower = text.to_ascii_lowercase();
        let mut from = 0usize;
        while let Some(rel) = lower[from..].find(&needle) {
            let byte_pos = from + rel;
            let start_col = lower[..byte_pos].chars().count();
            hits.push((*line, start_col, start_col + needle_cols));
            from = byte_pos + needle.len();
        }
    }
    hits
}

/// Computes the `Scroll::Delta` needed to center `target_line` vertically in the terminal viewport.
fn scroll_delta_for_target_line(
    target_line: i32,
    current_offset: i32,
    screen_rows: i32,
    history_size: i32,
) -> i32 {
    let desired = (screen_rows / 2 - target_line).clamp(0, history_size.max(0));
    desired - current_offset
}

#[cfg(test)]
mod tests {
    // Not a glob: gpui's `test` macro would shadow the built-in `#[test]`.
    use super::{
        clamp_font_size, find_path_candidates, find_scrollback_matches, key_bytes,
        prompt_directory, resolve, scroll_delta_for_target_line, DEFAULT_FONT_SIZE,
    };
    use alacritty_terminal::term::color::Colors;
    use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor, Rgb};
    use gpui::{rgb, Hsla, Keystroke, Modifiers};

    #[test]
    fn finds_paths_with_positions() {
        let text = r"error at src/app.ts:12:4 and C:\work\lib.rs(7,2) see README.md";
        let found = find_path_candidates(text);
        let summary: Vec<_> = found
            .iter()
            .map(|c| (c.path.as_str(), c.line, c.column))
            .collect();
        assert_eq!(
            summary,
            [
                ("src/app.ts", Some(12), Some(4)),
                (r"C:\work\lib.rs", Some(7), Some(2)),
                ("README.md", None, None)
            ]
        );
        assert_eq!(&text[found[0].start..found[0].end], "src/app.ts:12:4");
    }

    #[test]
    fn skips_versions_urls_and_trailing_dots() {
        assert!(find_path_candidates("v0.7.65 and 1.2.3").is_empty());
        assert!(find_path_candidates("https://example.com/a.js").is_empty());
        let found = find_path_candidates("open ./main.rs.");
        assert_eq!(
            found.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
            ["./main.rs"]
        );
    }

    #[test]
    fn reads_prompt_directories() {
        assert_eq!(
            prompt_directory(r"PS C:\Users\me\proj> cargo build").as_deref(),
            Some(r"C:\Users\me\proj")
        );
        assert_eq!(
            prompt_directory(r"C:\Windows>dir").as_deref(),
            Some(r"C:\Windows")
        );
        assert_eq!(prompt_directory("   Compiling foo v0.1.0"), None);
    }

    fn key(key: &str, control: bool, alt: bool, shift: bool, ch: Option<&str>) -> Keystroke {
        Keystroke {
            modifiers: Modifiers {
                control,
                alt,
                shift,
                ..Default::default()
            },
            key: key.into(),
            key_char: ch.map(Into::into),
        }
    }

    #[test]
    fn encodes_keys_like_xterm() {
        assert_eq!(
            key_bytes(&key("c", true, false, false, None), false),
            Some(vec![3])
        );
        assert_eq!(key_bytes(&key("p", true, false, true, None), false), None);
        assert_eq!(
            key_bytes(&key("left", true, false, false, None), false),
            Some(b"\x1b[1;5D".to_vec())
        );
        assert_eq!(
            key_bytes(&key("up", false, false, false, None), true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            key_bytes(&key("a", false, false, false, Some("a")), false),
            Some(b"a".to_vec())
        );
        assert_eq!(
            key_bytes(&key("b", false, true, false, Some("b")), false),
            Some(b"\x1bb".to_vec())
        );
        assert_eq!(
            key_bytes(&key("enter", false, false, false, None), false),
            Some(b"\r".to_vec())
        );
    }

    #[test]
    fn clamps_terminal_font_size_bounds_and_non_finite() {
        assert_eq!(clamp_font_size(4.), 9.);
        assert_eq!(clamp_font_size(16.), 16.);
        assert_eq!(clamp_font_size(64.), 28.);
        assert_eq!(clamp_font_size(f32::NAN), DEFAULT_FONT_SIZE);
        assert_eq!(clamp_font_size(f32::INFINITY), DEFAULT_FONT_SIZE);
    }

    #[test]
    fn resolves_colors_from_active_terminal_palette_and_overrides() {
        let palette = crate::palette::TerminalPalette {
            ansi: [
                0x111111, 0xaa0000, 0x00aa00, 0xaaaa00, 0x0000aa, 0xaa00aa, 0x00aaaa, 0xcccccc,
                0x555555, 0xff0000, 0x00ff00, 0xffff00, 0x0000ff, 0xff00ff, 0x00ffff, 0xffffff,
            ],
            foreground: 0x383a42,
            background: 0xfafafa,
            selection: 0x4078f2,
            cursor: 0x4078f2,
        };
        let mut colors = Colors::default();
        assert_eq!(
            resolve(AnsiColor::Named(NamedColor::Background), &colors, &palette),
            Hsla::from(rgb(0xfafafa))
        );
        assert_eq!(
            resolve(AnsiColor::Named(NamedColor::Foreground), &colors, &palette),
            Hsla::from(rgb(0x383a42))
        );
        assert_eq!(
            resolve(AnsiColor::Indexed(1), &colors, &palette),
            Hsla::from(rgb(0xaa0000))
        );
        colors[1] = Some(Rgb {
            r: 0x12,
            g: 0x34,
            b: 0x56,
        });
        assert_eq!(
            resolve(AnsiColor::Indexed(1), &colors, &palette),
            Hsla::from(rgb(0x123456))
        );
    }

    #[test]
    fn detects_http_and_https_urls_in_terminal_lines() {
        let urls =
            super::find_url_candidates("Local: http://localhost:5173/ (docs: https://zed.dev).");
        assert_eq!(urls.len(), 2);
        assert_eq!(urls[0].2, "http://localhost:5173/");
        assert_eq!(urls[1].2, "https://zed.dev");
    }

    #[test]
    fn finds_scrollback_matches_and_centers_target_line() {
        let rows = vec![
            (-50, "WARN: retrying connection".to_owned()),
            (-49, "all clear".to_owned()),
            (3, "warn again: Warn!".to_owned()),
        ];
        let hits = find_scrollback_matches(&rows, "warn");
        assert_eq!(hits, vec![(-50, 0, 4), (3, 0, 4), (3, 12, 16)]);
        assert_eq!(scroll_delta_for_target_line(-50, 0, 24, 100), 62);
        assert_eq!(scroll_delta_for_target_line(20, 40, 24, 100), -40);
    }
}
