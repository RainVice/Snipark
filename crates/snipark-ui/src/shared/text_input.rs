use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId, Hsla,
    InspectorElementId, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine, SharedString, Style, Subscription,
    TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, div, fill, point, prelude::*, px,
    relative, rgba, size,
};
use snipark_domain::ThemeMode;
use unicode_segmentation::UnicodeSegmentation;

use crate::shared::theme::{RADIUS_ROW, ThemeTokens};

type ChangeCallback = Box<dyn Fn(&str, &mut Window, &mut App) + 'static>;
type SubmitCallback = Rc<dyn Fn(&str, &mut Window, &mut App) + 'static>;
type EscapeCallback = Rc<dyn Fn(&mut Window, &mut App) + 'static>;

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Computes an adaptive `(backdrop_bg, dashed_border)` pair for direct-on-canvas inline text
/// editing (`CaptureOverlayView` / `PinWindowView`) so white or yellow annotation text over bright
/// screenshots and dark annotation text over dark screenshots stay cleanly legible while typing.
pub fn adaptive_inline_text_backdrop(text_color: Hsla) -> (Hsla, Hsla) {
    let rgb = text_color.to_rgb();
    let luma = 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b;
    if luma >= 0.52 {
        (rgba(0x0B0F1788).into(), rgba(0x38BDF8E6).into())
    } else {
        (rgba(0xF8FAFC9E).into(), rgba(0x2563EBDD).into())
    }
}

/// Native GPUI single-line text input implementing `EntityInputHandler` for full Windows/macOS CJK
/// IME composition (P05 / Q06), horizontal scrolling, password masking/reveal, platform-native
/// keyboard/mouse editing, and optional direct-on-canvas custom font size/color styling for M7.
pub struct TextInput {
    focus_handle: FocusHandle,
    content: String,
    placeholder: SharedString,
    masked: bool,
    frameless: bool,
    allow_empty_arrow_propagation: bool,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    scroll_offset_x: Pixels,
    is_selecting: bool,
    on_change: Option<ChangeCallback>,
    on_submit: Option<SubmitCallback>,
    on_escape: Option<EscapeCallback>,
    theme_mode: ThemeMode,
    resolved_dark_override: Option<bool>,
    custom_font_size: Option<f32>,
    custom_text_color: Option<Hsla>,
    custom_bold: bool,
    _focus_out_sub: Option<Subscription>,
}

impl TextInput {
    pub fn new(
        placeholder: impl Into<SharedString>,
        masked: bool,
        theme_mode: ThemeMode,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: String::new(),
            placeholder: placeholder.into(),
            masked,
            frameless: false,
            allow_empty_arrow_propagation: false,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll_offset_x: px(0.0),
            is_selecting: false,
            on_change: None,
            on_submit: None,
            on_escape: None,
            theme_mode,
            resolved_dark_override: None,
            custom_font_size: None,
            custom_text_color: None,
            custom_bold: false,
            _focus_out_sub: None,
        }
    }

    /// Registers a window focus-out listener that clears any stale IME composition range so
    /// switching focus or closing overlays can never lock `Esc` or window dismissal.
    pub fn attach_focus_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fh = self.focus_handle.clone();
        self._focus_out_sub = Some(cx.on_focus_out(&fh, window, |this, _, window, cx| {
            this.clear_composition(window, cx);
        }));
    }

    /// Allows unmodified `Left`/`Right` arrows to bubble up to a parent container when the input
    /// is empty (and not composing IME), enabling instant category switching from the search box.
    pub fn set_allow_empty_arrow_propagation(&mut self, allow: bool) {
        self.allow_empty_arrow_propagation = allow;
    }

    pub fn set_frameless(&mut self, frameless: bool) {
        self.frameless = frameless;
    }

    pub fn set_custom_style(
        &mut self,
        font_size: Option<f32>,
        text_color: Option<Hsla>,
        bold: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = self.custom_font_size != font_size
            || self.custom_text_color != text_color
            || self.custom_bold != bold;
        self.custom_font_size = font_size;
        self.custom_text_color = text_color;
        self.custom_bold = bold;
        if changed {
            cx.notify();
        }
    }

    pub fn set_on_change(&mut self, cb: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_change = Some(Box::new(cb));
    }

    pub fn set_on_submit(&mut self, cb: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_submit = Some(Rc::new(cb));
    }

    pub fn set_on_escape(&mut self, cb: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_escape = Some(Rc::new(cb));
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let next = placeholder.into();
        if self.placeholder == next {
            return;
        }
        self.placeholder = next;
        cx.notify();
    }

    pub fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        if self.theme_mode == mode {
            return;
        }
        self.theme_mode = mode;
        cx.notify();
    }

    pub fn set_resolved_dark_override(&mut self, dark: Option<bool>, cx: &mut Context<Self>) {
        if self.resolved_dark_override == dark {
            return;
        }
        self.resolved_dark_override = dark;
        cx.notify();
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn is_composing_ime(&self) -> bool {
        self.marked_range.is_some()
    }

    pub fn is_focused_composing_ime(&self, window: &Window) -> bool {
        self.marked_range.is_some() && self.focus_handle.is_focused(window)
    }

    pub fn clear_composition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.take().is_some() {
            window.notify_text_input_changed(&self.focus_handle);
            cx.notify();
        }
    }

    pub fn set_text(&mut self, value: impl Into<String>, cx: &mut Context<Self>) {
        self.content = value.into();
        let len = self.content.len();
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_offset_x = px(0.0);
        cx.notify();
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.content.is_empty() && self.marked_range.is_none() {
            return;
        }
        self.content.clear();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_offset_x = px(0.0);
        window.notify_text_input_changed(&self.focus_handle);
        self.fire_change(window, cx);
        cx.notify();
    }

    fn fire_change(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = &self.on_change {
            let value = self.content.clone();
            cb(&value, window, cx);
        }
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = clamp_char_boundary(&self.content, offset);
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = clamp_char_boundary(&self.content, offset);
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

    fn move_or_select(
        &mut self,
        offset: usize,
        extend_selection: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if extend_selection {
            self.select_to(offset, window, cx);
        } else {
            self.move_to(offset, window, cx);
        }
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn content_offset_to_display_offset(&self, offset: usize) -> usize {
        let clamped = clamp_char_boundary(&self.content, offset);
        if !self.masked {
            return clamped;
        }
        content_offset_to_masked_offset(&self.content, clamped)
    }

    fn display_offset_to_content_offset(&self, disp_offset: usize) -> usize {
        if !self.masked {
            return clamp_char_boundary(&self.content, disp_offset);
        }
        masked_offset_to_content_offset(&self.content, disp_offset)
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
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
            return self.content.len();
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        let local_x = (position.x - bounds.left() + self.scroll_offset_x).max(px(0.0));
        let disp_idx = line.closest_index_for_x(local_x);
        self.display_offset_to_content_offset(disp_idx)
    }

    /// Shared UTF-8-safe splice used by both committed text insertion and IME marked-text updates.
    /// Returns the starting byte offset of the spliced text.
    fn splice_text_in_range(&mut self, range_utf16: Option<Range<usize>>, new_text: &str) -> usize {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let start = clamp_char_boundary(&self.content, range.start);
        let end = clamp_char_boundary(&self.content, range.end).max(start);

        let mut next = String::with_capacity(self.content.len() + new_text.len());
        next.push_str(&self.content[..start]);
        next.push_str(new_text);
        next.push_str(&self.content[end..]);
        self.content = next;
        start
    }

    fn delete_byte_range(
        &mut self,
        start: usize,
        end: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = clamp_char_boundary(&self.content, start);
        let e = clamp_char_boundary(&self.content, end);
        if s < e {
            self.selected_range = s..e;
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // When IME candidate composition is active, let the OS IME consume navigation/commit/Esc keys (Q06).
        if self.is_composing_ime() {
            return;
        }
        let ks = &event.keystroke;
        let is_macos = snipark_platform::is_macos();
        let primary = if is_macos {
            ks.modifiers.platform
        } else {
            ks.modifiers.control
        };
        let word_mod = if is_macos {
            ks.modifiers.alt
        } else {
            ks.modifiers.control
        };

        match ks.key.as_str() {
            "escape" => {
                if let Some(cb) = self.on_escape.clone() {
                    window.defer(cx, move |window, cx| {
                        cb(window, cx);
                    });
                    cx.stop_propagation();
                }
            }
            "backspace" => {
                if !self.selected_range.is_empty() {
                    self.replace_text_in_range(None, "", window, cx);
                } else {
                    let cur = self.cursor_offset();
                    let target = if is_macos && ks.modifiers.platform {
                        0
                    } else if word_mod {
                        previous_word_boundary_in(&self.content, cur)
                    } else {
                        self.previous_boundary(cur)
                    };
                    self.delete_byte_range(target, cur, window, cx);
                }
                cx.stop_propagation();
            }
            "delete" => {
                if !self.selected_range.is_empty() {
                    self.replace_text_in_range(None, "", window, cx);
                } else {
                    let cur = self.cursor_offset();
                    let target = if word_mod {
                        next_word_boundary_in(&self.content, cur)
                    } else {
                        self.next_boundary(cur)
                    };
                    self.delete_byte_range(cur, target, window, cx);
                }
                cx.stop_propagation();
            }
            "left" => {
                if self.allow_empty_arrow_propagation
                    && self.content.is_empty()
                    && !ks.modifiers.shift
                    && !ks.modifiers.alt
                    && !primary
                    && !(is_macos && ks.modifiers.control)
                {
                    return;
                }
                let target = if is_macos && ks.modifiers.platform {
                    0
                } else if word_mod {
                    previous_word_boundary_in(&self.content, self.cursor_offset())
                } else if !ks.modifiers.shift && !self.selected_range.is_empty() {
                    self.selected_range.start
                } else {
                    self.previous_boundary(self.cursor_offset())
                };
                self.move_or_select(target, ks.modifiers.shift, window, cx);
                cx.stop_propagation();
            }
            "right" => {
                if self.allow_empty_arrow_propagation
                    && self.content.is_empty()
                    && !ks.modifiers.shift
                    && !ks.modifiers.alt
                    && !primary
                    && !(is_macos && ks.modifiers.control)
                {
                    return;
                }
                let target = if is_macos && ks.modifiers.platform {
                    self.content.len()
                } else if word_mod {
                    next_word_boundary_in(&self.content, self.cursor_offset())
                } else if !ks.modifiers.shift && !self.selected_range.is_empty() {
                    self.selected_range.end
                } else {
                    self.next_boundary(self.cursor_offset())
                };
                self.move_or_select(target, ks.modifiers.shift, window, cx);
                cx.stop_propagation();
            }
            "home" => {
                self.move_or_select(0, ks.modifiers.shift, window, cx);
                cx.stop_propagation();
            }
            "end" => {
                self.move_or_select(self.content.len(), ks.modifiers.shift, window, cx);
                cx.stop_propagation();
            }
            "a" if primary => {
                self.selected_range = 0..self.content.len();
                self.selection_reversed = false;
                window.notify_text_selection_changed(&self.focus_handle);
                cx.notify();
                cx.stop_propagation();
            }
            "a" if is_macos && ks.modifiers.control && !ks.modifiers.alt => {
                self.move_or_select(0, ks.modifiers.shift, window, cx);
                cx.stop_propagation();
            }
            "e" if is_macos && ks.modifiers.control && !ks.modifiers.alt => {
                self.move_or_select(self.content.len(), ks.modifiers.shift, window, cx);
                cx.stop_propagation();
            }
            "k" if is_macos && ks.modifiers.control && !ks.modifiers.alt => {
                let cur = self.cursor_offset();
                self.delete_byte_range(cur, self.content.len(), window, cx);
                cx.stop_propagation();
            }
            "c" if primary && !self.selected_range.is_empty() => {
                if !self.masked {
                    let s = clamp_char_boundary(&self.content, self.selected_range.start);
                    let e = clamp_char_boundary(&self.content, self.selected_range.end).max(s);
                    let slice = self.content[s..e].to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(slice));
                }
                cx.stop_propagation();
            }
            "x" if primary && !self.selected_range.is_empty() => {
                if !self.masked {
                    let s = clamp_char_boundary(&self.content, self.selected_range.start);
                    let e = clamp_char_boundary(&self.content, self.selected_range.end).max(s);
                    let slice = self.content[s..e].to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(slice));
                    self.replace_text_in_range(None, "", window, cx);
                }
                cx.stop_propagation();
            }
            "v" if primary => {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                    let single_line = text.replace(['\r', '\n'], " ");
                    self.replace_text_in_range(None, &single_line, window, cx);
                }
                cx.stop_propagation();
            }
            "enter" if !ks.modifiers.shift && !primary => {
                if let Some(cb) = self.on_submit.clone() {
                    let val = self.content.clone();
                    window.defer(cx, move |window, cx| {
                        cb(&val, window, cx);
                    });
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let idx = self.index_for_mouse_position(event.position);
        if event.click_count >= 3 {
            self.selected_range = 0..self.content.len();
            self.selection_reversed = false;
            self.is_selecting = false;
            window.notify_text_selection_changed(&self.focus_handle);
            cx.notify();
        } else if event.click_count == 2 {
            self.selected_range = if self.masked {
                0..self.content.len()
            } else {
                word_range_at_in(&self.content, idx)
            };
            self.selection_reversed = false;
            self.is_selecting = false;
            window.notify_text_selection_changed(&self.focus_handle);
            cx.notify();
        } else {
            self.is_selecting = true;
            self.move_or_select(idx, event.modifiers.shift, window, cx);
        }
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            if !event.dragging() {
                self.is_selecting = false;
                return;
            }
            let idx = self.index_for_mouse_position(event.position);
            self.select_to(idx, window, cx);
        }
    }

    fn on_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.is_selecting = false;
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        let s = clamp_char_boundary(&self.content, range.start);
        let e = clamp_char_boundary(&self.content, range.end).max(s);
        let clamped = s..e;
        actual_range.replace(self.range_to_utf16(&clamped));
        Some(self.content[clamped].to_string())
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

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let r = self.range_from_utf16(&range_utf16);
        let s = clamp_char_boundary(&self.content, r.start);
        let e = clamp_char_boundary(&self.content, r.end).max(s);
        self.selected_range = s..e;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = self.splice_text_in_range(range_utf16, new_text);
        let caret = start + new_text.len();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        self.fire_change(window, cx);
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
        let start = self.splice_text_in_range(range_utf16, new_text);
        if !new_text.is_empty() {
            self.marked_range = Some(start..start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let ins_start_u16 = self.offset_to_utf16(start);
        let ins_len_u16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|sel| {
                self.range_from_utf16(
                    &(ins_start_u16 + sel.start.min(ins_len_u16)
                        ..ins_start_u16 + sel.end.min(ins_len_u16)),
                )
            })
            .unwrap_or_else(|| start + new_text.len()..start + new_text.len());
        self.selection_reversed = false;

        // Intentionally do NOT trigger search query callback while IME candidate is uncommitted (Q06)!
        window.notify_text_input_changed(&self.focus_handle);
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
        let disp_start = self.content_offset_to_display_offset(range.start);
        let disp_end = self.content_offset_to_display_offset(range.end);
        let left = bounds.left();
        let right = bounds.right().max(left);
        let x0 =
            (left + last_layout.x_for_index(disp_start) - self.scroll_offset_x).clamp(left, right);
        let x1 = (left + last_layout.x_for_index(disp_end) - self.scroll_offset_x).clamp(x0, right);
        Some(Bounds::from_corners(
            point(x0, bounds.top()),
            point(x1, bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        pt: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_bounds.as_ref()?;
        let last_layout = self.last_layout.as_ref()?;
        let local_x = (pt.x - bounds.left() + self.scroll_offset_x).max(px(0.0));
        let disp_idx = last_layout.closest_index_for_x(local_x);
        let utf8_idx = self.display_offset_to_content_offset(disp_idx);
        Some(self.offset_to_utf16(utf8_idx))
    }
}

struct InputTextElement {
    input: Entity<TextInput>,
    accent: Hsla,
    selection_bg: Hsla,
    marked_bg: Hsla,
    placeholder_color: Hsla,
    text_color: Hsla,
}

struct InputPrepaint {
    line: ShapedLine,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    scroll_offset_x: Pixels,
}

impl Element for InputTextElement {
    type RequestLayoutState = ();
    type PrepaintState = InputPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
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
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _req: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let style = window.text_style();
        let is_empty = input.content.is_empty();
        let is_focused = input.focus_handle.is_focused(window);

        let display_text: SharedString = if is_empty {
            input.placeholder.clone()
        } else if input.masked {
            "•".repeat(input.content.chars().count()).into()
        } else {
            SharedString::from(input.content.clone())
        };
        let color = if is_empty {
            self.placeholder_color
        } else {
            self.text_color
        };

        let base_run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let runs = if !is_empty
            && !input.masked
            && let Some(marked) = input.marked_range.as_ref()
        {
            let m_start = clamp_char_boundary(&display_text, marked.start);
            let m_end = clamp_char_boundary(&display_text, marked.end).max(m_start);
            vec![
                TextRun {
                    len: m_start,
                    ..base_run.clone()
                },
                TextRun {
                    len: m_end - m_start,
                    background_color: Some(self.marked_bg),
                    underline: Some(UnderlineStyle {
                        color: Some(self.accent),
                        thickness: px(1.5),
                        wavy: false,
                    }),
                    ..base_run.clone()
                },
                TextRun {
                    len: display_text.len() - m_end,
                    ..base_run
                },
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect()
        } else {
            vec![base_run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        let caret_disp_idx = if is_empty {
            0
        } else {
            input.content_offset_to_display_offset(input.cursor_offset())
        };
        let caret_x = if is_empty {
            px(0.0)
        } else {
            line.x_for_index(caret_disp_idx)
        };

        let viewport_w = bounds.size.width;
        let pad_right = px(4.0);
        let mut scroll_x = input.scroll_offset_x;
        if is_empty || line.width() <= viewport_w - pad_right {
            scroll_x = px(0.0);
        } else {
            let max_scroll = (line.width() - viewport_w + pad_right).max(px(0.0));
            scroll_x = scroll_x.clamp(px(0.0), max_scroll);
            if caret_x < scroll_x + px(2.0) {
                scroll_x = (caret_x - px(2.0)).max(px(0.0));
            } else if caret_x > scroll_x + viewport_w - pad_right {
                scroll_x = (caret_x - viewport_w + pad_right).clamp(px(0.0), max_scroll);
            }
        }

        let (selection, cursor) = if !is_focused {
            (None, None)
        } else if is_empty || input.selected_range.is_empty() {
            let x = (bounds.left() + caret_x - scroll_x).max(bounds.left() + px(0.5));
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(x, bounds.top() + px(1.0)),
                        size(
                            px(1.5),
                            (bounds.bottom() - bounds.top() - px(2.0)).max(px(4.0)),
                        ),
                    ),
                    self.accent,
                )),
            )
        } else {
            let disp_start = input.content_offset_to_display_offset(input.selected_range.start);
            let disp_end = input.content_offset_to_display_offset(input.selected_range.end);
            let x0 = bounds.left() + line.x_for_index(disp_start) - scroll_x;
            let x1 = bounds.left() + line.x_for_index(disp_end) - scroll_x;
            (
                Some(fill(
                    Bounds::from_corners(point(x0, bounds.top()), point(x1, bounds.bottom())),
                    self.selection_bg,
                )),
                None,
            )
        };

        InputPrepaint {
            line,
            cursor,
            selection,
            scroll_offset_x: scroll_x,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _req: &mut Self::RequestLayoutState,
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
        let scroll_x = prepaint.scroll_offset_x;
        let line_height = window.line_height();

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(sel) = prepaint.selection.take() {
                window.paint_quad(sel);
            }
            let text_origin = point(bounds.left() - scroll_x, bounds.top());
            let _ =
                prepaint
                    .line
                    .paint(text_origin, line_height, TextAlign::Left, None, window, cx);
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        });

        let shaped = prepaint.line.clone();
        self.input.update(cx, |inp, _| {
            inp.last_layout = Some(shaped);
            inp.last_bounds = Some(bounds);
            inp.scroll_offset_x = scroll_x;
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = match self.resolved_dark_override {
            Some(true) => ThemeTokens::dark(),
            Some(false) => ThemeTokens::light(),
            None => ThemeTokens::resolve(self.theme_mode, window.appearance()),
        };
        let focused = self.focus_handle.is_focused(window);
        let font_sz = self.custom_font_size.unwrap_or(13.0);
        let line_h = (font_sz * 1.32).max(18.0);
        let text_col = self.custom_text_color.unwrap_or(theme.text_primary);
        let caret_col = self.custom_text_color.unwrap_or(theme.accent);
        let placeholder_col = if let Some(mut c) = self.custom_text_color {
            c.a = (c.a * 0.65).clamp(0.45, 0.80);
            c
        } else {
            theme.text_placeholder
        };

        let mut base = div()
            .id(("snipark-text-input", cx.entity_id()))
            .key_context("TextInput")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .flex()
            .items_center()
            .w_full()
            .min_w_0()
            .text_size(px(font_sz))
            .line_height(px(line_h))
            .overflow_hidden()
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .child(InputTextElement {
                input: cx.entity(),
                accent: caret_col,
                selection_bg: theme.selection_bg,
                marked_bg: theme.accent_soft,
                placeholder_color: placeholder_col,
                text_color: text_col,
            });
        if self.custom_bold {
            base = base.font_weight(gpui::FontWeight::BOLD);
        }

        if self.frameless {
            base.h_full()
        } else {
            base.h(px(32.0))
                .px(px(10.0))
                .rounded(px(RADIUS_ROW))
                .bg(theme.input_bg)
                .border_1()
                .border_color(if focused { theme.accent } else { theme.border })
                .when(focused, |el| el.shadow(theme.focus_shadow()))
        }
    }
}

/// Splits UAX #29 word segments further on `.` and `:` (which UAX #29 treats as MidNumLet/MidLetter)
/// so URLs (`api.openai.com`) and qualified identifiers jump and double-click cleanly by segment.
fn word_segments(text: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    for (base, seg) in text.split_word_bound_indices() {
        if !seg.contains('.') && !seg.contains(':') {
            out.push((base, seg));
            continue;
        }
        let mut cursor = 0usize;
        for (rel, ch) in seg.char_indices() {
            if ch == '.' || ch == ':' {
                if rel > cursor {
                    out.push((base + cursor, &seg[cursor..rel]));
                }
                let next = rel + ch.len_utf8();
                out.push((base + rel, &seg[rel..next]));
                cursor = next;
            }
        }
        if cursor < seg.len() {
            out.push((base + cursor, &seg[cursor..]));
        }
    }
    out
}

fn previous_word_boundary_in(text: &str, offset: usize) -> usize {
    let clamped = clamp_char_boundary(text, offset);
    for (idx, seg) in word_segments(text).into_iter().rev() {
        if idx >= clamped || seg.chars().all(char::is_whitespace) {
            continue;
        }
        return idx;
    }
    0
}

fn next_word_boundary_in(text: &str, offset: usize) -> usize {
    let clamped = clamp_char_boundary(text, offset);
    for (idx, seg) in word_segments(text) {
        let end = idx + seg.len();
        if end <= clamped || seg.chars().all(char::is_whitespace) {
            continue;
        }
        return end;
    }
    text.len()
}

fn word_range_at_in(text: &str, offset: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let clamped = clamp_char_boundary(text, offset);
    let mut last = 0..text.len();
    for (idx, seg) in word_segments(text) {
        let end = idx + seg.len();
        last = idx..end;
        if clamped >= idx && clamped < end {
            return last;
        }
    }
    last
}

fn content_offset_to_masked_offset(content: &str, offset: usize) -> usize {
    let clamped = clamp_char_boundary(content, offset);
    content[..clamped].chars().count() * '•'.len_utf8()
}

fn masked_offset_to_content_offset(content: &str, disp_offset: usize) -> usize {
    let char_idx = disp_offset / '•'.len_utf8();
    content
        .char_indices()
        .nth(char_idx)
        .map(|(byte_idx, _)| byte_idx)
        .unwrap_or(content.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_boundaries_navigate_and_select_latin_urls_and_cjk() {
        let s = "hello  world-rs";
        assert_eq!(previous_word_boundary_in(s, s.len()), 13);
        assert_eq!(previous_word_boundary_in(s, 13), 12);
        assert_eq!(previous_word_boundary_in(s, 12), 7);
        assert_eq!(previous_word_boundary_in(s, 7), 0);

        assert_eq!(next_word_boundary_in(s, 0), 5);
        assert_eq!(next_word_boundary_in(s, 5), 12);
        assert_eq!(next_word_boundary_in(s, 12), 13);
        assert_eq!(next_word_boundary_in(s, 13), s.len());

        let url = "https://api.openai.com/v1";
        assert_eq!(&url[word_range_at_in(url, 14)], "openai");
        assert_eq!(&url[word_range_at_in(url, url.len())], "v1");
    }

    #[test]
    fn masked_offset_mapping_round_trips_ascii_and_multibyte_utf8() {
        let secret = "sk-测试-123";
        for (byte_idx, _) in secret.char_indices() {
            let disp = content_offset_to_masked_offset(secret, byte_idx);
            assert_eq!(masked_offset_to_content_offset(secret, disp), byte_idx);
        }
        let end_disp = content_offset_to_masked_offset(secret, secret.len());
        assert_eq!(
            masked_offset_to_content_offset(secret, end_disp),
            secret.len()
        );
    }

    #[test]
    fn adaptive_inline_text_backdrop_contrasts_light_and_dark_inks() {
        let (dark_bg, _) = adaptive_inline_text_backdrop(gpui::rgb(0xFFFFFF).into());
        let (light_bg, _) = adaptive_inline_text_backdrop(gpui::rgb(0x111827).into());
        assert!(dark_bg.l < 0.25);
        assert!(light_bg.l > 0.80);
    }
}
