//! IDLE — the Win32 editor that ships with the interpreter.
//!
//! Three things here are worth knowing before changing anything.
//!
//! **Syntax colouring runs the real lexer.** `paint` feeds a slice of the buffer
//! to [`crate::lexer::Token`] and colours each span, so the editor cannot drift
//! from the language: a keyword added to the lexer is highlighted the same day.
//! Comments are the one exception — `logos::skip`s them, so no token ever covers
//! one, and `paint` finds them as a `#` in a gap between spans.
//!
//! **A rich edit control counts a line break as one character.** `WM_GETTEXT`
//! hands back `\r\n`, but every selection offset is measured against an internal
//! buffer holding a single `\r`. So every routine here normalizes to `\n` first
//! and works in that coordinate system; getting it wrong colours the wrong text,
//! further out of place with each line.
//!
//! **Running a script must not block the UI.** The child runs on a worker thread
//! that posts back through an `nwg::Notice`, with its `Child` parked in a mutex so
//! *Stop* can kill it. The previous version called `Command::output()` on the UI
//! thread, so a script with an infinite loop froze the editor with no way out.

use logos::Logos;
use native_windows_gui as nwg;
use native_windows_gui::{CharEffects, CharFormat};
use std::cell::{Cell, RefCell};
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use winapi::shared::windef::{HGDIOBJ, HWND};
use winapi::um::wingdi::{GetTextFaceW, SelectObject};
use winapi::um::winuser::{
    GetDC, GetKeyState, InvalidateRect, ReleaseDC, SendMessageW, WM_SETREDRAW,
};

use crate::lexer::Token;

/// `EM_REPLACESEL`. Not in the `winapi` edit-control constants we pull in.
const EM_REPLACESEL: u32 = 0x00C2;

// Virtual key codes. Spelled out rather than imported so the shortcut table below
// reads as one block.
const VK_RETURN: u32 = 0x0D;
const VK_ESCAPE: u32 = 0x1B;
const VK_F5: u32 = 0x74;
const VK_OEM_PLUS: u32 = 0xBB;
const VK_OEM_MINUS: u32 = 0xBD;
const VK_0: u32 = 0x30;
const VK_F: u32 = 0x46;
const VK_L: u32 = 0x4C;
const VK_N: u32 = 0x4E;
const VK_O: u32 = 0x4F;
const VK_S: u32 = 0x53;

const MIN_FONT: u32 = 9;
const MAX_FONT: u32 = 36;
const DEFAULT_FONT: u32 = 17;
const INDENT: &str = "    ";

const STARTER: &str = "# Welcome to Blaze IDLE.\r\n\
                       # F5 runs this file. Shift+Alt+F reformats it.\r\n\
                       \r\n\
                       def greet(who) {\r\n\
                       \x20   return f\"Hello, {who}!\"\r\n\
                       }\r\n\
                       \r\n\
                       for name in [\"world\", \"Blaze\"] {\r\n\
                       \x20   print(greet(name))\r\n\
                       }\r\n";

/// A colour scheme. Both themes name every colour the editor can draw, so adding
/// one is a compile error until each theme answers for it.
#[derive(Clone, Copy)]
struct Theme {
    editor_bg: [u8; 3],
    output_bg: [u8; 3],
    text: [u8; 3],
    keyword: [u8; 3],
    control: [u8; 3],
    literal: [u8; 3],
    string: [u8; 3],
    number: [u8; 3],
    comment: [u8; 3],
    call: [u8; 3],
    muted: [u8; 3],
    failure: [u8; 3],
    success: [u8; 3],
}

/// Dracula theme. Premium dark aesthetic.
const DARK: Theme = Theme {
    editor_bg: [40, 42, 54],
    output_bg: [33, 34, 44],
    text: [248, 248, 242],
    keyword: [255, 121, 198],
    control: [189, 147, 249],
    literal: [139, 233, 253],
    string: [241, 250, 140],
    number: [255, 184, 108],
    comment: [98, 114, 164],
    call: [80, 250, 123],
    muted: [100, 102, 114],
    failure: [255, 85, 85],
    success: [80, 250, 123],
};

/// Catppuccin Latte. Soft, pastel light theme.
const LIGHT: Theme = Theme {
    editor_bg: [239, 241, 245],
    output_bg: [230, 233, 239],
    text: [76, 79, 105],
    keyword: [136, 57, 239],
    control: [210, 15, 57],
    literal: [30, 102, 245],
    string: [64, 160, 43],
    number: [254, 100, 11],
    comment: [120, 124, 146],
    call: [30, 102, 245],
    muted: [161, 165, 178],
    failure: [210, 15, 57],
    success: [64, 160, 43],
};

/// What a token is coloured as. Derived from the token itself, so the mapping is
/// exhaustive by construction.
#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Keyword,
    Control,
    Literal,
    Str,
    Number,
    Comment,
    Call,
    Plain,
}

impl Tone {
    fn color(self, theme: &Theme) -> [u8; 3] {
        match self {
            Tone::Keyword => theme.keyword,
            Tone::Control => theme.control,
            Tone::Literal => theme.literal,
            Tone::Str => theme.string,
            Tone::Number => theme.number,
            Tone::Comment => theme.comment,
            Tone::Call => theme.call,
            Tone::Plain => theme.text,
        }
    }
}

/// Declarations and bindings read one way, control flow another — the split
/// Python highlighters make, and the reason `if` and `def` are different colours.
fn tone_of(token: &Token) -> Tone {
    use Token::*;
    match token {
        KwDef | KwClass | KwImport | KwFrom | KwGlobal | KwNonlocal | KwAsync | KwNew
        | KwExtends | KwAs | KwWith | KwDel => Tone::Keyword,

        KwIf | KwElse | KwWhile | KwFor | KwIn | KwReturn | KwYield | KwAwait | KwTry
        | KwCatch | KwFinally | KwThrow | KwBreak | KwContinue | KwMatch | KwCase | KwAssert
        | KwAnd | KwOr | KwNot | KwIs => Tone::Control,

        KwTrue | KwFalse | KwNil | KwSuper => Tone::Literal,

        StringVal(_) | FStringVal(_) => Tone::Str,
        IntVal(_) | FloatVal(_) => Tone::Number,

        _ => Tone::Plain,
    }
}

/// Every coloured region of `slice`, as `(start, end, tone)` byte offsets.
///
/// Pure, so the awkward parts are testable without a window: that a `#` inside a
/// string is not a comment, that `f(x)` colours `f` as a call, and that `@name`
/// colours as a decorator.
fn color_spans(slice: &str) -> Vec<(usize, usize, Tone)> {
    let tokens: Vec<_> = Token::lexer(slice)
        .spanned()
        .filter_map(|(token, span)| token.ok().map(|t| (t, span)))
        .collect();

    let mut spans = Vec::with_capacity(tokens.len());
    let mut covered = vec![false; slice.len()];

    for (index, (token, span)) in tokens.iter().enumerate() {
        for byte in span.clone() {
            covered[byte] = true;
        }
        // An identifier is a call when a `(` follows it and a decorator when an
        // `@` precedes it. Neither is visible from the token alone.
        let tone = match token {
            Token::Identifier(_) => {
                let after = tokens.get(index + 1).map(|(t, _)| t);
                let before = index.checked_sub(1).and_then(|i| tokens.get(i)).map(|(t, _)| t);
                if matches!(before, Some(Token::At)) {
                    Tone::Control
                } else if matches!(after, Some(Token::LeftParen)) {
                    Tone::Call
                } else {
                    Tone::Plain
                }
            }
            other => tone_of(other),
        };
        if tone != Tone::Plain {
            spans.push((span.start, span.end, tone));
        }
    }

    // The lexer `skip`s comments, so no token span can cover one: a comment is
    // exactly a `#` that no span claimed. A `#` inside a string is claimed by
    // that string, which is what keeps `"# not a comment"` uncoloured.
    let bytes = slice.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'#' && !covered[i] {
            let mut end = i;
            while end < bytes.len() && bytes[end] != b'\n' {
                end += 1;
            }
            spans.push((i, end, Tone::Comment));
            i = end;
        }
        i += 1;
    }

    spans
}

fn char_format(color: [u8; 3], bold: bool) -> CharFormat {
    CharFormat {
        text_color: Some(color),
        effects: Some(if bold {
            CharEffects::BOLD
        } else {
            CharEffects::empty()
        }),
        ..Default::default()
    }
}

/// Byte offset → UTF-16 offset, or `None` when the text is ASCII and the two
/// agree. Built once per repaint: doing it per token is quadratic, which is
/// noticeable on a file of a few thousand lines.
fn utf16_map(text: &str) -> Option<Vec<u32>> {
    if text.is_ascii() {
        return None;
    }
    let mut map = Vec::with_capacity(text.len() + 1);
    let mut units = 0u32;
    for ch in text.chars() {
        // Every byte of a character maps to that character's start, so an offset
        // landing mid-character still resolves to somewhere the control can use.
        for _ in 0..ch.len_utf8() {
            map.push(units);
        }
        units += ch.len_utf16() as u32;
    }
    map.push(units);
    Some(map)
}

fn unit_at(map: &Option<Vec<u32>>, byte: usize) -> u32 {
    match map {
        Some(m) => m[byte.min(m.len() - 1)],
        None => byte as u32,
    }
}

/// The reverse: a control's character offset back to a byte offset.
fn byte_at(map: &Option<Vec<u32>>, unit: u32) -> usize {
    match map {
        Some(m) => m.partition_point(|u| *u < unit).min(m.len() - 1),
        None => unit as usize,
    }
}

fn ctrl_held() -> bool {
    unsafe { GetKeyState(0x11) < 0 }
}

fn shift_held() -> bool {
    unsafe { GetKeyState(0x10) < 0 }
}

fn alt_held() -> bool {
    unsafe { GetKeyState(0x12) < 0 }
}

/// The family GDI actually chose. A missing family is silently substituted rather
/// than refused, so asking for "Cascadia Mono" on a machine without it yields a
/// proportional fallback unless we check.
fn resolved_family(font: &nwg::Font) -> String {
    unsafe {
        let dc = GetDC(null_mut());
        let previous = SelectObject(dc, font.handle as HGDIOBJ);
        let mut buffer = [0u16; 64];
        let written = GetTextFaceW(dc, buffer.len() as i32, buffer.as_mut_ptr());
        SelectObject(dc, previous);
        ReleaseDC(null_mut(), dc);
        let len = (written.max(1) as usize - 1).min(buffer.len());
        String::from_utf16_lossy(&buffer[..len])
    }
}

fn monospace_font(size: u32) -> nwg::Font {
    for family in ["Cascadia Mono", "Consolas", "Courier New"] {
        let mut font = nwg::Font::default();
        let built = nwg::Font::builder()
            .family(family)
            .size(size)
            .build(&mut font)
            .is_ok();
        if built && resolved_family(&font).eq_ignore_ascii_case(family) {
            return font;
        }
    }
    let mut font = nwg::Font::default();
    let _ = nwg::Font::builder().family("Consolas").size(size).build(&mut font);
    font
}

/// What a finished run produced. Carried from the worker thread to the UI thread
/// through `Ui::result`.
#[derive(Default)]
struct RunResult {
    stdout: String,
    stderr: String,
    code: Option<i32>,
    millis: u128,
    spawn_error: Option<String>,
}

struct Menus {
    new_item: nwg::MenuItem,
    open_item: nwg::MenuItem,
    save_item: nwg::MenuItem,
    save_as_item: nwg::MenuItem,
    exit_item: nwg::MenuItem,
    format_item: nwg::MenuItem,
    check_item: nwg::MenuItem,
    run_item: nwg::MenuItem,
    stop_item: nwg::MenuItem,
    clear_item: nwg::MenuItem,
    dark_item: nwg::MenuItem,
    light_item: nwg::MenuItem,
    zoom_in_item: nwg::MenuItem,
    zoom_out_item: nwg::MenuItem,
    zoom_reset_item: nwg::MenuItem,
    reference_item: nwg::MenuItem,
    about_item: nwg::MenuItem,
}

struct Ui {
    window: nwg::Window,
    code: nwg::RichTextBox,
    output: nwg::RichTextBox,
    status: nwg::StatusBar,
    notice: nwg::Notice,
    open_dialog: nwg::FileDialog,
    save_dialog: nwg::FileDialog,
    menus: Menus,
    #[allow(dead_code)] // Kept alive: dropping it unhooks the resize handler.
    layout: nwg::GridLayout,

    font: RefCell<nwg::Font>,
    font_size: Cell<u32>,
    dark: Cell<bool>,
    file: RefCell<Option<PathBuf>>,
    dirty: Cell<bool>,
    /// Set while the editor is rewriting the buffer itself, so the change
    /// notification that follows is not mistaken for the user typing.
    quiet: Cell<bool>,
    /// Length at the last repaint. A small delta is a keystroke and repaints one
    /// line; a large one is a paste or a block delete and repaints everything.
    last_len: Cell<usize>,
    indent_pending: Cell<bool>,
    running: Cell<bool>,
    last_run: RefCell<String>,
    child: Arc<Mutex<Option<Child>>>,
    result: Arc<Mutex<Option<RunResult>>>,
}

impl Ui {
    fn theme(&self) -> Theme {
        if self.dark.get() {
            DARK
        } else {
            LIGHT
        }
    }

    fn code_hwnd(&self) -> HWND {
        self.code.handle.hwnd().unwrap_or(null_mut())
    }

    /// The buffer in the control's own coordinates: one character per line break.
    fn text(&self) -> String {
        self.code.text().replace("\r\n", "\n")
    }

    // -- Painting ----------------------------------------------------------

    /// Colour `text[from..to]`, where `text` is the whole normalized buffer.
    ///
    /// Redraw is suppressed for the duration: every colour change moves the
    /// selection, and without this the caret visibly rakes across the line on
    /// each keystroke.
    fn paint(&self, control: &nwg::RichTextBox, text: &str, from: usize, to: usize) {
        let theme = self.theme();
        let map = utf16_map(text);
        let hwnd = control.handle.hwnd().unwrap_or(null_mut());
        let selection = control.selection();

        unsafe { SendMessageW(hwnd, WM_SETREDRAW, 0, 0) };

        control.set_selection(unit_at(&map, from)..unit_at(&map, to));
        control.set_char_format(&char_format(theme.text, false));

        for (start, end, tone) in color_spans(&text[from..to]) {
            control.set_selection(unit_at(&map, from + start)..unit_at(&map, from + end));
            control.set_char_format(&char_format(tone.color(&theme), tone == Tone::Keyword));
        }

        control.set_selection(selection);
        unsafe {
            SendMessageW(hwnd, WM_SETREDRAW, 1, 0);
            InvalidateRect(hwnd, null_mut(), 1);
        }
    }

    fn repaint_all(&self) {
        let text = self.text();
        self.paint(&self.code, &text, 0, text.len());
        self.last_len.set(text.len());
    }

    /// Repaint only the line holding the caret. Correct only while no token
    /// spans a line break, which a triple-quoted string does -- so
    /// `on_text_changed` repaints everything in a file that has one.
    fn repaint_caret_line(&self) {
        let text = self.text();
        let map = utf16_map(&text);
        let caret = byte_at(&map, self.code.selection().start).min(text.len());
        let start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let end = text[caret..]
            .find('\n')
            .map(|i| caret + i)
            .unwrap_or(text.len());
        self.paint(&self.code, &text, start, end);
        self.last_len.set(text.len());
    }

    /// Colour a finished run's output: stderr and the trailing summary line stand
    /// out, everything the script printed stays plain.
    fn paint_output(&self, text: &str, spans: &[(usize, usize, [u8; 3])]) {
        let theme = self.theme();
        let map = utf16_map(text);
        let hwnd = self.output.handle.hwnd().unwrap_or(null_mut());
        unsafe { SendMessageW(hwnd, WM_SETREDRAW, 0, 0) };

        self.output.set_text(&text.replace('\n', "\r\n"));
        self.output.set_selection(0..unit_at(&map, text.len()));
        self.output.set_char_format(&char_format(theme.text, false));
        for (from, to, color) in spans {
            self.output
                .set_selection(unit_at(&map, *from)..unit_at(&map, *to));
            self.output.set_char_format(&char_format(*color, false));
        }
        self.output.set_selection(0..0);

        unsafe {
            SendMessageW(hwnd, WM_SETREDRAW, 1, 0);
            InvalidateRect(hwnd, null_mut(), 1);
        }
    }

    fn apply_theme(&self) {
        let theme = self.theme();
        self.code.set_background_color(theme.editor_bg);
        self.output.set_background_color(theme.output_bg);
        self.menus.dark_item.set_checked(self.dark.get());
        self.menus.light_item.set_checked(!self.dark.get());
        self.repaint_all();
        let last = self.last_run.borrow().clone();
        self.paint_output(&last, &[]);
    }

    fn apply_font(&self) {
        let font = monospace_font(self.font_size.get());
        self.code.set_font(Some(&font));
        self.output.set_font(Some(&font));
        *self.font.borrow_mut() = font;
        // WM_SETFONT resets the character formatting the colours live in.
        self.repaint_all();
    }

    // -- Status and title --------------------------------------------------

    fn title_name(&self) -> String {
        match self.file.borrow().as_ref() {
            Some(path) => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned()),
            None => "Untitled".to_string(),
        }
    }

    fn refresh_title(&self) {
        self.window.set_text(&format!(
            "{}{} - Blaze IDLE",
            self.title_name(),
            if self.dirty.get() { " *" } else { "" }
        ));
    }

    fn refresh_status(&self, note: Option<&str>) {
        let text = self.text();
        let map = utf16_map(&text);
        let caret = byte_at(&map, self.code.selection().start).min(text.len());
        let line_start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let line = text[..line_start].matches('\n').count() + 1;
        let column = text[line_start..caret].chars().count() + 1;
        let lines = text.lines().count().max(1);

        let note = note.map(str::to_string).unwrap_or_else(|| {
            if self.running.get() {
                "Running...".to_string()
            } else {
                "Ready".to_string()
            }
        });
        self.status.set_text(
            0,
            &format!(
                "  Ln {}, Col {}   |   {} lines   |   Blaze {}   |   {}",
                line,
                column,
                lines,
                env!("CARGO_PKG_VERSION"),
                note
            ),
        );
    }

    fn mark_dirty(&self, dirty: bool) {
        if self.dirty.get() != dirty {
            self.dirty.set(dirty);
            self.refresh_title();
        }
    }

    /// Replace the whole buffer without the change being read as user input.
    fn set_buffer(&self, text: &str) {
        self.quiet.set(true);
        self.code
            .set_text(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
        self.quiet.set(false);
        self.repaint_all();
    }

    // -- Files -------------------------------------------------------------

    /// Ask before throwing away unsaved work. `false` means the user backed out.
    fn confirm_discard(&self) -> bool {
        if !self.dirty.get() {
            return true;
        }
        let params = nwg::MessageParams {
            title: "Blaze IDLE",
            content: &format!("Save changes to {} first?", self.title_name()),
            buttons: nwg::MessageButtons::YesNoCancel,
            icons: nwg::MessageIcons::Warning,
        };
        match nwg::modal_message(&self.window, &params) {
            nwg::MessageChoice::Yes => self.save(false),
            nwg::MessageChoice::No => true,
            _ => false,
        }
    }

    fn new_file(&self) {
        if !self.confirm_discard() {
            return;
        }
        self.set_buffer("");
        *self.file.borrow_mut() = None;
        self.mark_dirty(false);
        self.refresh_title();
        self.refresh_status(None);
    }

    fn open_file(&self) {
        if !self.confirm_discard() {
            return;
        }
        if !self.open_dialog.run(Some(&self.window)) {
            return;
        }
        let Ok(chosen) = self.open_dialog.get_selected_item() else {
            return;
        };
        self.load(PathBuf::from(chosen));
    }

    fn load(&self, path: PathBuf) {
        match fs::read_to_string(&path) {
            Ok(contents) => {
                self.set_buffer(&contents);
                *self.file.borrow_mut() = Some(path);
                self.mark_dirty(false);
                self.refresh_title();
                self.refresh_status(Some("Opened"));
            }
            Err(error) => self.report("Open failed", &error.to_string()),
        }
    }

    /// Save, asking for a path when there is none or `force_prompt` is set.
    /// `false` means nothing was written.
    fn save(&self, force_prompt: bool) -> bool {
        let existing = self.file.borrow().clone();
        let path = match (existing, force_prompt) {
            (Some(path), false) => path,
            _ => {
                if !self.save_dialog.run(Some(&self.window)) {
                    return false;
                }
                let Ok(chosen) = self.save_dialog.get_selected_item() else {
                    return false;
                };
                let mut path = PathBuf::from(chosen);
                if path.extension().is_none() {
                    path.set_extension("bl");
                }
                path
            }
        };
        // The control hands back CRLF; write what the platform expects.
        match fs::write(&path, self.code.text()) {
            Ok(()) => {
                *self.file.borrow_mut() = Some(path);
                self.mark_dirty(false);
                self.refresh_title();
                self.refresh_status(Some("Saved"));
                true
            }
            Err(error) => {
                self.report("Save failed", &error.to_string());
                false
            }
        }
    }

    fn report(&self, title: &str, message: &str) {
        nwg::modal_error_message(&self.window, title, message);
    }

    // -- Language services -------------------------------------------------

    /// `blaze fmt` on the buffer. The formatter works on the token stream and
    /// guarantees the same stream back, so this cannot change what the program
    /// means — but it can only run on input that parses.
    fn format_document(&self) {
        let source = self.text();
        match crate::fmt::format(&source) {
            Ok(formatted) if formatted == source => self.refresh_status(Some("Already formatted")),
            Ok(formatted) => {
                self.set_buffer(&formatted);
                self.mark_dirty(true);
                self.refresh_status(Some("Formatted"));
            }
            Err(error) => self.refresh_status(Some(&format!("Cannot format: {}", error))),
        }
    }

    /// Parse without running, and put the caret on the first error.
    fn check_syntax(&self) {
        let source = self.text();
        match crate::parse_errors(&source) {
            None => self.refresh_status(Some("No syntax errors")),
            Some((line, column, offset)) => {
                let map = utf16_map(&source);
                let caret = unit_at(&map, offset.min(source.len()));
                self.code.set_selection(caret..caret);
                self.code.set_focus();
                self.refresh_status(Some(&format!("Syntax error at line {}, col {}", line, column)));
            }
        }
    }

    // -- Running -----------------------------------------------------------

    /// Save first, then run the file itself, so `import` resolves against the
    /// directory the script lives in. An unsaved buffer runs from a temporary
    /// file in the OS temp directory rather than beside the user's work.
    fn run_script(&self) {
        if self.running.get() {
            return;
        }
        let path = match self.file.borrow().clone() {
            Some(path) => {
                if self.dirty.get() && !self.save(false) {
                    return;
                }
                path
            }
            None => {
                let path = std::env::temp_dir().join("blaze_idle_scratch.bl");
                if let Err(error) = fs::write(&path, self.code.text()) {
                    self.report("Run failed", &error.to_string());
                    return;
                }
                path
            }
        };

        let directory = path
            .parent()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("blaze"));

        self.running.set(true);
        self.menus.stop_item.set_enabled(true);
        self.refresh_status(None);
        self.paint_output("Running...", &[(0, 10, self.theme().muted)]);

        let sender = self.notice.sender();
        let result_slot = self.result.clone();
        let child_slot = self.child.clone();

        thread::spawn(move || {
            let started = Instant::now();
            let spawned = Command::new(exe)
                .arg("run")
                .arg(&path)
                .current_dir(&directory)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();

            let result = match spawned {
                Err(error) => RunResult {
                    spawn_error: Some(error.to_string()),
                    ..Default::default()
                },
                Ok(mut child) => {
                    // Both pipes are drained concurrently: a script that fills the
                    // 64 KB buffer would otherwise block forever on its own write.
                    let mut out = child.stdout.take();
                    let mut err = child.stderr.take();
                    *child_slot.lock().unwrap() = Some(child);

                    let read_out = thread::spawn(move || {
                        let mut buffer = Vec::new();
                        if let Some(pipe) = out.as_mut() {
                            let _ = pipe.read_to_end(&mut buffer);
                        }
                        buffer
                    });
                    let read_err = thread::spawn(move || {
                        let mut buffer = Vec::new();
                        if let Some(pipe) = err.as_mut() {
                            let _ = pipe.read_to_end(&mut buffer);
                        }
                        buffer
                    });

                    // Polled rather than waited on, so `Stop` can take the lock
                    // and kill the child between checks.
                    let code = loop {
                        let finished = {
                            let mut guard = child_slot.lock().unwrap();
                            match guard.as_mut() {
                                Some(child) => child.try_wait().ok().flatten().map(|s| s.code()),
                                None => Some(None),
                            }
                        };
                        if let Some(code) = finished {
                            break code;
                        }
                        thread::sleep(Duration::from_millis(15));
                    };
                    *child_slot.lock().unwrap() = None;

                    RunResult {
                        stdout: String::from_utf8_lossy(&read_out.join().unwrap_or_default())
                            .into_owned(),
                        stderr: String::from_utf8_lossy(&read_err.join().unwrap_or_default())
                            .into_owned(),
                        code,
                        millis: started.elapsed().as_millis(),
                        spawn_error: None,
                    }
                }
            };

            *result_slot.lock().unwrap() = Some(result);
            sender.notice();
        });
    }

    fn stop_script(&self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(child) = guard.as_mut() {
                let _ = child.kill();
                self.refresh_status(Some("Stopping..."));
            }
        }
    }

    fn finish_run(&self) {
        let Some(result) = self.result.lock().unwrap().take() else {
            return;
        };
        self.running.set(false);
        self.menus.stop_item.set_enabled(false);

        let theme = self.theme();
        let mut text = String::new();
        let mut spans: Vec<(usize, usize, [u8; 3])> = Vec::new();

        if let Some(error) = &result.spawn_error {
            let line = format!("Could not start the interpreter: {}\n", error);
            spans.push((0, line.len(), theme.failure));
            text.push_str(&line);
            self.last_run.replace(text.clone());
            self.paint_output(&text, &spans);
            self.refresh_status(Some("Run failed"));
            return;
        }

        let stdout = result.stdout.replace("\r\n", "\n");
        let stderr = result.stderr.replace("\r\n", "\n");
        text.push_str(&stdout);

        if !stderr.is_empty() {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            let start = text.len();
            text.push_str(&stderr);
            if !text.ends_with('\n') {
                text.push('\n');
            }
            spans.push((start, text.len(), theme.failure));
        }

        let summary = match result.code {
            Some(0) => format!("Finished in {} ms", result.millis),
            Some(code) => format!("Exited with code {} after {} ms", code, result.millis),
            None => format!("Stopped after {} ms", result.millis),
        };
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        let start = text.len();
        text.push_str(&format!("--- {} ---", summary));
        let color = if result.code == Some(0) {
            theme.success
        } else {
            theme.muted
        };
        spans.push((start, text.len(), color));

        self.last_run.replace(text.clone());
        self.paint_output(&text, &spans);
        self.refresh_status(Some(&summary));
    }

    fn clear_output(&self) {
        self.last_run.replace(String::new());
        self.paint_output("", &[]);
        self.refresh_status(Some("Output cleared"));
    }

    // -- Editing -------------------------------------------------------------

    /// Carry the previous line's indentation onto a new one, adding a level after
    /// an opening brace.
    ///
    /// The control inserts the newline itself and nwg gives no way to intercept
    /// it, so this runs *after* the fact: `Enter` sets a flag and the change
    /// notification that follows does the work.
    fn auto_indent(&self) {
        let text = self.text();
        let map = utf16_map(&text);
        let caret = byte_at(&map, self.code.selection().start).min(text.len());
        let line_start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
        if caret != line_start {
            return; // Something other than a plain newline landed here.
        }
        let previous = text[..line_start.saturating_sub(1)]
            .rsplit('\n')
            .next()
            .unwrap_or("");
        let mut indent: String = previous
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        if previous.trim_end().ends_with('{') {
            indent.push_str(INDENT);
        }
        if indent.is_empty() {
            return;
        }
        self.insert(&indent);
    }

    fn insert(&self, text: &str) {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        wide.push(0);
        self.quiet.set(true);
        unsafe {
            SendMessageW(
                self.code_hwnd(),
                EM_REPLACESEL,
                1,
                wide.as_ptr() as isize,
            );
        }
        self.quiet.set(false);
    }

    fn zoom(&self, delta: i32) {
        let size = if delta == 0 {
            DEFAULT_FONT
        } else {
            (self.font_size.get() as i32 + delta).clamp(MIN_FONT as i32, MAX_FONT as i32) as u32
        };
        if size == self.font_size.get() {
            return;
        }
        self.font_size.set(size);
        self.apply_font();
        self.refresh_status(Some(&format!("Font size {}", size)));
    }

    fn on_text_changed(&self) {
        if self.quiet.get() {
            return;
        }
        self.mark_dirty(true);
        if self.indent_pending.replace(false) {
            self.auto_indent();
        }
        let text = self.text();
        // A keystroke touches one line; a paste or a block delete can touch any
        // number, and repainting only the caret's line would leave the rest stale.
        // So can typing in a file with a triple-quoted string: opening or
        // closing one recolours every line after it.
        let multiline = text.contains("\"\"\"") || text.contains("'''");
        if multiline || text.len().abs_diff(self.last_len.get()) > 2 {
            self.repaint_all();
        } else {
            self.repaint_caret_line();
        }
        self.refresh_status(None);
    }
}

/// Shortcuts, handled on key-down. nwg offers no accelerator table, and the
/// menu labels advertise these, so the two lists must stay in step.
fn handle_key(ui: &Rc<Ui>, key: u32) {
    let ctrl = ctrl_held();
    let shift = shift_held();
    let alt = alt_held();

    match key {
        VK_RETURN if !ctrl => ui.indent_pending.set(true),
        VK_F5 if shift => ui.stop_script(),
        VK_F5 => ui.run_script(),
        VK_ESCAPE if ui.running.get() => ui.stop_script(),
        VK_N if ctrl => ui.new_file(),
        VK_O if ctrl => ui.open_file(),
        VK_S if ctrl => {
            ui.save(shift);
        }
        VK_L if ctrl => ui.clear_output(),
        VK_F if shift && alt => ui.format_document(),
        VK_F if ctrl && shift => ui.check_syntax(),
        VK_OEM_PLUS if ctrl => ui.zoom(1),
        VK_OEM_MINUS if ctrl => ui.zoom(-1),
        VK_0 if ctrl => ui.zoom(0),
        _ => {}
    }
}

/// Open the editor, optionally on `open`.
pub fn run_idle(open: Option<PathBuf>) {
    nwg::init().expect("Failed to init Native Windows GUI");

    let mut ui_font = nwg::Font::default();
    let _ = nwg::Font::builder()
        .family("Segoe UI")
        .size(15)
        .build(&mut ui_font);
    let code_font = monospace_font(DEFAULT_FONT);

    let exe_dir = std::env::current_exe().unwrap_or_default();
    let exe_dir = exe_dir.parent().unwrap_or(std::path::Path::new(""));
    let icon_path = exe_dir.join("blaze.ico");
    let mut icon = Default::default();
    let has_icon = nwg::Icon::builder()
        .source_file(Some(icon_path.to_str().unwrap_or("blaze.ico")))
        .strict(false)
        .build(&mut icon)
        .is_ok();

    let mut window = Default::default();
    let mut builder = nwg::Window::builder()
        .size((1100, 760))
        .center(true)
        .title("Untitled - Blaze IDLE");
    if has_icon {
        builder = builder.icon(Some(&icon));
    }
    builder.build(&mut window).unwrap();

    // -- Menus --
    macro_rules! menu {
        ($parent:expr, $label:expr) => {{
            let mut item = Default::default();
            nwg::MenuItem::builder()
                .text($label)
                .parent($parent)
                .build(&mut item)
                .unwrap();
            item
        }};
    }
    macro_rules! separator {
        ($parent:expr) => {{
            let mut sep = Default::default();
            nwg::MenuSeparator::builder()
                .parent($parent)
                .build(&mut sep)
                .unwrap();
            sep
        }};
    }

    let mut file_menu = Default::default();
    nwg::Menu::builder()
        .text("&File")
        .parent(&window)
        .build(&mut file_menu)
        .unwrap();
    let new_item = menu!(&file_menu, "&New\tCtrl+N");
    let open_item = menu!(&file_menu, "&Open...\tCtrl+O");
    let save_item = menu!(&file_menu, "&Save\tCtrl+S");
    let save_as_item = menu!(&file_menu, "Save &As...\tCtrl+Shift+S");
    let _file_sep = separator!(&file_menu);
    let exit_item = menu!(&file_menu, "E&xit");

    let mut edit_menu = Default::default();
    nwg::Menu::builder()
        .text("&Edit")
        .parent(&window)
        .build(&mut edit_menu)
        .unwrap();
    let format_item = menu!(&edit_menu, "&Format Document\tShift+Alt+F");
    let check_item = menu!(&edit_menu, "&Check Syntax\tCtrl+Shift+F");

    let mut run_menu = Default::default();
    nwg::Menu::builder()
        .text("&Run")
        .parent(&window)
        .build(&mut run_menu)
        .unwrap();
    let run_item = menu!(&run_menu, "&Run Module\tF5");
    let stop_item = menu!(&run_menu, "&Stop\tShift+F5");
    let _run_sep = separator!(&run_menu);
    let clear_item = menu!(&run_menu, "&Clear Output\tCtrl+L");
    stop_item.set_enabled(false);

    let mut view_menu = Default::default();
    nwg::Menu::builder()
        .text("&View")
        .parent(&window)
        .build(&mut view_menu)
        .unwrap();
    let dark_item = menu!(&view_menu, "&Dark");
    let light_item = menu!(&view_menu, "&Light");
    let _view_sep = separator!(&view_menu);
    let zoom_in_item = menu!(&view_menu, "Zoom &In\tCtrl+=");
    let zoom_out_item = menu!(&view_menu, "Zoom &Out\tCtrl+-");
    let zoom_reset_item = menu!(&view_menu, "&Reset Zoom\tCtrl+0");

    let mut help_menu = Default::default();
    nwg::Menu::builder()
        .text("&Help")
        .parent(&window)
        .build(&mut help_menu)
        .unwrap();
    let reference_item = menu!(&help_menu, "Language &Reference");
    let about_item = menu!(&help_menu, "&About Blaze IDLE");

    // -- Dialogs --
    let mut open_dialog = Default::default();
    nwg::FileDialog::builder()
        .title("Open Blaze Script")
        .action(nwg::FileDialogAction::Open)
        .filters("Blaze Scripts(*.bl)|Any(*.*)")
        .build(&mut open_dialog)
        .unwrap();

    let mut save_dialog = Default::default();
    nwg::FileDialog::builder()
        .title("Save Blaze Script")
        .action(nwg::FileDialogAction::Save)
        .filters("Blaze Scripts(*.bl)|Any(*.*)")
        .build(&mut save_dialog)
        .unwrap();

    // -- Controls --
    // HSCROLL is what turns word wrap off; code should not reflow.
    let editor_flags = nwg::RichTextBoxFlags::VISIBLE
        | nwg::RichTextBoxFlags::VSCROLL
        | nwg::RichTextBoxFlags::HSCROLL
        | nwg::RichTextBoxFlags::AUTOVSCROLL
        | nwg::RichTextBoxFlags::AUTOHSCROLL
        | nwg::RichTextBoxFlags::TAB_STOP;

    let mut code = Default::default();
    nwg::RichTextBox::builder()
        .parent(&window)
        .flags(editor_flags)
        .text(STARTER)
        .font(Some(&code_font))
        .build(&mut code)
        .unwrap();

    let mut output = Default::default();
    nwg::RichTextBox::builder()
        .parent(&window)
        .flags(editor_flags)
        .text("")
        .font(Some(&code_font))
        .readonly(true)
        .build(&mut output)
        .unwrap();

    let mut status = Default::default();
    nwg::StatusBar::builder()
        .parent(&window)
        .font(Some(&ui_font))
        .text("  Ready")
        .build(&mut status)
        .unwrap();

    let mut notice = Default::default();
    nwg::Notice::builder()
        .parent(&window)
        .build(&mut notice)
        .unwrap();

    let layout = Default::default();
    nwg::GridLayout::builder()
        .parent(&window)
        .spacing(3)
        .margin([6, 6, 32, 6])
        .child_item(nwg::GridLayoutItem::new(&code, 0, 0, 1, 3))
        .child_item(nwg::GridLayoutItem::new(&output, 0, 3, 1, 1))
        .build(&layout)
        .unwrap();

    let ui = Rc::new(Ui {
        window,
        code,
        output,
        status,
        notice,
        open_dialog,
        save_dialog,
        layout,
        menus: Menus {
            new_item,
            open_item,
            save_item,
            save_as_item,
            exit_item,
            format_item,
            check_item,
            run_item,
            stop_item,
            clear_item,
            dark_item,
            light_item,
            zoom_in_item,
            zoom_out_item,
            zoom_reset_item,
            reference_item,
            about_item,
        },
        font: RefCell::new(code_font),
        font_size: Cell::new(DEFAULT_FONT),
        dark: Cell::new(true),
        file: RefCell::new(None),
        dirty: Cell::new(false),
        quiet: Cell::new(false),
        last_len: Cell::new(0),
        indent_pending: Cell::new(false),
        running: Cell::new(false),
        last_run: RefCell::new(String::new()),
        child: Arc::new(Mutex::new(None)),
        result: Arc::new(Mutex::new(None)),
    });

    ui.apply_theme();
    match open {
        Some(path) => ui.load(path),
        None => {
            ui.refresh_title();
            ui.refresh_status(None);
        }
    }

    let handler_ui = ui.clone();
    let handler = nwg::full_bind_event_handler(&ui.window.handle, move |event, data, handle| {
        use nwg::Event as E;
        let ui = &handler_ui;
        let menus = &ui.menus;

        match event {
            E::OnWindowClose if handle == ui.window.handle => {
                if let nwg::EventData::OnWindowClose(close) = data {
                    if !ui.confirm_discard() {
                        close.close(false);
                        return;
                    }
                }
                ui.stop_script();
                nwg::stop_thread_dispatch();
            }
            E::OnMinMaxInfo if handle == ui.window.handle => {
                if let nwg::EventData::OnMinMaxInfo(info) = data {
                    info.set_min_size(680, 460);
                }
            }
            E::OnNotice => ui.finish_run(),
            E::OnTextInput if handle == ui.code.handle => ui.on_text_changed(),
            E::OnKeyPress if handle == ui.code.handle => handle_key(ui, data.on_key()),
            E::OnKeyRelease | E::OnMousePress(_) if handle == ui.code.handle => {
                ui.on_text_changed();
                ui.refresh_status(None)
            }
            E::OnMenuItemSelected => {
                if handle == menus.new_item.handle {
                    ui.new_file();
                } else if handle == menus.open_item.handle {
                    ui.open_file();
                } else if handle == menus.save_item.handle {
                    ui.save(false);
                } else if handle == menus.save_as_item.handle {
                    ui.save(true);
                } else if handle == menus.exit_item.handle {
                    if ui.confirm_discard() {
                        ui.stop_script();
                        nwg::stop_thread_dispatch();
                    }
                } else if handle == menus.format_item.handle {
                    ui.format_document();
                } else if handle == menus.check_item.handle {
                    ui.check_syntax();
                } else if handle == menus.run_item.handle {
                    ui.run_script();
                } else if handle == menus.stop_item.handle {
                    ui.stop_script();
                } else if handle == menus.clear_item.handle {
                    ui.clear_output();
                } else if handle == menus.dark_item.handle {
                    ui.dark.set(true);
                    ui.apply_theme();
                } else if handle == menus.light_item.handle {
                    ui.dark.set(false);
                    ui.apply_theme();
                } else if handle == menus.zoom_in_item.handle {
                    ui.zoom(1);
                } else if handle == menus.zoom_out_item.handle {
                    ui.zoom(-1);
                } else if handle == menus.zoom_reset_item.handle {
                    ui.zoom(0);
                } else if handle == menus.reference_item.handle {
                    nwg::modal_info_message(&ui.window, "Blaze Language Reference", REFERENCE);
                } else if handle == menus.about_item.handle {
                    nwg::modal_info_message(
                        &ui.window,
                        "About Blaze IDLE",
                        &format!(
                            "Blaze IDLE {}\n\nThe editor that ships with the Blaze interpreter.\n\
                             Syntax colouring runs the language's own lexer, and Format Document\n\
                             runs `blaze fmt`, so both follow the language exactly.",
                            env!("CARGO_PKG_VERSION")
                        ),
                    );
                }
            }
            _ => {}
        }
    });

    nwg::dispatch_thread_events();
    nwg::unbind_event_handler(&handler);
}

const REFERENCE: &str = "\
Comments      # to end of line
Variables     x = 10        a, b = 1, 2
Functions     def f(x) { return x * 2 }
Classes       class P { def init(self, x) { self.x = x } }
Control       if / else, while, for i in range(10), match / case
Errors        try { ... } catch e { ... } finally { ... }
Generators    yield, yield from, gen.send / throw / close
Async         async def, await, import aio
Built-ins     print len range sorted map filter zip enumerate sum
Modules       sys math time random fs json net thread crypto
              sqlite ffi process aio";

#[cfg(test)]
mod tests {
    use super::*;

    fn toned(source: &str, tone: Tone) -> Vec<&str> {
        color_spans(source)
            .into_iter()
            .filter(|(_, _, t)| *t == tone)
            .map(|(start, end, _)| &source[start..end])
            .collect()
    }

    #[test]
    fn keywords_and_control_flow_are_told_apart() {
        let source = "def f(x) { if x { return 1 } }";
        assert_eq!(toned(source, Tone::Keyword), ["def"]);
        assert_eq!(toned(source, Tone::Control), ["if", "return"]);
    }

    #[test]
    fn a_hash_inside_a_string_is_not_a_comment() {
        let source = "x = \"# not a comment\"  # but this is";
        assert_eq!(toned(source, Tone::Comment), ["# but this is"]);
        assert_eq!(toned(source, Tone::Str), ["\"# not a comment\""]);
    }

    #[test]
    fn a_comment_stops_at_the_end_of_its_line() {
        let source = "a = 1  # first\nb = 2";
        assert_eq!(toned(source, Tone::Comment), ["# first"]);
        assert_eq!(toned(source, Tone::Number), ["1", "2"]);
    }

    /// The two judgements that cannot be made from a token on its own.
    #[test]
    fn calls_and_decorators_are_decided_by_their_neighbours() {
        assert_eq!(toned("print(total)", Tone::Call), ["print"]);
        assert!(toned("total", Tone::Call).is_empty());
        assert_eq!(toned("@property", Tone::Control), ["property"]);
    }

    #[test]
    fn an_ascii_buffer_needs_no_offset_map() {
        assert!(utf16_map("print(1)").is_none());
        assert_eq!(unit_at(&None, 5), 5);
    }

    /// A character outside the BMP is two UTF-16 units, so every offset after it
    /// shifts. Getting this wrong colours steadily further from the token.
    #[test]
    fn offsets_survive_astral_characters() {
        let source = "x = \"🔥\"  # fire";
        let map = utf16_map(source);
        assert!(map.is_some());

        let hash = source.find('#').unwrap();
        // Four bytes of emoji become two UTF-16 units, so the offset drops by two.
        assert_eq!(unit_at(&map, hash), hash as u32 - 2);
        assert_eq!(byte_at(&map, unit_at(&map, hash)), hash);
    }

    #[test]
    fn every_byte_of_a_character_maps_to_its_start() {
        let source = "é!";
        let map = utf16_map(source);
        assert_eq!(unit_at(&map, 0), 0);
        assert_eq!(unit_at(&map, 1), 0); // continuation byte
        assert_eq!(unit_at(&map, 2), 1);
    }
}
