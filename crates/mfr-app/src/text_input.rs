//! Minimal, keyboard-first GPUI text input built directly on `gpui 0.3` primitives.
//!
//! The editing model ([`TextBuffer`]) is pure Rust (no GPUI types) so selection,
//! clipboard-adjacent editing, word motion, and undo/redo are unit-testable. The
//! [`TextInput`] entity wraps it with platform IME integration (`EntityInputHandler`),
//! soft-wrapped multi-line shaping, mouse selection, and structural events that the
//! outline editor (`editor.rs`) uses for Tab/Enter/Backspace paragraph semantics.

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, Hsla, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    SharedString, Style, TextAlign, TextRun, TextStyle, UTF16Selection, UnderlineStyle, Window, WrappedLine,
    actions, div, fill, point, prelude::*, px, relative, size,
};

actions!(
    text_input,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        Home,
        End,
        SelectHome,
        SelectEnd,
        DocStart,
        DocEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Enter,
        Tab,
        ShiftTab,
        MoveUp,
        MoveDown,
        ShowCharacterPalette,
    ]
);

/// Key context used by every [`TextInput`].
pub const KEY_CONTEXT: &str = "MfrTextInput";

/// Cmd on macOS (including browsers on a Mac), Ctrl elsewhere.
macro_rules! sec {
    ($k:literal) => {
        if crate::platform::is_mac() {
            concat!("cmd-", $k)
        } else {
            concat!("ctrl-", $k)
        }
    };
}

/// Registers the text-input key bindings. Call once at startup.
pub fn bind_keys(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("shift-backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("shift-home", SelectHome, ctx),
        KeyBinding::new("shift-end", SelectEnd, ctx),
        KeyBinding::new(sec!("a"), SelectAll, ctx),
        KeyBinding::new(sec!("c"), Copy, ctx),
        KeyBinding::new(sec!("x"), Cut, ctx),
        KeyBinding::new(sec!("v"), Paste, ctx),
        KeyBinding::new(sec!("z"), Undo, ctx),
        KeyBinding::new(sec!("shift-z"), Redo, ctx),
        KeyBinding::new("enter", Enter, ctx),
        KeyBinding::new("shift-enter", Enter, ctx),
        KeyBinding::new("tab", Tab, ctx),
        KeyBinding::new("shift-tab", ShiftTab, ctx),
        KeyBinding::new("alt-up", MoveUp, ctx),
        KeyBinding::new("alt-down", MoveDown, ctx),
    ]);
    if crate::platform::is_mac() {
        cx.bind_keys([
        KeyBinding::new("alt-left", WordLeft, ctx),
        KeyBinding::new("alt-right", WordRight, ctx),
        KeyBinding::new("alt-shift-left", SelectWordLeft, ctx),
        KeyBinding::new("alt-shift-right", SelectWordRight, ctx),
        KeyBinding::new("alt-backspace", DeleteWordLeft, ctx),
        KeyBinding::new("cmd-left", Home, ctx),
        KeyBinding::new("cmd-right", End, ctx),
        KeyBinding::new("cmd-shift-left", SelectHome, ctx),
        KeyBinding::new("cmd-shift-right", SelectEnd, ctx),
        KeyBinding::new("cmd-up", DocStart, ctx),
        KeyBinding::new("cmd-down", DocEnd, ctx),
        KeyBinding::new("ctrl-a", Home, ctx),
        KeyBinding::new("ctrl-e", End, ctx),
        KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, ctx),
        ]);
    } else {
        cx.bind_keys([
        KeyBinding::new("ctrl-left", WordLeft, ctx),
        KeyBinding::new("ctrl-right", WordRight, ctx),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, ctx),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, ctx),
        KeyBinding::new("ctrl-backspace", DeleteWordLeft, ctx),
        KeyBinding::new("ctrl-home", DocStart, ctx),
        KeyBinding::new("ctrl-end", DocEnd, ctx),
        KeyBinding::new("ctrl-y", Redo, ctx),
        ]);
    }
}

// ---------------------------------------------------------------------------
// Pure editing model
// ---------------------------------------------------------------------------

const MAX_HISTORY: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    content: String,
    selection: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Typing,
    Deleting,
    Other,
}

/// Pure text editing model: content, selection (byte offsets on char boundaries),
/// and a coalescing undo/redo history.
#[derive(Debug, Clone, Default)]
pub struct TextBuffer {
    content: String,
    selection: Range<usize>,
    reversed: bool,
    undo_stack: Vec<Snapshot>,
    redo_stack: Vec<Snapshot>,
    last_edit: Option<EditKind>,
}

impl TextBuffer {
    pub fn new(text: impl Into<String>) -> Self {
        let content = text.into();
        let end = content.len();
        Self {
            content,
            selection: end..end,
            ..Default::default()
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn selection(&self) -> Range<usize> {
        self.selection.clone()
    }

    pub fn cursor(&self) -> usize {
        if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        }
    }

    pub fn selected_text(&self) -> &str {
        &self.content[self.selection.clone()]
    }

    #[cfg(test)]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    #[cfg(test)]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Replaces the whole content programmatically, clamping the selection and clearing history.
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.content = text.into();
        let start = self.clamp(self.selection.start);
        let end = self.clamp(self.selection.end);
        self.selection = start.min(end)..end.max(start);
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_edit = None;
    }

    fn clamp(&self, offset: usize) -> usize {
        let mut o = offset.min(self.content.len());
        while o > 0 && !self.content.is_char_boundary(o) {
            o -= 1;
        }
        o
    }

    pub fn move_to(&mut self, offset: usize) {
        let o = self.clamp(offset);
        self.selection = o..o;
        self.reversed = false;
        self.last_edit = None;
    }

    pub fn select_to(&mut self, offset: usize) {
        let o = self.clamp(offset);
        if self.reversed {
            self.selection.start = o;
        } else {
            self.selection.end = o;
        }
        if self.selection.end < self.selection.start {
            self.reversed = !self.reversed;
            self.selection = self.selection.end..self.selection.start;
        }
        self.last_edit = None;
    }

    pub fn set_selection(&mut self, range: Range<usize>, reversed: bool) {
        let s = self.clamp(range.start);
        let e = self.clamp(range.end);
        self.selection = s.min(e)..e.max(s);
        self.reversed = reversed;
        self.last_edit = None;
    }

    pub fn select_all(&mut self) {
        self.selection = 0..self.content.len();
        self.reversed = false;
        self.last_edit = None;
    }

    pub fn prev_boundary(&self, offset: usize) -> usize {
        self.content[..self.clamp(offset)]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    pub fn next_boundary(&self, offset: usize) -> usize {
        let o = self.clamp(offset);
        self.content[o..]
            .chars()
            .next()
            .map_or(self.content.len(), |c| o + c.len_utf8())
    }

    /// Start of the previous word (skipping whitespace/punctuation first).
    pub fn prev_word_boundary(&self, offset: usize) -> usize {
        let o = self.clamp(offset);
        let mut chars = self.content[..o].char_indices().rev().peekable();
        while let Some(&(_, c)) = chars.peek() {
            if c.is_alphanumeric() {
                break;
            }
            chars.next();
        }
        let mut start = chars.peek().map_or(0, |&(i, _)| i);
        for (i, c) in chars {
            if !c.is_alphanumeric() {
                break;
            }
            start = i;
        }
        start
    }

    /// End of the next word (skipping whitespace/punctuation first).
    pub fn next_word_boundary(&self, offset: usize) -> usize {
        let o = self.clamp(offset);
        let mut end = o;
        let mut seen_word = false;
        for (i, c) in self.content[o..].char_indices() {
            if c.is_alphanumeric() {
                seen_word = true;
            } else if seen_word {
                return o + i;
            }
            end = o + i + c.len_utf8();
        }
        end
    }

    /// Range of the word under `offset` (for double-click selection).
    pub fn word_range_at(&self, offset: usize) -> Range<usize> {
        let o = self.clamp(offset);
        let start = self.content[..o]
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_alphanumeric())
            .last()
            .map_or(o, |(i, _)| i);
        let end = self.content[o..]
            .char_indices()
            .take_while(|(_, c)| c.is_alphanumeric())
            .last()
            .map_or(o, |(i, c)| o + i + c.len_utf8());
        start..end
    }

    /// Start of the hard line (after the previous `\n`) containing `offset`.
    pub fn line_start(&self, offset: usize) -> usize {
        let o = self.clamp(offset);
        self.content[..o].rfind('\n').map_or(0, |i| i + 1)
    }

    /// End of the hard line (before the next `\n`) containing `offset`.
    pub fn line_end(&self, offset: usize) -> usize {
        let o = self.clamp(offset);
        self.content[o..]
            .find('\n')
            .map_or(self.content.len(), |i| o + i)
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            content: self.content.clone(),
            selection: self.selection.clone(),
        }
    }

    fn push_undo(&mut self, snap: Snapshot) {
        self.undo_stack.push(snap);
        if self.undo_stack.len() > MAX_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    /// Replaces `range` (or the selection when `None`) with `text`, recording undo history.
    /// Consecutive single-character typing (and consecutive deletions) coalesce into one undo step.
    pub fn replace(&mut self, range: Option<Range<usize>>, text: &str) {
        let range = range.unwrap_or_else(|| self.selection.clone());
        let start = self.clamp(range.start);
        let end = self.clamp(range.end).max(start);
        let kind = if text.is_empty() {
            EditKind::Deleting
        } else if text.chars().count() == 1 && start == end && !text.contains(char::is_whitespace)
        {
            EditKind::Typing
        } else {
            EditKind::Other
        };
        if kind == EditKind::Other || self.last_edit != Some(kind) {
            let snap = self.snapshot();
            self.push_undo(snap);
        } else {
            self.redo_stack.clear();
        }
        self.content.replace_range(start..end, text);
        let caret = start + text.len();
        self.selection = caret..caret;
        self.reversed = false;
        self.last_edit = Some(kind);
    }

    /// Breaks typing coalescing so the next edit starts a fresh undo step.
    pub fn break_undo_group(&mut self) {
        self.last_edit = None;
    }

    pub fn undo(&mut self) -> bool {
        let Some(snap) = self.undo_stack.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.redo_stack.push(current);
        self.content = snap.content;
        self.selection = snap.selection;
        self.reversed = false;
        self.last_edit = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(snap) = self.redo_stack.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.undo_stack.push(current);
        self.content = snap.content;
        self.selection = snap.selection;
        self.reversed = false;
        self.last_edit = None;
        true
    }
}

fn offset_from_utf16(content: &str, offset: usize) -> usize {
    let mut utf8 = 0;
    let mut utf16 = 0;
    for ch in content.chars() {
        if utf16 >= offset {
            break;
        }
        utf16 += ch.len_utf16();
        utf8 += ch.len_utf8();
    }
    utf8
}

fn offset_to_utf16(content: &str, offset: usize) -> usize {
    let mut utf16 = 0;
    let mut utf8 = 0;
    for ch in content.chars() {
        if utf8 >= offset {
            break;
        }
        utf8 += ch.len_utf8();
        utf16 += ch.len_utf16();
    }
    utf16
}

// ---------------------------------------------------------------------------
// GPUI entity
// ---------------------------------------------------------------------------

/// Events emitted by [`TextInput`] for the parent editor to interpret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextInputEvent {
    /// Content changed through user editing.
    Changed,
    /// `Enter` pressed (only emitted for non-multiline inputs).
    Enter,
    /// `Tab` pressed (only when `capture_tab` is set).
    Tab,
    /// `Shift+Tab` pressed (only when `capture_tab` is set).
    ShiftTab,
    /// `Backspace` with an empty selection at offset 0.
    BackspaceAtStart,
    /// `Delete` with an empty selection at the end of the content.
    DeleteAtEnd,
    /// `Up` pressed on the first visual row.
    NavigateUp,
    /// `Down` pressed on the last visual row.
    NavigateDown,
    /// `Alt+Up` (move the owning item up).
    MoveUp,
    /// `Alt+Down` (move the owning item down).
    MoveDown,
    /// Undo pressed with no local history left.
    UndoUnhandled,
    /// Redo pressed with no local redo history left.
    RedoUnhandled,
}

/// Colors used to paint the input; the parent sets them from the active theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputColors {
    pub placeholder: Hsla,
    pub cursor: Hsla,
    pub selection: Hsla,
}

impl InputColors {
    /// Seamless "ink on paper" styling for inline editing directly on the US Letter canvas:
    /// muted pencil-grey placeholder, a crisp black caret, and a faint accent selection wash.
    /// The input paints no background or border of its own, so the sheet shows through.
    pub fn paper(accent: Hsla) -> Self {
        Self {
            placeholder: gpui::hsla(0., 0., 0.45, 0.55),
            cursor: gpui::hsla(0., 0., 0.07, 1.0),
            selection: accent.opacity(0.24),
        }
    }
}

impl Default for InputColors {
    fn default() -> Self {
        Self {
            placeholder: gpui::hsla(0., 0., 0.5, 0.6),
            cursor: gpui::hsla(0.55, 0.9, 0.6, 1.0),
            selection: gpui::hsla(0.55, 0.9, 0.6, 0.3),
        }
    }
}

struct LayoutLine {
    line: WrappedLine,
    start: usize,
    y: Pixels,
    rows: usize,
}

/// Shaped, wrapped layout from the last paint (positions are relative to the text origin).
struct InputLayout {
    lines: Vec<LayoutLine>,
    line_height: Pixels,
    is_placeholder: bool,
}

impl InputLayout {
    fn height(&self) -> Pixels {
        self.lines
            .last()
            .map_or(self.line_height, |l| l.y + self.line_height * l.rows as f32)
    }

    fn position_for_offset(&self, offset: usize) -> Point<Pixels> {
        if self.is_placeholder {
            return point(px(0.), px(0.));
        }
        for l in &self.lines {
            if offset >= l.start && offset <= l.start + l.line.len() {
                let p = l
                    .line
                    .position_for_index(offset - l.start, self.line_height)
                    .unwrap_or(point(px(0.), px(0.)));
                return point(p.x, p.y + l.y);
            }
        }
        point(px(0.), px(0.))
    }

    fn offset_for_point(&self, p: Point<Pixels>) -> usize {
        if self.is_placeholder || self.lines.is_empty() {
            return 0;
        }
        let entry = self
            .lines
            .iter()
            .find(|l| p.y < l.y + self.line_height * l.rows as f32)
            .unwrap_or_else(|| self.lines.last().expect("non-empty"));
        let max_y = self.line_height * entry.rows as f32 - px(1.);
        let local_y = (p.y - entry.y).max(px(0.)).min(max_y);
        let local = point(p.x.max(px(0.)), local_y);
        let idx = match entry
            .line
            .closest_index_for_position(local, self.line_height)
        {
            Ok(i) | Err(i) => i,
        };
        entry.start + idx.min(entry.line.len())
    }
}

/// A focused, themable, soft-wrapping text field.
pub struct TextInput {
    focus_handle: FocusHandle,
    buffer: TextBuffer,
    marked_range: Option<Range<usize>>,
    placeholder: SharedString,
    /// `Enter` inserts a newline instead of emitting [`TextInputEvent::Enter`].
    multiline: bool,
    /// `Tab`/`Shift+Tab` emit events instead of moving focus.
    capture_tab: bool,
    colors: InputColors,
    last_layout: Option<InputLayout>,
    last_bounds: Option<Bounds<Pixels>>,
    /// Height of the last painted layout; a change re-notifies observers so parents that
    /// reflow around the input (the paper canvas) can catch up on the next frame.
    last_height: Option<Pixels>,
    is_selecting: bool,
    /// Preferred x for vertical cursor motion.
    goal_x: Option<Pixels>,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInput {
    pub fn new(text: impl Into<String>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            buffer: TextBuffer::new(text),
            marked_range: None,
            placeholder: SharedString::default(),
            multiline: false,
            capture_tab: false,
            colors: InputColors::default(),
            last_layout: None,
            last_bounds: None,
            last_height: None,
            is_selecting: false,
            goal_x: None,
        }
    }

    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = text.into();
        self
    }

    pub fn multiline(mut self, multiline: bool) -> Self {
        self.multiline = multiline;
        self
    }

    pub fn capture_tab(mut self, capture: bool) -> Self {
        self.capture_tab = capture;
        self
    }

    pub fn text(&self) -> &str {
        self.buffer.text()
    }

    pub fn cursor(&self) -> usize {
        self.buffer.cursor()
    }

    /// Sets content programmatically (no `Changed` event; history reset).
    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        let text = text.into();
        if text != self.buffer.text() {
            self.buffer.set_text(text);
            self.marked_range = None;
            cx.notify();
        }
    }

    pub fn set_cursor(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.buffer.move_to(offset);
        self.goal_x = None;
        cx.notify();
    }

    /// Selects the whole content (used when a freshly inserted block holds starter text).
    pub fn select_all_text(&mut self, cx: &mut Context<Self>) {
        self.buffer.select_all();
        self.goal_x = None;
        cx.notify();
    }

    /// Wrapped content height measured during the last paint (`None` before first paint).
    pub fn content_height(&self) -> Option<Pixels> {
        self.last_height
    }

    pub fn set_colors(&mut self, colors: InputColors, cx: &mut Context<Self>) {
        if self.colors != colors {
            self.colors = colors;
            cx.notify();
        }
    }

    fn edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(TextInputEvent::Changed);
        cx.notify();
    }

    fn moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn move_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.move_to(offset);
        self.goal_x = None;
        self.moved(window, cx);
    }

    fn select_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.select_to(offset);
        self.goal_x = None;
        self.moved(window, cx);
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let sel = self.buffer.selection();
        let target = if sel.is_empty() {
            self.buffer.prev_boundary(self.buffer.cursor())
        } else {
            sel.start
        };
        self.move_to(target, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let sel = self.buffer.selection();
        let target = if sel.is_empty() {
            self.buffer.next_boundary(self.buffer.cursor())
        } else {
            sel.end
        };
        self.move_to(target, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.buffer.prev_boundary(self.buffer.cursor()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.buffer.next_boundary(self.buffer.cursor()), window, cx);
    }

    fn word_left(&mut self, _: &WordLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(
            self.buffer.prev_word_boundary(self.buffer.cursor()),
            window,
            cx,
        );
    }

    fn word_right(&mut self, _: &WordRight, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(
            self.buffer.next_word_boundary(self.buffer.cursor()),
            window,
            cx,
        );
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(
            self.buffer.prev_word_boundary(self.buffer.cursor()),
            window,
            cx,
        );
    }

    fn select_word_right(
        &mut self,
        _: &SelectWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(
            self.buffer.next_word_boundary(self.buffer.cursor()),
            window,
            cx,
        );
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.buffer.line_start(self.buffer.cursor()), window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.buffer.line_end(self.buffer.cursor()), window, cx);
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.buffer.line_start(self.buffer.cursor()), window, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.buffer.line_end(self.buffer.cursor()), window, cx);
    }

    fn doc_start(&mut self, _: &DocStart, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn doc_end(&mut self, _: &DocEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.buffer.text().len(), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.select_all();
        self.moved(window, cx);
    }

    /// Returns the offset one visual row above/below the cursor, or `None` at the boundary.
    fn vertical_target(&mut self, down: bool) -> Option<usize> {
        let layout = self.last_layout.as_ref()?;
        let pos = layout.position_for_offset(self.buffer.cursor());
        let goal = *self.goal_x.get_or_insert(pos.x);
        let lh = layout.line_height;
        let y = if down { pos.y + lh * 1.5 } else { pos.y - lh * 0.5 };
        if y < px(0.) || y >= layout.height() {
            return None;
        }
        Some(layout.offset_for_point(point(goal, y)))
    }

    fn vertical(&mut self, down: bool, select: bool, window: &mut Window, cx: &mut Context<Self>) {
        let goal = self.goal_x;
        match self.vertical_target(down) {
            Some(target) => {
                if select {
                    self.buffer.select_to(target);
                } else {
                    self.buffer.move_to(target);
                }
                self.goal_x = self.goal_x.or(goal);
                self.moved(window, cx);
            }
            None => {
                let edge = if down { self.buffer.text().len() } else { 0 };
                if select {
                    self.select_to(edge, window, cx);
                } else {
                    cx.emit(if down {
                        TextInputEvent::NavigateDown
                    } else {
                        TextInputEvent::NavigateUp
                    });
                    self.move_to(edge, window, cx);
                }
            }
        }
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        self.vertical(false, false, window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        self.vertical(true, false, window, cx);
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        self.vertical(false, true, window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        self.vertical(true, true, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        let sel = self.buffer.selection();
        if sel.is_empty() {
            let cursor = self.buffer.cursor();
            if cursor == 0 {
                cx.emit(TextInputEvent::BackspaceAtStart);
                return;
            }
            let prev = self.buffer.prev_boundary(cursor);
            self.buffer.replace(Some(prev..cursor), "");
        } else {
            self.buffer.replace(None, "");
        }
        self.edited(window, cx);
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        let sel = self.buffer.selection();
        if sel.is_empty() {
            let cursor = self.buffer.cursor();
            if cursor == 0 {
                cx.emit(TextInputEvent::BackspaceAtStart);
                return;
            }
            let prev = self.buffer.prev_word_boundary(cursor);
            self.buffer.break_undo_group();
            self.buffer.replace(Some(prev..cursor), "");
            self.buffer.break_undo_group();
        } else {
            self.buffer.replace(None, "");
        }
        self.edited(window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        let sel = self.buffer.selection();
        if sel.is_empty() {
            let cursor = self.buffer.cursor();
            if cursor >= self.buffer.text().len() {
                cx.emit(TextInputEvent::DeleteAtEnd);
                return;
            }
            let next = self.buffer.next_boundary(cursor);
            self.buffer.replace(Some(cursor..next), "");
        } else {
            self.buffer.replace(None, "");
        }
        self.edited(window, cx);
    }

    fn enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.buffer.replace(None, "\n");
            self.edited(window, cx);
        } else {
            cx.emit(TextInputEvent::Enter);
        }
    }

    fn tab(&mut self, _: &Tab, window: &mut Window, cx: &mut Context<Self>) {
        if self.capture_tab {
            cx.emit(TextInputEvent::Tab);
        } else {
            window.focus_next(cx);
        }
    }

    fn shift_tab(&mut self, _: &ShiftTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.capture_tab {
            cx.emit(TextInputEvent::ShiftTab);
        } else {
            window.focus_prev(cx);
        }
    }

    fn move_up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::MoveUp);
    }

    fn move_down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::MoveDown);
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.undo() {
            self.edited(window, cx);
        } else {
            cx.emit(TextInputEvent::UndoUnhandled);
        }
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.redo() {
            self.edited(window, cx);
        } else {
            cx.emit(TextInputEvent::RedoUnhandled);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.buffer.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.buffer.selected_text().to_string();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.buffer.replace(None, "");
            self.edited(window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = text.replace("\r\n", "\n");
            let text = if self.multiline {
                text
            } else {
                text.split_whitespace().collect::<Vec<_>>().join(" ")
            };
            self.buffer.break_undo_group();
            self.buffer.replace(None, &text);
            self.buffer.break_undo_group();
            self.edited(window, cx);
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn index_for_mouse(&self, position: Point<Pixels>) -> usize {
        match (self.last_bounds, self.last_layout.as_ref()) {
            (Some(bounds), Some(layout)) => layout.offset_for_point(position - bounds.origin),
            _ => self.buffer.text().len(),
        }
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let idx = self.index_for_mouse(event.position);
        match event.click_count {
            2 => {
                let range = self.buffer.word_range_at(idx);
                self.buffer.set_selection(range, false);
                self.moved(window, cx);
            }
            n if n >= 3 => {
                self.buffer.select_all();
                self.moved(window, cx);
            }
            _ => {
                self.is_selecting = true;
                if event.modifiers.shift {
                    self.select_to(idx, window, cx);
                } else {
                    self.move_to(idx, window, cx);
                }
            }
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            let idx = self.index_for_mouse(event.position);
            self.select_to(idx, window, cx);
        }
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let t = self.buffer.text();
        offset_to_utf16(t, range.start)..offset_to_utf16(t, range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let t = self.buffer.text();
        offset_from_utf16(t, range.start)..offset_from_utf16(t, range.end)
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.buffer.text()[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.buffer.selection()),
            reversed: self.buffer.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.range_from_utf16(&range_utf16);
        self.buffer.set_selection(range, false);
        self.moved(window, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.buffer.text().encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone());
        let text = if self.multiline {
            new_text.to_string()
        } else {
            new_text.replace('\n', " ")
        };
        self.buffer.replace(range, &text);
        self.marked_range = None;
        self.edited(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or_else(|| self.buffer.selection());
        self.buffer.replace(Some(range.clone()), new_text);
        self.marked_range = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        if let Some(sel) = new_selected_range_utf16 {
            let base = offset_to_utf16(self.buffer.text(), range.start);
            let len16 = new_text.encode_utf16().count();
            let r = base + sel.start.min(len16)..base + sel.end.min(len16);
            let r = self.range_from_utf16(&r);
            self.buffer.set_selection(r, false);
        }
        self.edited(window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        let start = layout.position_for_offset(range.start);
        let end = layout.position_for_offset(range.end);
        let end_x = if end.y == start.y { end.x } else { start.x };
        Some(Bounds::from_corners(
            bounds.origin + start,
            bounds.origin + point(end_x, start.y + layout.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_bounds?;
        let layout = self.last_layout.as_ref()?;
        let idx = layout.offset_for_point(p - bounds.origin);
        Some(offset_to_utf16(self.buffer.text(), idx))
    }
}

impl Render for TextInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::doc_start))
            .on_action(cx.listener(Self::doc_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::tab))
            .on_action(cx.listener(Self::shift_tab))
            .on_action(cx.listener(Self::move_up))
            .on_action(cx.listener(Self::move_down))
            .on_action(cx.listener(Self::show_character_palette))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextElement {
                input: cx.entity(),
            })
    }
}

// ---------------------------------------------------------------------------
// Custom element: shaping, wrapping, selection, and cursor painting
// ---------------------------------------------------------------------------

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    layout: Option<InputLayout>,
    selections: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
}

/// Display text + runs (placeholder when empty; IME marked range underlined).
fn display_runs(input: &TextInput, style: &TextStyle) -> (SharedString, Vec<TextRun>, bool) {
    let content = input.buffer.text();
    let (text, color, is_placeholder): (SharedString, Hsla, bool) = if content.is_empty() {
        (input.placeholder.clone(), input.colors.placeholder, true)
    } else {
        (content.to_string().into(), style.color, false)
    };
    let base = TextRun {
        len: text.len(),
        font: style.font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let runs = match input.marked_range.as_ref() {
        Some(m) if !is_placeholder && m.end <= text.len() => [
            TextRun {
                len: m.start,
                ..base.clone()
            },
            TextRun {
                len: m.end - m.start,
                underline: Some(UnderlineStyle {
                    color: Some(color),
                    thickness: px(1.),
                    wavy: false,
                }),
                ..base.clone()
            },
            TextRun {
                len: text.len() - m.end,
                ..base
            },
        ]
        .into_iter()
        .filter(|r| r.len > 0)
        .collect(),
        _ => vec![base],
    };
    (text, runs, is_placeholder)
}

fn shape(
    window: &Window,
    style: &TextStyle,
    line_height: Pixels,
    text: SharedString,
    runs: &[TextRun],
    width: Option<Pixels>,
    is_placeholder: bool,
) -> InputLayout {
    let font_size = style.font_size.to_pixels(window.rem_size());
    let wrapped = if text.is_empty() {
        Default::default()
    } else {
        window
            .text_system()
            .shape_text(text, font_size, runs, width, None)
            .unwrap_or_default()
    };
    let mut lines = Vec::with_capacity(wrapped.len());
    let mut start = 0;
    let mut y = px(0.);
    for line in wrapped {
        let rows = line.wrap_boundaries().len() + 1;
        let len = line.len();
        lines.push(LayoutLine {
            line,
            start,
            y,
            rows,
        });
        start += len + 1;
        y += line_height * rows as f32;
    }
    InputLayout {
        lines,
        line_height,
        is_placeholder,
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let input = self.input.clone();
        // The measure closure runs during layout solving, outside this element's inherited
        // text-style scope, so capture the effective style (font, size, line height) now.
        let text_style = window.text_style();
        let line_height = window.line_height();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let layout_id = window.request_measured_layout(style, move |known, available, window, cx| {
            let width = known.width.or(match available.width {
                gpui::AvailableSpace::Definite(w) => Some(w),
                _ => None,
            });
            let (text, runs, is_placeholder) = display_runs(input.read(cx), &text_style);
            let layout = shape(window, &text_style, line_height, text, &runs, width, is_placeholder);
            size(width.unwrap_or(px(0.)), layout.height())
        });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let text_style = window.text_style();
        let (text, runs, is_placeholder) = display_runs(input, &text_style);
        let layout = shape(
            window,
            &text_style,
            window.line_height(),
            text,
            &runs,
            Some(bounds.size.width),
            is_placeholder,
        );
        let lh = layout.line_height;
        let selection = input.buffer.selection();
        let colors = input.colors;
        let origin = bounds.origin;

        let mut selections = Vec::new();
        let mut cursor = None;
        if selection.is_empty() {
            let p = layout.position_for_offset(input.buffer.cursor());
            cursor = Some(fill(
                Bounds::new(origin + p, size(px(1.5), lh)),
                colors.cursor,
            ));
        } else {
            let a = layout.position_for_offset(selection.start);
            let b = layout.position_for_offset(selection.end);
            let right = bounds.size.width;
            let rows = ((b.y - a.y) / lh).round().max(0.) as usize;
            for row in 0..=rows {
                let y = a.y + lh * row as f32;
                let x0 = if row == 0 { a.x } else { px(0.) };
                let x1 = if row == rows { b.x } else { right };
                let x1 = if x1 <= x0 { x0 + px(4.) } else { x1 };
                selections.push(fill(
                    Bounds::from_corners(origin + point(x0, y), origin + point(x1, y + lh)),
                    colors.selection,
                ));
            }
        }
        PrepaintState {
            layout: Some(layout),
            selections,
            cursor,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        let focused = focus_handle.is_focused(window);
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if focused {
            for q in prepaint.selections.drain(..) {
                window.paint_quad(q);
            }
        }
        let Some(layout) = prepaint.layout.take() else {
            return;
        };
        for l in &layout.lines {
            let _ = l.line.paint(
                bounds.origin + point(px(0.), l.y),
                layout.line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        if focused && let Some(c) = prepaint.cursor.take() {
            window.paint_quad(c);
        }
        let height = layout.height();
        let input = self.input.clone();
        let resized = self.input.update(cx, |input, _| {
            input.last_layout = Some(layout);
            input.last_bounds = Some(bounds);
            input.last_height.replace(height) != Some(height)
        });
        if resized {
            cx.defer(move |cx| input.update(cx, |_, cx| cx.notify()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_and_selection_replace() {
        let mut b = TextBuffer::new("");
        for c in ["H", "i"] {
            b.replace(None, c);
        }
        assert_eq!(b.text(), "Hi");
        assert_eq!(b.cursor(), 2);
        b.select_all();
        assert_eq!(b.selected_text(), "Hi");
        b.replace(None, "Yo");
        assert_eq!(b.text(), "Yo");
    }

    #[test]
    fn undo_coalesces_typing_and_redo_restores() {
        let mut b = TextBuffer::new("");
        for c in "abc".chars() {
            b.replace(None, &c.to_string());
        }
        b.replace(None, " ");
        for c in "de".chars() {
            b.replace(None, &c.to_string());
        }
        assert_eq!(b.text(), "abc de");
        assert!(b.undo());
        assert_eq!(b.text(), "abc ");
        assert!(b.undo());
        assert_eq!(b.text(), "abc");
        assert!(b.undo());
        assert_eq!(b.text(), "");
        assert!(!b.undo());
        assert!(b.redo());
        assert_eq!(b.text(), "abc");
        assert!(b.redo());
        assert!(b.redo());
        assert_eq!(b.text(), "abc de");
        assert!(!b.redo());
    }

    #[test]
    fn new_edit_clears_redo() {
        let mut b = TextBuffer::new("");
        b.replace(None, "x");
        b.undo();
        assert!(b.can_redo());
        b.replace(None, "y");
        assert!(!b.can_redo());
    }

    #[test]
    fn set_text_clears_history_and_clamps_selection() {
        let mut b = TextBuffer::new("hello world");
        b.replace(None, "!");
        b.set_text("hi");
        assert!(!b.can_undo());
        assert_eq!(b.selection(), 2..2);
    }

    #[test]
    fn char_boundaries_are_utf8_safe() {
        let b = TextBuffer::new("aé🙂");
        assert_eq!(b.next_boundary(1), 3);
        assert_eq!(b.prev_boundary(7), 3);
        assert_eq!(b.prev_boundary(0), 0);
        assert_eq!(b.next_boundary(7), 7);
    }

    #[test]
    fn word_motion() {
        let b = TextBuffer::new("The quick, brown fox");
        assert_eq!(b.next_word_boundary(0), 3);
        assert_eq!(b.next_word_boundary(3), 9);
        assert_eq!(b.prev_word_boundary(20), 17);
        assert_eq!(b.prev_word_boundary(11), 4);
        assert_eq!(b.word_range_at(6), 4..9);
    }

    #[test]
    fn hard_line_bounds() {
        let b = TextBuffer::new("AF/A1\nAF/A2\nAF/A3");
        assert_eq!(b.line_start(8), 6);
        assert_eq!(b.line_end(8), 11);
        assert_eq!(b.line_start(2), 0);
        assert_eq!(b.line_end(13), 17);
    }

    #[test]
    fn reversed_selection() {
        let mut b = TextBuffer::new("abcdef");
        b.move_to(4);
        b.select_to(1);
        assert_eq!(b.selection(), 1..4);
        assert_eq!(b.cursor(), 1);
        b.select_to(5);
        assert_eq!(b.selection(), 4..5);
    }

    #[test]
    fn utf16_conversion() {
        assert_eq!(offset_to_utf16("e🙂z", 5), 3);
        assert_eq!(offset_from_utf16("e🙂z", 3), 5);
    }
}
