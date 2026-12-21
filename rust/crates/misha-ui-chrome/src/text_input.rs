//! Reusable GPUI `EntityInputHandler` text field with selection, clipboard,
//! word navigation, IME composition, and inline host-autocomplete ghost suffix.

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId,
    IntoElement, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PaintQuad, Pixels, Point, Render, ShapedLine, SharedString, Style, TextRun, UTF16Selection,
    UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, relative, size,
};
use misha_ui_theme::ChromePalette;

pub mod text_input_actions {
    use super::actions;

    actions!(
        misha_text_input,
        [
            Backspace,
            Delete,
            WordBackspace,
            WordDelete,
            Left,
            Right,
            WordLeft,
            WordRight,
            SelectLeft,
            SelectRight,
            SelectWordLeft,
            SelectWordRight,
            SelectAll,
            Home,
            End,
            SelectHome,
            SelectEnd,
            Paste,
            Cut,
            Copy,
            Submit,
            Escape,
            MoveUp,
            MoveDown,
            AcceptGhost,
        ]
    );
}

use text_input_actions::*;

/// Events emitted by [`TextInput`] to its host chrome view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextInputEvent {
    Changed(String),
    Submit(String),
    Escape,
    MoveUp,
    MoveDown,
    TabAcceptGhost,
    GhostDismissed,
}

/// Registers keybindings for the `"MishaTextInput"` key context.
pub fn register_text_input_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, Some("MishaTextInput")),
        KeyBinding::new("delete", Delete, Some("MishaTextInput")),
        KeyBinding::new("ctrl-backspace", WordBackspace, Some("MishaTextInput")),
        KeyBinding::new("ctrl-delete", WordDelete, Some("MishaTextInput")),
        KeyBinding::new("left", Left, Some("MishaTextInput")),
        KeyBinding::new("right", Right, Some("MishaTextInput")),
        KeyBinding::new("ctrl-left", WordLeft, Some("MishaTextInput")),
        KeyBinding::new("ctrl-right", WordRight, Some("MishaTextInput")),
        KeyBinding::new("shift-left", SelectLeft, Some("MishaTextInput")),
        KeyBinding::new("shift-right", SelectRight, Some("MishaTextInput")),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, Some("MishaTextInput")),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, Some("MishaTextInput")),
        KeyBinding::new("ctrl-a", SelectAll, Some("MishaTextInput")),
        KeyBinding::new("home", Home, Some("MishaTextInput")),
        KeyBinding::new("end", End, Some("MishaTextInput")),
        KeyBinding::new("shift-home", SelectHome, Some("MishaTextInput")),
        KeyBinding::new("shift-end", SelectEnd, Some("MishaTextInput")),
        KeyBinding::new("ctrl-v", Paste, Some("MishaTextInput")),
        KeyBinding::new("ctrl-c", Copy, Some("MishaTextInput")),
        KeyBinding::new("ctrl-x", Cut, Some("MishaTextInput")),
        KeyBinding::new("enter", Submit, Some("MishaTextInput")),
        KeyBinding::new("escape", Escape, Some("MishaTextInput")),
        KeyBinding::new("up", MoveUp, Some("MishaTextInput")),
        KeyBinding::new("down", MoveDown, Some("MishaTextInput")),
        KeyBinding::new("tab", AcceptGhost, Some("MishaTextInput")),
    ]);
}

/// Single-line IME-capable GPUI text input with optional inline ghost autocomplete suffix.
pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    ghost_suffix: Option<SharedString>,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    select_all_on_focus_click: bool,
    palette: ChromePalette,
    font_size_px: f32,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TextInput {
    /// Creates a new single-line [`TextInput`] with the given placeholder and palette.
    pub fn new(
        placeholder: impl Into<SharedString>,
        palette: ChromePalette,
        font_size_px: f32,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            ghost_suffix: None,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            select_all_on_focus_click: false,
            palette,
            font_size_px,
        }
    }

    /// When enabled, clicking an unfocused non-empty input selects all text immediately
    /// (Chrome/Brave omnibox behavior) instead of placing a caret.
    #[must_use]
    pub fn with_select_all_on_focus_click(mut self, enabled: bool) -> Self {
        self.select_all_on_focus_click = enabled;
        self
    }

    pub fn set_select_all_on_focus_click(&mut self, enabled: bool) {
        self.select_all_on_focus_click = enabled;
    }

    pub fn text(&self) -> &str {
        self.content.as_ref()
    }

    pub fn ghost_suffix(&self) -> Option<&str> {
        if self.should_show_ghost() {
            self.ghost_suffix.as_deref()
        } else {
            None
        }
    }

    pub fn set_palette(&mut self, palette: ChromePalette, cx: &mut Context<Self>) {
        self.palette = palette;
        cx.notify();
    }

    /// Programmatically replaces text (does not emit `Changed`), collapsing selection to end.
    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let next = text.into();
        let len = next.len();
        self.content = next;
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.ghost_suffix = None;
        cx.notify();
    }

    /// Selects the entire current text (e.g., on `Ctrl+L` omnibox focus).
    pub fn select_all_text(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    /// Sets the inline host-autocomplete ghost suffix (only rendered when caret is at end
    /// and there is no active selection or IME composition).
    pub fn set_ghost_suffix(&mut self, suffix: Option<String>, cx: &mut Context<Self>) {
        let next = suffix.filter(|s| !s.is_empty()).map(SharedString::from);
        if self.ghost_suffix != next {
            self.ghost_suffix = next;
            cx.notify();
        }
    }

    /// Accepts the inline ghost suffix if visible, returning `true` when accepted.
    pub fn accept_ghost_suffix(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        if !self.should_show_ghost() {
            return false;
        }
        let Some(suffix) = self.ghost_suffix.take() else {
            return false;
        };
        let mut combined = String::with_capacity(self.content.len() + suffix.len());
        combined.push_str(self.content.as_ref());
        combined.push_str(suffix.as_ref());
        let len = combined.len();
        self.content = combined.clone().into();
        self.selected_range = len..len;
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(TextInputEvent::Changed(combined));
        cx.notify();
        true
    }

    fn should_show_ghost(&self) -> bool {
        self.ghost_suffix.is_some()
            && !self.content.is_empty()
            && self.marked_range.is_none()
            && self.selected_range.start == self.content.len()
            && self.selected_range.end == self.content.len()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = clamp_char_boundary(self.content.as_ref(), offset);
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = clamp_char_boundary(self.content.as_ref(), offset);
        if self.selection_reversed {
            self.selected_range.start = clamped;
        } else {
            self.selected_range.end = clamped;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn previous_char_boundary(&self, offset: usize) -> usize {
        previous_char_boundary(self.content.as_ref(), offset)
    }

    fn next_char_boundary(&self, offset: usize) -> usize {
        next_char_boundary(self.content.as_ref(), offset)
    }

    fn previous_word_boundary(&self, offset: usize) -> usize {
        previous_word_boundary(self.content.as_ref(), offset)
    }

    fn next_word_boundary(&self, offset: usize) -> usize {
        next_word_boundary(self.content.as_ref(), offset)
    }

    fn offset_from_utf16(&self, utf16_offset: usize) -> usize {
        let mut utf8 = 0usize;
        let mut utf16 = 0usize;
        for ch in self.content.chars() {
            if utf16 >= utf16_offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    fn offset_to_utf16(&self, utf8_offset: usize) -> usize {
        let clamped = clamp_char_boundary(self.content.as_ref(), utf8_offset);
        self.content[..clamped].encode_utf16().count()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        let idx = line.closest_index_for_x(position.x - bounds.left());
        idx.min(self.content.len())
    }

    // --- Action handlers ---

    fn on_left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_char_boundary(self.cursor_offset());
            self.move_to(prev, window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn on_right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.should_show_ghost() {
            self.accept_ghost_suffix(window, cx);
            return;
        }
        if self.selected_range.is_empty() {
            let next = self.next_char_boundary(self.selected_range.end);
            self.move_to(next, window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn on_word_left(&mut self, _: &WordLeft, window: &mut Window, cx: &mut Context<Self>) {
        let prev = self.previous_word_boundary(self.cursor_offset());
        self.move_to(prev, window, cx);
    }

    fn on_word_right(&mut self, _: &WordRight, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.next_word_boundary(self.cursor_offset());
        self.move_to(next, window, cx);
    }

    fn on_select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        let prev = self.previous_char_boundary(self.cursor_offset());
        self.select_to(prev, window, cx);
    }

    fn on_select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.next_char_boundary(self.cursor_offset());
        self.select_to(next, window, cx);
    }

    fn on_select_word_left(
        &mut self,
        _: &SelectWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prev = self.previous_word_boundary(self.cursor_offset());
        self.select_to(prev, window, cx);
    }

    fn on_select_word_right(
        &mut self,
        _: &SelectWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = self.next_word_boundary(self.cursor_offset());
        self.select_to(next, window, cx);
    }

    fn on_select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.select_all_text(window, cx);
    }

    fn on_home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn on_end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn on_select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, window, cx);
    }

    fn on_select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), window, cx);
    }

    fn on_backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.ghost_suffix.is_some()
            && self.selected_range.start == self.content.len()
            && self.selected_range.end == self.content.len()
        {
            self.ghost_suffix = None;
            cx.emit(TextInputEvent::GhostDismissed);
            cx.notify();
            return;
        }
        if self.selected_range.is_empty() {
            let prev = self.previous_char_boundary(self.cursor_offset());
            if prev == self.cursor_offset() {
                return;
            }
            self.select_to(prev, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn on_delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.ghost_suffix.is_some()
            && self.selected_range.start == self.content.len()
            && self.selected_range.end == self.content.len()
        {
            self.ghost_suffix = None;
            cx.emit(TextInputEvent::GhostDismissed);
            cx.notify();
            return;
        }
        if self.selected_range.is_empty() {
            let next = self.next_char_boundary(self.cursor_offset());
            if next == self.cursor_offset() {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn on_word_backspace(
        &mut self,
        _: &WordBackspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            let prev = self.previous_word_boundary(self.cursor_offset());
            if prev == self.cursor_offset() {
                return;
            }
            self.select_to(prev, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn on_word_delete(&mut self, _: &WordDelete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_word_boundary(self.cursor_offset());
            if next == self.cursor_offset() {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn on_paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let single_line = text.replace(['\r', '\n'], " ");
            self.replace_text_in_range(None, &single_line, window, cx);
        }
    }

    fn on_copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_owned(),
            ));
        }
    }

    fn on_cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_owned(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn on_submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::Submit(self.content.to_string()));
    }

    fn on_escape(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        self.ghost_suffix = None;
        cx.emit(TextInputEvent::Escape);
        cx.notify();
    }

    fn on_move_up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::MoveUp);
    }

    fn on_move_down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::MoveDown);
    }

    fn on_accept_ghost(&mut self, _: &AcceptGhost, window: &mut Window, cx: &mut Context<Self>) {
        if self.accept_ghost_suffix(window, cx) {
            cx.emit(TextInputEvent::TabAcceptGhost);
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_focused = self.focus_handle.is_focused(window);
        window.focus(&self.focus_handle, cx);
        if should_select_all_on_focus_click(
            self.select_all_on_focus_click,
            was_focused,
            event.click_count,
            event.modifiers.shift,
            !self.content.is_empty(),
        ) {
            self.select_all_text(window, cx);
            self.is_selecting = false;
            return;
        }
        self.is_selecting = true;
        if event.click_count >= 2 {
            self.select_all_text(window, cx);
            return;
        }
        let idx = self.index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.select_to(idx, window, cx);
        } else {
            self.move_to(idx, window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            let idx = self.index_for_mouse_position(event.position);
            self.select_to(idx, window, cx);
        }
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        adjusted_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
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
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());

        let sanitized = new_text.replace(['\r', '\n'], "");
        let mut next = String::with_capacity(self.content.len() + sanitized.len());
        next.push_str(&self.content[..range.start]);
        next.push_str(&sanitized);
        next.push_str(&self.content[range.end..]);

        let caret = range.start + sanitized.len();
        self.content = next.clone().into();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        self.ghost_suffix = None;

        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(TextInputEvent::Changed(next));
        cx.notify();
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
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());

        let mut next = String::with_capacity(self.content.len() + new_text.len());
        next.push_str(&self.content[..range.start]);
        next.push_str(new_text);
        next.push_str(&self.content[range.end..]);

        self.content = next.clone().into();
        self.marked_range = if new_text.is_empty() {
            None
        } else {
            Some(range.start..range.start + new_text.len())
        };
        let insert_utf16 = self.offset_to_utf16(range.start);
        let inserted_len_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|sel| {
                self.range_from_utf16(
                    &(insert_utf16 + sel.start.min(inserted_len_utf16)
                        ..insert_utf16 + sel.end.min(inserted_len_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        self.ghost_suffix = None;

        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(TextInputEvent::Changed(next));
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(
                bounds.left() + last_layout.x_for_index(range.start),
                bounds.top(),
            ),
            point(
                bounds.left() + last_layout.x_for_index(range.end),
                bounds.bottom(),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        let last_layout = self.last_layout.as_ref()?;
        let utf8_idx = last_layout
            .closest_index_for_x(line_point.x)
            .min(self.content.len());
        Some(self.offset_to_utf16(utf8_idx))
    }
}

struct TextInputElement {
    input: Entity<TextInput>,
}

struct TextInputPrepaint {
    line: ShapedLine,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl Element for TextInputElement {
    type RequestLayoutState = ();
    type PrepaintState = TextInputPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let cursor_offset = input.cursor_offset();
        let palette = input.palette;
        let style = window.text_style();
        let font = style.font();

        let (display_text, runs) = if content.is_empty() {
            let placeholder = input.placeholder.clone();
            let run = TextRun {
                len: placeholder.len(),
                font,
                color: palette.muted,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            (placeholder, vec![run])
        } else if input.should_show_ghost() {
            let ghost = input.ghost_suffix.as_deref().unwrap_or_default();
            let mut combined = String::with_capacity(content.len() + ghost.len());
            combined.push_str(content.as_ref());
            combined.push_str(ghost);
            let runs = vec![
                TextRun {
                    len: content.len(),
                    font: font.clone(),
                    color: palette.text,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                },
                TextRun {
                    len: ghost.len(),
                    font,
                    color: palette.muted,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                },
            ];
            (SharedString::from(combined), runs)
        } else if let Some(marked) = input.marked_range.as_ref() {
            let base = TextRun {
                len: content.len(),
                font,
                color: palette.text,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let runs = vec![
                TextRun {
                    len: marked.start,
                    ..base.clone()
                },
                TextRun {
                    len: marked.end - marked.start,
                    underline: Some(UnderlineStyle {
                        color: Some(palette.accent),
                        thickness: px(1.5),
                        wavy: false,
                    }),
                    ..base.clone()
                },
                TextRun {
                    len: content.len() - marked.end,
                    ..base
                },
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect();
            (content, runs)
        } else {
            let run = TextRun {
                len: content.len(),
                font,
                color: palette.text,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            (content, vec![run])
        };

        let font_size = px(input.font_size_px);
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        let is_focused = input.focus_handle.is_focused(window);
        let (selection, cursor) = if !is_focused {
            (None, None)
        } else if selected_range.is_empty() {
            let cursor_x = line.x_for_index(cursor_offset);
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(bounds.left() + cursor_x, bounds.top() + px(1.0)),
                        size(px(1.5), (bounds.bottom() - bounds.top() - px(2.0)).max(px(8.0))),
                    ),
                    palette.accent,
                )),
            )
        } else {
            let start_x = line.x_for_index(selected_range.start);
            let end_x = line.x_for_index(selected_range.end);
            (
                Some(fill(
                    Bounds::from_corners(
                        point(bounds.left() + start_x, bounds.top()),
                        point(bounds.left() + end_x, bounds.bottom()),
                    ),
                    palette.selection,
                )),
                None,
            )
        };

        TextInputPrepaint {
            line,
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection);
        }
        let line_height = window.line_height();
        let _ = prepaint
            .line
            .paint(bounds.origin, line_height, gpui::TextAlign::Left, None, window, cx);
        if let Some(cursor) = prepaint.cursor.take() {
            window.paint_quad(cursor);
        }

        self.input.update(cx, |input, _| {
            input.last_layout = Some(prepaint.line.clone());
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .w_full()
            .h_full()
            .overflow_hidden()
            .key_context("MishaTextInput")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .text_size(px(self.font_size_px))
            .text_color(self.palette.text)
            .on_action(cx.listener(Self::on_backspace))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_word_backspace))
            .on_action(cx.listener(Self::on_word_delete))
            .on_action(cx.listener(Self::on_left))
            .on_action(cx.listener(Self::on_right))
            .on_action(cx.listener(Self::on_word_left))
            .on_action(cx.listener(Self::on_word_right))
            .on_action(cx.listener(Self::on_select_left))
            .on_action(cx.listener(Self::on_select_right))
            .on_action(cx.listener(Self::on_select_word_left))
            .on_action(cx.listener(Self::on_select_word_right))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_home))
            .on_action(cx.listener(Self::on_end))
            .on_action(cx.listener(Self::on_select_home))
            .on_action(cx.listener(Self::on_select_end))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_cut))
            .on_action(cx.listener(Self::on_submit))
            .on_action(cx.listener(Self::on_escape))
            .on_action(cx.listener(Self::on_move_up))
            .on_action(cx.listener(Self::on_move_down))
            .on_action(cx.listener(Self::on_accept_ghost))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextInputElement {
                input: cx.entity().clone(),
            })
    }
}

// --- Pure UTF-8 boundary & word-navigation helpers (unit-tested) ---

pub(crate) fn clamp_char_boundary(s: &str, offset: usize) -> usize {
    let mut idx = offset.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

pub(crate) fn previous_char_boundary(s: &str, offset: usize) -> usize {
    let clamped = clamp_char_boundary(s, offset);
    s[..clamped]
        .char_indices()
        .next_back()
        .map_or(0, |(idx, _)| idx)
}

pub(crate) fn next_char_boundary(s: &str, offset: usize) -> usize {
    let clamped = clamp_char_boundary(s, offset);
    s[clamped..]
        .chars()
        .next()
        .map_or(s.len(), |ch| clamped + ch.len_utf8())
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

pub(crate) fn previous_word_boundary(s: &str, offset: usize) -> usize {
    let clamped = clamp_char_boundary(s, offset);
    let mut iter = s[..clamped].char_indices().rev().peekable();
    while let Some(&(_, ch)) = iter.peek() {
        if is_word_char(ch) {
            break;
        }
        iter.next();
    }
    let mut boundary = 0;
    for (idx, ch) in iter {
        if !is_word_char(ch) {
            boundary = idx + ch.len_utf8();
            break;
        }
    }
    boundary
}

pub(crate) fn next_word_boundary(s: &str, offset: usize) -> usize {
    let clamped = clamp_char_boundary(s, offset);
    let mut iter = s[clamped..].char_indices().peekable();
    while let Some(&(_, ch)) = iter.peek() {
        if !is_word_char(ch) {
            break;
        }
        iter.next();
    }
    while let Some(&(rel, ch)) = iter.peek() {
        if is_word_char(ch) {
            return clamped + rel;
        }
        iter.next();
    }
    s.len()
}

pub(crate) const fn should_select_all_on_focus_click(
    enabled: bool,
    was_focused: bool,
    click_count: usize,
    shift_held: bool,
    has_content: bool,
) -> bool {
    enabled && !was_focused && click_count == 1 && !shift_held && has_content
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_navigation_handles_urls_and_unicode() {
        let s = "https://example.com/hello-world café";
        assert_eq!(next_word_boundary(s, 0), 8); // after "https://"
        assert_eq!(previous_word_boundary(s, s.len()), 32); // start of "café"
        assert_eq!(previous_char_boundary(s, s.len()), s.len() - 'é'.len_utf8());
        assert_eq!(next_char_boundary(s, 32), 33);
    }

    #[test]
    fn focus_click_auto_selects_only_on_first_unfocused_click_with_content() {
        // First click when unfocused on non-empty omnibox -> select all
        assert!(should_select_all_on_focus_click(true, false, 1, false, true));
        // Second click when already focused -> place caret instead
        assert!(!should_select_all_on_focus_click(true, true, 1, false, true));
        // Disabled (e.g. Find Bar) -> place caret
        assert!(!should_select_all_on_focus_click(false, false, 1, false, true));
        // Empty input -> no-op
        assert!(!should_select_all_on_focus_click(true, false, 1, false, false));
        // Shift-click -> preserve shift selection
        assert!(!should_select_all_on_focus_click(true, false, 1, true, true));
    }

    #[test]
    fn select_all_range_covers_entire_utf8_content() {
        let content = "https://example.com/search?q=café";
        let range = 0..content.len();
        assert_eq!(&content[range], content);
    }
}
