use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, Hsla, KeyDownEvent, LayoutId,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    ShapedLine, SharedString, Style, Subscription, TextRun, UTF16Selection, UnderlineStyle, Window,
    div, fill, point, prelude::*, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::{RADIUS_ROW, ThemeTokens};

type ChangeCallback = Box<dyn Fn(&str, &mut Window, &mut App) + 'static>;
type SubmitCallback = Box<dyn Fn(&str, &mut Window, &mut App) + 'static>;
type EscapeCallback = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Native GPUI single-line text input with full CJK IME composition (`EntityInputHandler`),
/// caret editing, selection, password masking, and zero double-typing.
pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    masked: bool,
    frameless: bool,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    on_change: Option<ChangeCallback>,
    on_submit: Option<SubmitCallback>,
    on_escape: Option<EscapeCallback>,
    theme_mode: snipark_domain::ThemeMode,
    _focus_out_sub: Subscription,
}

impl TextInput {
    pub fn new(
        placeholder: impl Into<SharedString>,
        masked: bool,
        theme_mode: snipark_domain::ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let focus_out_sub = cx.on_focus_out(&focus_handle, window, |this, _, window, cx| {
            this.clear_composition(window, cx);
        });
        Self {
            focus_handle,
            content: "".into(),
            placeholder: placeholder.into(),
            masked,
            frameless: false,
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            on_change: None,
            on_submit: None,
            on_escape: None,
            theme_mode,
            _focus_out_sub: focus_out_sub,
        }
    }

    pub fn set_frameless(&mut self, frameless: bool) {
        self.frameless = frameless;
    }

    pub fn set_on_change(&mut self, cb: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_change = Some(Box::new(cb));
    }

    pub fn set_on_submit(&mut self, cb: impl Fn(&str, &mut Window, &mut App) + 'static) {
        self.on_submit = Some(Box::new(cb));
    }

    pub fn set_on_escape(&mut self, cb: impl Fn(&mut Window, &mut App) + 'static) {
        self.on_escape = Some(Box::new(cb));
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

    pub fn set_theme_mode(&mut self, mode: snipark_domain::ThemeMode, cx: &mut Context<Self>) {
        if self.theme_mode == mode {
            return;
        }
        self.theme_mode = mode;
        cx.notify();
    }

    pub fn text(&self) -> &str {
        self.content.as_ref()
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

    pub fn set_text(
        &mut self,
        value: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = value.into();
        let len = s.len();
        self.content = s.into();
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.content.is_empty() && self.marked_range.is_none() {
            return;
        }
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        self.fire_change(window, cx);
        cx.notify();
    }

    fn fire_change(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = &self.on_change {
            let value = self.content.to_string();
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
        let clamped = offset.min(self.content.len());
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = offset.min(self.content.len());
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
        if self.content.is_empty() || self.masked {
            return self.content.len();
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
        line.closest_index_for_x(position.x - bounds.left())
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // When IME candidate composition is active, let the OS IME consume navigation/commit/Esc keys (Q06).
        if self.is_composing_ime() {
            return;
        }
        let ks = &event.keystroke;
        let primary = if cfg!(target_os = "macos") {
            ks.modifiers.platform
        } else {
            ks.modifiers.control
        };

        match ks.key.as_str() {
            "escape" => {
                if let Some(cb) = &self.on_escape {
                    cb(window, cx);
                    cx.stop_propagation();
                }
            }
            "backspace" => {
                if self.selected_range.is_empty() {
                    let prev = self.previous_boundary(self.cursor_offset());
                    self.selected_range = prev..self.cursor_offset();
                }
                self.replace_text_in_range(None, "", window, cx);
                cx.stop_propagation();
            }
            "delete" => {
                if self.selected_range.is_empty() {
                    let next = self.next_boundary(self.cursor_offset());
                    self.selected_range = self.cursor_offset()..next;
                }
                self.replace_text_in_range(None, "", window, cx);
                cx.stop_propagation();
            }
            "left" => {
                if ks.modifiers.shift {
                    self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
                } else if self.selected_range.is_empty() {
                    self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
                } else {
                    self.move_to(self.selected_range.start, window, cx);
                }
                cx.stop_propagation();
            }
            "right" => {
                if ks.modifiers.shift {
                    self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
                } else if self.selected_range.is_empty() {
                    self.move_to(self.next_boundary(self.selected_range.end), window, cx);
                } else {
                    self.move_to(self.selected_range.end, window, cx);
                }
                cx.stop_propagation();
            }
            "home" => {
                if ks.modifiers.shift {
                    self.select_to(0, window, cx);
                } else {
                    self.move_to(0, window, cx);
                }
                cx.stop_propagation();
            }
            "end" => {
                let len = self.content.len();
                if ks.modifiers.shift {
                    self.select_to(len, window, cx);
                } else {
                    self.move_to(len, window, cx);
                }
                cx.stop_propagation();
            }
            "a" if primary => {
                self.selected_range = 0..self.content.len();
                self.selection_reversed = false;
                window.notify_text_selection_changed(&self.focus_handle);
                cx.notify();
                cx.stop_propagation();
            }
            "c" if primary && !self.selected_range.is_empty() && !self.masked => {
                let slice = self.content[self.selected_range.clone()].to_string();
                cx.write_to_clipboard(ClipboardItem::new_string(slice));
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
                if let Some(cb) = &self.on_submit {
                    let val = self.content.to_string();
                    cb(&val, window, cx);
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
        self.is_selecting = true;
        window.focus(&self.focus_handle, cx);
        let idx = self.index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.select_to(idx, window, cx);
        } else {
            self.move_to(idx, window, cx);
        }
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
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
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
        self.selected_range = self.range_from_utf16(&range_utf16);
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
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());

        let start = range.start.min(self.content.len());
        let end = range.end.min(self.content.len()).max(start);

        let mut next = String::with_capacity(self.content.len() + new_text.len());
        next.push_str(&self.content[..start]);
        next.push_str(new_text);
        next.push_str(&self.content[end..]);

        self.content = next.into();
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
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());

        let start = range.start.min(self.content.len());
        let end = range.end.min(self.content.len()).max(start);

        let mut next = String::with_capacity(self.content.len() + new_text.len());
        next.push_str(&self.content[..start]);
        next.push_str(new_text);
        next.push_str(&self.content[end..]);

        self.content = next.into();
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
        pt: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_pt = self.last_bounds?.localize(&pt)?;
        let last_layout = self.last_layout.as_ref()?;
        let utf8_idx = last_layout.closest_index_for_x(line_pt.x);
        Some(self.offset_to_utf16(utf8_idx))
    }
}

struct InputTextElement {
    input: Entity<TextInput>,
    accent: Hsla,
    selection_bg: Hsla,
    placeholder_color: Hsla,
    text_color: Hsla,
}

struct InputPrepaint {
    line: ShapedLine,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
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
            input.content.clone()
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
            let m_start = marked.start.min(display_text.len());
            let m_end = marked.end.min(display_text.len()).max(m_start);
            vec![
                TextRun {
                    len: m_start,
                    ..base_run.clone()
                },
                TextRun {
                    len: m_end - m_start,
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

        let (selection, cursor) = if !is_focused {
            (None, None)
        } else if is_empty {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(bounds.left(), bounds.top()),
                        size(px(1.5), bounds.bottom() - bounds.top()),
                    ),
                    self.accent,
                )),
            )
        } else if input.selected_range.is_empty() || input.masked {
            let caret_idx = if input.masked {
                line.text.len()
            } else {
                input.cursor_offset().min(line.text.len())
            };
            let cx_pos = line.x_for_index(caret_idx);
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(bounds.left() + cx_pos, bounds.top()),
                        size(px(1.5), bounds.bottom() - bounds.top()),
                    ),
                    self.accent,
                )),
            )
        } else {
            let s = input.selected_range.start.min(line.text.len());
            let e = input.selected_range.end.min(line.text.len());
            (
                Some(fill(
                    Bounds::from_corners(
                        point(bounds.left() + line.x_for_index(s), bounds.top()),
                        point(bounds.left() + line.x_for_index(e), bounds.bottom()),
                    ),
                    self.selection_bg,
                )),
                None,
            )
        };

        InputPrepaint {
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
        if let Some(sel) = prepaint.selection.take() {
            window.paint_quad(sel);
        }
        let _ = prepaint.line.paint(
            bounds.origin,
            window.line_height(),
            gpui::TextAlign::Left,
            None,
            window,
            cx,
        );
        if let Some(cursor) = prepaint.cursor.take() {
            window.paint_quad(cursor);
        }
        let shaped = prepaint.line.clone();
        self.input.update(cx, |inp, _| {
            inp.last_layout = Some(shaped);
            inp.last_bounds = Some(bounds);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ThemeTokens::resolve(self.theme_mode, window.appearance());
        let focused = self.focus_handle.is_focused(window);

        let base = div()
            .id("snipark-text-input")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .flex()
            .items_center()
            .w_full()
            .text_size(px(13.0))
            .line_height(px(18.0))
            .overflow_hidden()
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .child(InputTextElement {
                input: cx.entity(),
                accent: theme.accent,
                selection_bg: theme.row_selected_bg,
                placeholder_color: theme.text_muted,
                text_color: theme.text_primary,
            });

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
