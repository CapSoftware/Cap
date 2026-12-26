use cap_project::{ArrowStyle, CounterStyle, RedactStyle, SpotlightShape, TextStyle};
use gpui::{Render, SharedString};

use super::*;
use crate::screenshot_tools::{self as tools, Control, ToolSettings};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolPopover {
    Color,
    Size,
    ArrowStyle,
    TextStyle,
    RedactStyle,
    SpotlightShape,
    CounterStyle,
}

impl ToolPopover {
    fn anchor(self) -> Control {
        match self {
            Self::Color => Control::Color,
            Self::Size => Control::Size,
            Self::ArrowStyle => Control::ArrowStyle,
            Self::TextStyle => Control::TextStyle,
            Self::RedactStyle => Control::RedactStyle,
            Self::SpotlightShape => Control::SpotlightShape,
            Self::CounterStyle => Control::CounterStyle,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PickerPart {
    Field,
    Hue,
}

const PICKER_WIDTH: f32 = 220.;
const PICKER_FIELD: f32 = 158.;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolSlider {
    Intensity,
    Dim,
    Opacity,
}

impl ToolSlider {
    const ALL: [ToolSlider; 3] = [ToolSlider::Intensity, ToolSlider::Dim, ToolSlider::Opacity];

    fn range(self) -> (f32, f32, f32) {
        match self {
            Self::Intensity => (
                tools::REDACT_RANGE.0 as f32,
                tools::REDACT_RANGE.1 as f32,
                1.,
            ),
            Self::Dim => (0., 0.95, 0.05),
            Self::Opacity => (0.1, 1., 0.05),
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Intensity => "intensity",
            Self::Dim => "dim",
            Self::Opacity => "opacity",
        }
    }

    fn control(self) -> Control {
        match self {
            Self::Intensity => Control::Intensity,
            Self::Dim => Control::Dim,
            Self::Opacity => Control::Opacity,
        }
    }
}

const ALL_CONTROLS: [Control; 12] = [
    Control::Color,
    Control::Size,
    Control::ArrowStyle,
    Control::TextSize,
    Control::TextStyle,
    Control::RedactStyle,
    Control::Intensity,
    Control::SpotlightShape,
    Control::Dim,
    Control::CounterStyle,
    Control::Opacity,
    Control::Lock,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Placement {
    Below,
    Centered,
    Over,
}

const POPOVER_INSET: f32 = 5.;
const POPOVER_RADIUS: f32 = 10.;
const MENU_ROW: f32 = 36.;
const MENU_ROW_TALL: f32 = 42.;
const SWATCH: f32 = 24.;
const SWATCH_PITCH: f32 = 34.;
const LINE_SAMPLE_WEIGHTS: [f32; 6] = [1.5, 2., 3.5, 4.5, 5., 6.5];

const TOOL_PITCH: f32 = 36.;
const TOOL_HEIGHT: f32 = 24.;
const GROUP_CHEVRON: f32 = 12.;
const GROUP_ROW: f32 = 30.;
const GROUP_MENU_WIDTH: f32 = 220.;
const CONTROL_SIZE: (f32, f32) = (42., 28.);

pub(crate) const PROPERTIES_ROW_HEIGHT: f32 = 40.;
const INLINE_SWATCH: f32 = 18.;
const INLINE_SWATCH_GAP: f32 = 8.;

const HOLD_HINT_DELAY: std::time::Duration = std::time::Duration::from_millis(450);

const ARROW_STYLES: [(ArrowStyle, &str); 4] = [
    (ArrowStyle::Standard, "icons/arrow-standard.svg"),
    (ArrowStyle::Fancy, "icons/arrow-fancy.svg"),
    (ArrowStyle::Curved, "icons/arrow-curved.svg"),
    (ArrowStyle::Double, "icons/arrow-double.svg"),
];

const TEXT_STYLES: [TextStyle; 7] = [
    TextStyle::Standard,
    TextStyle::Rounded,
    TextStyle::Outlined,
    TextStyle::Mono,
    TextStyle::Box,
    TextStyle::MonoBox,
    TextStyle::RoundedBox,
];

const REDACT_STYLES: [(RedactStyle, &str); 4] = [
    (RedactStyle::Pixelate, "icons/pixelate.svg"),
    (RedactStyle::SecureBlur, "icons/eye-off.svg"),
    (RedactStyle::SmoothBlur, "icons/droplet.svg"),
    (RedactStyle::BlackOut, "icons/square-filled.svg"),
];

const SPOTLIGHT_SHAPES: [(SpotlightShape, &str); 3] = [
    (SpotlightShape::Rectangle, "icons/square.svg"),
    (SpotlightShape::RoundedRectangle, "icons/square-rounded.svg"),
    (SpotlightShape::Ellipse, "icons/circle.svg"),
];

const COUNTER_STYLES: [CounterStyle; 4] = [
    CounterStyle::Numbers,
    CounterStyle::UpperLetters,
    CounterStyle::Roman,
    CounterStyle::LowerLetters,
];

fn arrow_style_label(style: ArrowStyle) -> &'static str {
    match style {
        ArrowStyle::Standard => tr::screenshot_tools::arrow::standard(),
        ArrowStyle::Fancy => tr::screenshot_tools::arrow::fancy(),
        ArrowStyle::Curved => tr::screenshot_tools::arrow::curved(),
        ArrowStyle::Double => tr::screenshot_tools::arrow::double(),
    }
}

fn text_style_label(style: TextStyle) -> &'static str {
    match style {
        TextStyle::Standard => tr::screenshot_tools::text_styles::standard(),
        TextStyle::Rounded => tr::screenshot_tools::text_styles::rounded(),
        TextStyle::Outlined => tr::screenshot_tools::text_styles::outlined(),
        TextStyle::Mono => tr::screenshot_tools::text_styles::mono(),
        TextStyle::Box => tr::screenshot_tools::text_styles::boxed(),
        TextStyle::MonoBox => tr::screenshot_tools::text_styles::mono_box(),
        TextStyle::RoundedBox => tr::screenshot_tools::text_styles::rounded_box(),
    }
}

fn redact_style_label(style: RedactStyle) -> &'static str {
    match style {
        RedactStyle::Pixelate => tr::screenshot_tools::redact::pixelate(),
        RedactStyle::SecureBlur => tr::screenshot_tools::redact::secure_blur(),
        RedactStyle::SmoothBlur => tr::screenshot_tools::redact::smooth_blur(),
        RedactStyle::BlackOut => tr::screenshot_tools::redact::black_out(),
    }
}

fn spotlight_shape_label(shape: SpotlightShape) -> &'static str {
    match shape {
        SpotlightShape::Rectangle => tr::screenshot_tools::spotlight::rectangle(),
        SpotlightShape::RoundedRectangle => tr::screenshot_tools::spotlight::rounded_rectangle(),
        SpotlightShape::Ellipse => tr::screenshot_tools::spotlight::ellipse(),
    }
}

fn counter_style_sample(style: CounterStyle) -> String {
    let labels: Vec<String> = (1..=4)
        .map(|number| tools::counter_label(style, number))
        .collect();
    format!("{} …", labels.join(", "))
}

fn icon_px(tool: Tool) -> f32 {
    match tool {
        Tool::Select => 16.,
        Tool::Circle | Tool::Draw => 13.,
        Tool::Line => 18.,
        Tool::Arrow => 23.,
        Tool::Mask => 17.,
        Tool::Spotlight => 20.,
        Tool::Counter => 14.,
        Tool::Highlighter => 17.,
        Tool::Rectangle | Tool::FilledRectangle | Tool::Text => 15.,
    }
}

fn rgba_hsla(color: tools::Rgba) -> Hsla {
    op_color(color)
}

fn hex_hsla(value: &str) -> Hsla {
    annotation_color(value, 1.).unwrap_or(gpui::transparent_black())
}

impl ScreenshotEditorWindow {
    pub(super) fn show_pen_cursor(&self) -> bool {
        let Some((width, height)) = tools::pen_cursor_size(
            self.tool,
            self.annotation_state.tools.stroke_width,
            f64::from(self.annotation_scale().unwrap_or(1.)),
        ) else {
            return false;
        };
        set_editor_cursor(EditorCursor::Pen(width, height));
        cfg!(target_os = "macos")
    }

    pub(super) fn init_tool_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = ToolSettings::load();
        self.tool = settings.tool;
        self.annotation_state.tools_saved = settings.to_map();
        self.annotation_state.tools = settings;
        self.annotation_state.tool_keys = tools::stored_tool_keys();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                // Keys may have been re-recorded in Settings meanwhile.
                this.annotation_state.tool_keys = tools::stored_tool_keys();
            } else {
                this.annotation_state.shift_down = false;
                if !this.annotation_state.color_alert {
                    this.dismiss_tool_popover(cx);
                }
            }
        })
        .detach();
        for control in ALL_CONTROLS {
            self.annotation_state
                .tool_anchors
                .insert(control, BoundsCell::default());
        }
        for slider in ToolSlider::ALL {
            self.annotation_state
                .tool_slider_tracks
                .insert(slider, ui::SliderTrack::default());
        }
        let input = cx.new(|cx| ui::TextInputState::single_line(window, cx));
        let subscription = cx.subscribe_in(
            &input,
            window,
            move |this: &mut Self, _input, event: &ui::TextInputEvent, window, cx| {
                this.on_tool_hex_event(event, window, cx);
            },
        );
        self.text_subscriptions.push(subscription);
        self.annotation_state.hex_input = Some(input);
    }

    pub(crate) fn options_tool(&self) -> Tool {
        self.selected()
            .map(tools::tool_for_annotation)
            .unwrap_or(self.tool)
    }

    fn save_tools(&mut self) {
        let state = &mut self.annotation_state;
        state.tools.save_changes(&mut state.tools_saved);
    }

    pub(crate) fn select_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.tool = tool;
        if tool != Tool::Select {
            self.selected_annotation = None;
        }
        self.fade_out_tool_popover(cx);
        self.annotation_state.group_menu = None;
        self.annotation_state.lens.cancel();
        self.annotation_state.picking = false;
        #[cfg(target_os = "linux")]
        self.annotation_state.eyedropper.invalidate();
        let shown = self.annotation_state.tools.group_last;
        self.annotation_state.tools.remember_tool(tool);
        if self.annotation_state.tools.tool != tool
            || self.annotation_state.tools.group_last != shown
        {
            self.annotation_state.tools.tool = tool;
            self.save_tools();
        }
        cx.notify();
    }

    fn edit_selected(
        &mut self,
        change: impl FnOnce(&mut Annotation) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.selected_annotation.clone() else {
            return;
        };
        self.edit_project(
            move |project| {
                project
                    .annotations
                    .iter_mut()
                    .find(|annotation| annotation.id == id)
                    .is_some_and(change)
            },
            window,
            cx,
        );
    }

    /// Refits the box before the edit is recorded and saved, so undo and the
    /// saved project keep the width that matches the new font or size.
    fn edit_selected_text(
        &mut self,
        change: impl FnOnce(&mut Annotation) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self
            .selected()
            .filter(|annotation| annotation.annotation_type == AnnotationType::Text)
            .map(|annotation| annotation.id.clone())
        else {
            return;
        };
        if !self.annotation_mut(&id).is_some_and(change) {
            return;
        }
        self.fit_text_width(&id, window);
        self.commit_annotations(window, cx);
    }

    fn selection_is(&self, tool: Tool) -> bool {
        self.selected()
            .is_some_and(|annotation| tools::tool_for_annotation(annotation) == tool)
    }

    pub(super) fn set_tool_color(
        &mut self,
        color: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(color) = tools::normalize_hex(&color) else {
            return;
        };
        self.annotation_state.tools.color = color.clone();
        self.save_tools();
        self.edit_selected(move |annotation| tools::apply_color(annotation, &color), window, cx);
        cx.notify();
    }

    fn set_tool_size(&mut self, value: f64, window: &mut Window, cx: &mut Context<Self>) {
        let tool = self.options_tool();
        self.annotation_state.tools.set_size_for(tool, value);
        self.save_tools();
        if tool == Tool::Text {
            self.edit_selected_text(move |annotation| tools::apply_size(annotation, value), window, cx);
        } else if self.selected().is_some() {
            self.edit_selected(move |annotation| tools::apply_size(annotation, value), window, cx);
        }
        cx.notify();
    }

    fn set_arrow_style(&mut self, style: ArrowStyle, window: &mut Window, cx: &mut Context<Self>) {
        self.annotation_state.tools.arrow_style = style;
        self.save_tools();
        if self.selection_is(Tool::Arrow) {
            self.edit_selected(
                move |annotation| {
                    let entry = annotation.style.get_or_insert_with(Default::default);
                    if entry.arrow_style == Some(style) {
                        return false;
                    }
                    entry.arrow_style = Some(style);
                    if matches!(style, ArrowStyle::Curved | ArrowStyle::Double)
                        && entry.bend.is_none()
                    {
                        entry.bend = Some(0.);
                    }
                    true
                },
                window,
                cx,
            );
        }
        cx.notify();
    }

    fn set_text_style(&mut self, style: TextStyle, window: &mut Window, cx: &mut Context<Self>) {
        self.annotation_state.tools.text_style = style;
        self.save_tools();
        if self.selection_is(Tool::Text) {
            self.edit_selected_text(
                move |annotation| {
                    let entry = annotation.style.get_or_insert_with(Default::default);
                    if entry.text_style == Some(style) {
                        return false;
                    }
                    entry.text_style = Some(style);
                    true
                },
                window,
                cx,
            );
        }
        cx.notify();
    }

    fn set_redact_style(&mut self, style: RedactStyle, window: &mut Window, cx: &mut Context<Self>) {
        self.annotation_state.tools.redact_style = style;
        self.save_tools();
        if tools::restyle_redactions(&mut self.project.annotations, style) {
            self.commit_annotations(window, cx);
        }
        cx.notify();
    }

    fn set_spotlight_shape(
        &mut self,
        shape: SpotlightShape,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.annotation_state.tools.spotlight_shape = shape;
        self.save_tools();
        if self.selection_is(Tool::Spotlight) {
            self.edit_selected(
                move |annotation| {
                    let entry = annotation.style.get_or_insert_with(Default::default);
                    if entry.spotlight_shape == Some(shape) {
                        return false;
                    }
                    entry.spotlight_shape = Some(shape);
                    true
                },
                window,
                cx,
            );
        }
        cx.notify();
    }

    fn counter_choice(&self) -> (CounterStyle, i64) {
        let settings = &self.annotation_state.tools;
        tools::counter_sequence(&self.project.annotations)
            .unwrap_or((settings.counter_style, settings.counter_start))
    }

    fn set_counter_style(
        &mut self,
        style: CounterStyle,
        start: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = start.clamp(0, 9999);
        self.annotation_state.tools.counter_style = style;
        self.annotation_state.tools.counter_start = start;
        self.save_tools();
        self.edit_project(
            move |project| tools::restyle_counters(&mut project.annotations, style, start),
            window,
            cx,
        );
        cx.notify();
    }

    fn toggle_lock(&mut self, cx: &mut Context<Self>) {
        let tools = &mut self.annotation_state.tools;
        tools.lock_canvas = !tools.lock_canvas;
        self.save_tools();
        cx.notify();
    }

    fn tool_slider_value(&self, slider: ToolSlider) -> f32 {
        let settings = &self.annotation_state.tools;
        let selected = self.selected();
        match slider {
            ToolSlider::Intensity => selected
                .filter(|annotation| annotation.annotation_type == AnnotationType::Mask)
                .and_then(|annotation| annotation.mask_level)
                .unwrap_or(settings.redact_level) as f32,
            ToolSlider::Dim => selected
                .filter(|annotation| tools::is_kind(annotation, AnnotationKind::Spotlight))
                .map_or(settings.spotlight_dim, |annotation| annotation.opacity)
                as f32,
            ToolSlider::Opacity => selected
                .filter(|annotation| tools::is_kind(annotation, AnnotationKind::Highlighter))
                .map_or(settings.highlighter_opacity, |annotation| annotation.opacity)
                as f32,
        }
    }

    fn begin_tool_slider(
        &mut self,
        slider: ToolSlider,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.annotation_state.tool_slider.is_none() {
            self.history.pause();
        }
        self.annotation_state.tool_slider = Some(slider);
        self.apply_tool_slider(slider, position, window, cx);
        cx.notify();
    }

    fn apply_tool_slider(
        &mut self,
        slider: ToolSlider,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let track = self
            .annotation_state
            .tool_slider_tracks
            .get(&slider)
            .cloned()
            .unwrap_or_default();
        let (min, max, step) = slider.range();
        let Some(value) = ui::slider_value_at(&track, position, min, max, step) else {
            return;
        };
        let value = f64::from(value);
        let settings = &mut self.annotation_state.tools;
        let (tool, apply): (Tool, fn(&mut Annotation, f64) -> bool) = match slider {
            ToolSlider::Intensity => {
                settings.redact_level = value;
                (Tool::Mask, |annotation, value| {
                    if annotation.mask_level == Some(value) {
                        return false;
                    }
                    annotation.mask_level = Some(value);
                    true
                })
            }
            ToolSlider::Dim => {
                settings.spotlight_dim = value;
                (Tool::Spotlight, set_opacity)
            }
            ToolSlider::Opacity => {
                settings.highlighter_opacity = value;
                (Tool::Highlighter, set_opacity)
            }
        };
        if slider == ToolSlider::Dim {
            // One dim covers the page, so every spotlight takes the new value.
            self.edit_project(
                move |project| {
                    let mut changed = false;
                    for annotation in project.annotations.iter_mut().filter(|annotation| {
                        tools::is_kind(annotation, AnnotationKind::Spotlight)
                    }) {
                        changed |= apply(annotation, value);
                    }
                    changed
                },
                window,
                cx,
            );
        } else if self.selection_is(tool) {
            self.edit_selected(move |annotation| apply(annotation, value), window, cx);
        }
        cx.notify();
    }

    pub(super) fn end_tool_slider(&mut self, cx: &mut Context<Self>) {
        if self.annotation_state.tool_slider.take().is_some() {
            self.history.resume(&self.project);
            self.save_tools();
        }
        cx.notify();
    }

    fn arm_lens(&mut self, cx: &mut Context<Self>) {
        let armed = !self.annotation_state.lens.armed;
        self.select_tool(Tool::Select, cx);
        self.selected_annotation = None;
        self.annotation_state.lens.armed = armed;
        cx.notify();
    }

    pub(crate) fn annotation_key_down(
        &mut self,
        key: &str,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if key == "m"
            && modifiers.alt
            && !modifiers.shift
            && !modifiers.control
            && !modifiers.platform
        {
            self.arm_lens(cx);
            return true;
        }
        if key == "escape" && self.annotation_state.lens.cancel() {
            cx.notify();
            return true;
        }
        if key == "escape" {
            self.end_picker_drag(cx);
            if self.annotation_state.group_menu.take().is_some() {
                cx.notify();
                return true;
            }
            if self.annotation_state.tool_popover.take().is_some() {
                self.annotation_state.popover_fade = None;
                cx.notify();
                return true;
            }
            if self.annotation_state.picking {
                self.annotation_state.picking = false;
                cx.notify();
                return true;
            }
            return false;
        }
        if modifiers.platform || modifiers.control {
            if key == "d" && !modifiers.shift && !modifiers.alt {
                return self.duplicate_selected_annotation(window, cx);
            }
            return false;
        }
        if key == "enter" && !modifiers.shift && !modifiers.alt {
            return self.open_selected_text(window, cx);
        }
        if !modifiers.alt
            && let Some(offset) = tools::nudge(key, modifiers.shift)
        {
            return self.nudge_selected_annotation(offset, window, cx);
        }
        if modifiers.alt || modifiers.function {
            return false;
        }
        let slot = tools::slot_for_key(&self.annotation_state.tool_keys, key);
        if !modifiers.shift {
            if let Some(tools::KeySlot::Tool(tool)) = slot {
                self.select_tool(tool, cx);
                return true;
            }
            if let Some(index) = tools::size_index_for_key(key) {
                let tool = self.options_tool();
                if tools::controls(tool).iter().any(|control| {
                    matches!(control, Control::Size | Control::TextSize | Control::Intensity)
                }) {
                    let value = ToolSettings::key_sizes(tool)[index];
                    self.set_tool_size(value, window, cx);
                }
                return true;
            }
        }
        let plus_is_up = key == "+"
            && tools::key_for(&self.annotation_state.tool_keys, tools::KeySlot::SizeUp) == "=";
        let up = match slot {
            Some(tools::KeySlot::SizeUp) => true,
            Some(tools::KeySlot::SizeDown) => false,
            _ if plus_is_up => true,
            _ => return false,
        };
        let tool = self.options_tool();
        let current = self
            .selected()
            .and_then(tools::size_of)
            .unwrap_or_else(|| self.annotation_state.tools.size_for(tool));
        let value = tools::step_size(ToolSettings::step_sizes(tool), current, up);
        self.set_tool_size(value, window, cx);
        true
    }

    fn nudge_selected_annotation(
        &mut self,
        (dx, dy): (f64, f64),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(id) = self.selected_annotation.clone() else {
            return false;
        };
        let rect = self.annotation_image_rect();
        let Some(annotation) = self.annotation_mut(&id) else {
            return false;
        };
        annotation.x += dx;
        annotation.y += dy;
        if annotation.annotation_type == AnnotationType::Mask {
            annotation.x =
                clamp_value(annotation.x, rect.x, rect.x + rect.width - annotation.width);
            annotation.y = clamp_value(
                annotation.y,
                rect.y,
                rect.y + rect.height - annotation.height,
            );
        }
        self.commit_annotations(window, cx);
        true
    }

    pub(crate) fn duplicate_selected_annotation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(source) = self.selected().cloned() else {
            return false;
        };
        let offset = tools::DUPLICATE_OFFSET;
        let copy = tools::duplicate(&source, crate::store::new_uuid_v4(), (offset, offset));
        self.selected_annotation = Some(copy.id.clone());
        self.project.annotations.push(copy);
        self.commit_annotations(window, cx);
        true
    }

    fn tooltips_quiet(&self) -> bool {
        self.tool_popover_open() || self.header_menu_open()
    }

    pub(crate) fn render_tool_group(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let quiet = self.tooltips_quiet();
        let mut group = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(TOOL_HEIGHT))
            .rounded(px(TOOL_HEIGHT / 2.))
            .bg(Hsla::from(theme.editor.ctl_hover));
        for (index, slot) in tools::TOOL_SLOTS.into_iter().enumerate() {
            if index > 0 {
                group = group.child(div().w(px(1.)).h(px(14.)).flex_shrink_0());
            }
            group = group.child(self.render_tool_slot(index, slot, quiet, window, cx));
        }
        group = group.child(
            ui::EditorButton::plain(&theme, "lens-tool")
                .label(tr::screenshot_editor::lens())
                .height(px(26.))
                .pressed(self.annotation_state.lens.armed)
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.arm_lens(cx);
                })),
        );
        let cell = self.annotation_state.tool_group.clone();
        div()
            .relative()
            .flex_shrink_0()
            .child(
                canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(group)
            .into_any_element()
    }

    fn render_tool_slot(
        &self,
        index: usize,
        slot: tools::ToolSlot,
        quiet: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let (fade, hover_level) = crate::ui::hover_fade(
            window,
            cx,
            SharedString::from(format!("screenshot-tool-slot-hover-{index}")),
        );
        let (tool, group) = match slot {
            tools::ToolSlot::Single(tool) => (tool, None),
            tools::ToolSlot::Group(group) => {
                (self.annotation_state.tools.shown_in(group), Some(group))
            }
        };
        let active = match group {
            Some(group) => tools::ToolGroup::of(self.tool) == Some(group),
            None => self.tool == tool,
        };
        let menu_open = group.is_some() && self.annotation_state.group_menu == group;
        let foreground: Hsla = if active {
            theme.editor.accent_ink.into()
        } else {
            theme.editor.text_1.into()
        };
        let label = tool.label();
        let key = self.tool_key_label(tool);
        let slot_id = group.map_or(tool.id(), |group| group.id());
        let button = div()
            .id(SharedString::from(format!("screenshot-tool-{slot_id}")))
            .flex()
            .items_center()
            .justify_center()
            .w(px(TOOL_PITCH - 1.))
            .h(px(TOOL_HEIGHT))
            .rounded(px(TOOL_HEIGHT / 2.))
            .when(!active, |this| {
                this.active(|style| style.bg(Hsla::from(theme.editor.ctl_active)))
            })
            .child(
                svg()
                    .path(tool.icon())
                    .size(px(icon_px(tool)))
                    .text_color(foreground),
            )
            .when(!quiet, |this| {
                this.tooltip_show_delay(tools::TOOL_TOOLTIP_DELAY)
                    .tooltip(move |_window, cx| {
                        ToolTooltip::view(
                            tr::screenshot_tools::tool::with_key(label, &key),
                            theme,
                            cx,
                        )
                    })
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.begin_tool_hold(tool, window, cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                    this.end_tool_hold(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                    this.end_tool_hold(cx);
                }),
            )
            .on_click(cx.listener(move |this, _, _window, cx| {
                cx.stop_propagation();
                this.select_tool(tool, cx);
            }));
        let cell = self.annotation_state.slot_anchors[index].clone();
        div()
            .id(SharedString::from(format!("screenshot-tool-slot-{index}")))
            .relative()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .h(px(TOOL_HEIGHT))
            .rounded(px(TOOL_HEIGHT / 2.))
            .when(active, |this| {
                this.bg(selected_tool_fill(&theme))
                    .shadow(selected_tool_shadow(&theme))
            })
            .when(!active && menu_open, |this| this.bg(Hsla::from(theme.editor.ctl_active)))
            .when(!active && !menu_open && hover_level > 0., |this| {
                this.bg(Hsla::from(theme.editor.ctl_hover).opacity(hover_level))
            })
            .on_hover(move |hovered, _, cx| {
                fade.update(cx, |fade, cx| {
                    fade.set_hovered(*hovered);
                    cx.notify();
                });
            })
            .child(
                canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(button)
            .when_some(group, |this, group| {
                this.child(
                    div()
                        .id(SharedString::from(format!(
                            "screenshot-tool-group-{}",
                            group.id()
                        )))
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(GROUP_CHEVRON))
                        .h(px(TOOL_HEIGHT))
                        .mr(px(3.))
                        .rounded(px(TOOL_HEIGHT / 2.))
                        .when(!active, |this| this.active(|style| style.bg(theme.gray_5)))
                        .child(
                            svg()
                                .path("icons/chevron-down.svg")
                                .size(px(9.))
                                .text_color(foreground),
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            this.toggle_group_menu(group, cx);
                        })),
                )
            })
            .into_any_element()
    }

    fn toggle_group_menu(&mut self, group: tools::ToolGroup, cx: &mut Context<Self>) {
        let open = self.annotation_state.group_menu == Some(group);
        self.dismiss_tool_popover(cx);
        if !open {
            self.annotation_state.group_menu = Some(group);
        }
        cx.notify();
    }

    fn render_group_menu(
        &self,
        group: tools::ToolGroup,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let index = tools::TOOL_SLOTS
            .iter()
            .position(|slot| *slot == tools::ToolSlot::Group(group))?;
        let slot = self.annotation_state.slot_anchors[index].get()?;
        let theme = self.theme;
        let mut column = div().flex().flex_col();
        for &tool in group.tools() {
            let selected = self.tool == tool;
            let key = self.tool_key_label(tool);
            column = column.child(
                self.popover_row(
                    SharedString::from(format!("screenshot-tool-group-item-{}", tool.id())),
                    GROUP_ROW,
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .w_full()
                        .px(px(8.))
                        .child(div().w(px(12.)).when(selected, |this| this.child("✓")))
                        .child(
                            svg()
                                .path(tool.icon())
                                .size(px(icon_px(tool)))
                                .text_color(theme.gray_12),
                        )
                        .child(div().flex_1().child(tool.label()))
                        .child(div().text_color(theme.gray_10).child(key))
                        .into_any_element(),
                    move |this, _window, cx| this.select_tool(tool, cx),
                    cx,
                ),
            );
        }
        let viewport = window.viewport_size();
        let left = slot
            .origin
            .x
            .min(viewport.width - px(GROUP_MENU_WIDTH + 8.))
            .max(px(8.));
        Some(
            div()
                .id("screenshot-tool-group-menu")
                .occlude()
                .absolute()
                .left(left)
                .top(slot.origin.y + slot.size.height + px(6.))
                .w(px(GROUP_MENU_WIDTH))
                .p(px(POPOVER_INSET))
                .rounded(px(POPOVER_RADIUS))
                .border_1()
                .border_color(theme.gray_5)
                .bg(theme.gray_2)
                .shadow_lg()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(column)
                .into_any_element(),
        )
    }

    fn render_held_hint(&self) -> Option<AnyElement> {
        let (tool, shown) = self.annotation_state.held_tool?;
        if !shown {
            return None;
        }
        let index = tools::TOOL_SLOTS
            .iter()
            .position(|slot| *slot == tools::slot_of(tool))?;
        let slot = self.annotation_state.slot_anchors[index].get()?;
        let theme = self.theme;
        Some(
            div()
                .absolute()
                .left(slot.origin.x + px(7.))
                .top(slot.origin.y + slot.size.height + px(4.))
                .min_w(px(20.))
                .h(px(18.))
                .px(px(5.))
                .rounded(px(5.))
                .bg(theme.gray_12)
                .text_color(theme.gray_1)
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .flex()
                .items_center()
                .justify_center()
                .child(self.tool_key_label(tool))
                .into_any_element(),
        )
    }

    fn tool_key_label(&self, tool: Tool) -> String {
        tools::key_for(&self.annotation_state.tool_keys, tools::KeySlot::Tool(tool)).to_uppercase()
    }

    fn begin_tool_hold(&mut self, tool: Tool, window: &mut Window, cx: &mut Context<Self>) {
        self.annotation_state.held_tool = Some((tool, false));
        self.annotation_state.held_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(HOLD_HINT_DELAY).await;
            this.update(cx, |this, cx| {
                if let Some((held, _)) = this.annotation_state.held_tool
                    && held == tool
                {
                    this.annotation_state.held_tool = Some((tool, true));
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn end_tool_hold(&mut self, cx: &mut Context<Self>) {
        self.annotation_state.held_task = None;
        if self.annotation_state.held_tool.take().is_some() {
            cx.notify();
        }
    }

    fn tool_anchor(&self, control: Control, child: impl IntoElement) -> AnyElement {
        let cell = self
            .annotation_state
            .tool_anchors
            .get(&control)
            .cloned()
            .unwrap_or_default();
        div()
            .relative()
            .flex_shrink_0()
            .child(
                canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(child)
            .into_any_element()
    }

    fn control_button(
        &self,
        id: &'static str,
        popover: ToolPopover,
        tooltip: &'static str,
        content: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let open = self.annotation_state.tool_popover == Some(popover);
        self.tool_anchor(
            popover.anchor(),
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(3.))
                .h(px(CONTROL_SIZE.1))
                .min_w(px(CONTROL_SIZE.0))
                .px(px(7.))
                .rounded(px(CONTROL_SIZE.1 / 2.))
                .bg(if open { theme.gray_5 } else { theme.gray_3 })
                .child(content)
                .child(
                    svg()
                        .path("icons/chevron-down.svg")
                        .size(px(10.))
                        .text_color(theme.gray_10),
                )
                .when(!open && !self.tooltips_quiet(), |this| {
                    this.tooltip_show_delay(tools::TOOL_TOOLTIP_DELAY)
                        .tooltip(move |_window, cx| ToolTooltip::view(tooltip, theme, cx))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.toggle_tool_popover(popover, window, cx);
                    }),
                ),
        )
    }

    fn more_colors_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let open = self.annotation_state.tool_popover == Some(ToolPopover::Color);
        let tooltip = tr::screenshot_tools::control::more_colors();
        self.tool_anchor(
            Control::Color,
            div()
                .id("screenshot-tool-color")
                .flex()
                .items_center()
                .justify_center()
                .size(px(INLINE_SWATCH))
                .flex_shrink_0()
                .rounded_full()
                .bg(if open { theme.gray_5 } else { theme.gray_3 })
                .hover(|style| style.bg(theme.gray_4))
                .child(
                    svg()
                        .path("icons/plus.svg")
                        .size(px(12.))
                        .text_color(theme.gray_11),
                )
                .when(!open && !self.tooltips_quiet(), |this| {
                    this.tooltip_show_delay(tools::TOOL_TOOLTIP_DELAY)
                        .tooltip(move |_window, cx| ToolTooltip::view(tooltip, theme, cx))
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.annotation_state.custom_open = true;
                        this.toggle_tool_popover(ToolPopover::Color, window, cx);
                    }),
                ),
        )
    }

    fn toggle_tool_popover(
        &mut self,
        popover: ToolPopover,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.annotation_state.tool_popover =
            if self.annotation_state.tool_popover == Some(popover) {
                None
            } else {
                self.dismiss_chrome_popups();
                self.annotation_state.popover_fade = None;
                self.annotation_state.own_button_close = false;
                self.annotation_state.picker_hsv = None;
                self.annotation_state.favorite_menu = None;
                self.annotation_state.favorite_hover = None;
                self.annotation_state.counter_size_open = false;
                self.annotation_state.tools.refresh_settings();
                self.sync_favorites();
                if popover == ToolPopover::Color
                    && let Some(input) = self.annotation_state.hex_input.clone()
                {
                    let color = self.current_color();
                    input.update(cx, |input, cx| input.set_text(color, cx));
                    self.annotation_state.hex_edited = false;
                }
                let focus = self.focus.clone();
                window.focus(&focus, cx);
                Some(popover)
            };
        cx.notify();
    }

    fn current_color(&self) -> String {
        self.selected()
            .filter(|annotation| {
                tools::controls(tools::tool_for_annotation(annotation)).contains(&Control::Color)
            })
            .map(tools::color_of)
            .unwrap_or_else(|| self.annotation_state.tools.color.clone())
    }

    fn control_element(
        &self,
        control: Control,
        quiet: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = self.theme;
        let settings = &self.annotation_state.tools;
        let element = match control {
            Control::Color => self.more_colors_button(cx),
            Control::Size => self.control_button(
                "screenshot-tool-size",
                ToolPopover::Size,
                tr::screenshot_tools::control::thickness(),
                svg()
                    .path("icons/line-weight.svg")
                    .size(px(14.))
                    .text_color(theme.gray_12)
                    .into_any_element(),
                cx,
            ),
            Control::TextSize => {
                let size = self
                    .selected()
                    .filter(|annotation| annotation.annotation_type == AnnotationType::Text)
                    .map_or(settings.text_size, |annotation| annotation.height);
                self.control_button(
                    "screenshot-tool-text-size",
                    ToolPopover::Size,
                    tr::screenshot_tools::control::size_label(),
                    div()
                        .text_size(px(12.))
                        .text_color(theme.gray_12)
                        .child(tr::screenshot_tools::control::points(&format!(
                            "{}",
                            size.round() as i64
                        )))
                        .into_any_element(),
                    cx,
                )
            }
            Control::ArrowStyle => {
                let style = self
                    .selected()
                    .filter(|annotation| annotation.annotation_type == AnnotationType::Arrow)
                    .map_or(settings.arrow_style, tools::arrow_style_of);
                let icon = ARROW_STYLES
                    .iter()
                    .find(|(entry, _)| *entry == style)
                    .map_or("icons/arrow-standard.svg", |(_, icon)| icon);
                self.control_button(
                    "screenshot-tool-arrow-style",
                    ToolPopover::ArrowStyle,
                    tr::screenshot_tools::control::arrow_style(),
                    svg()
                        .path(icon)
                        .size(px(14.))
                        .text_color(theme.gray_12)
                        .into_any_element(),
                    cx,
                )
            }
            Control::TextStyle => self.control_button(
                "screenshot-tool-text-style",
                ToolPopover::TextStyle,
                tr::screenshot_tools::control::text_style(),
                div()
                    .text_size(px(14.))
                    .italic()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.gray_12)
                    .child("A")
                    .into_any_element(),
                cx,
            ),
            Control::RedactStyle => {
                let style = self
                    .selected()
                    .and_then(tools::redact_style_of)
                    .unwrap_or(settings.redact_style);
                let icon = REDACT_STYLES
                    .iter()
                    .find(|(entry, _)| *entry == style)
                    .map_or("icons/pixelate.svg", |(_, icon)| icon);
                self.control_button(
                    "screenshot-tool-redact-style",
                    ToolPopover::RedactStyle,
                    tr::screenshot_tools::control::redact_style(),
                    svg()
                        .path(icon)
                        .size(px(14.))
                        .text_color(theme.gray_12)
                        .into_any_element(),
                    cx,
                )
            }
            Control::SpotlightShape => {
                let shape = self
                    .selected()
                    .filter(|annotation| tools::is_kind(annotation, AnnotationKind::Spotlight))
                    .map_or(settings.spotlight_shape, tools::spotlight_shape_of);
                let icon = SPOTLIGHT_SHAPES
                    .iter()
                    .find(|(entry, _)| *entry == shape)
                    .map_or("icons/square-rounded.svg", |(_, icon)| icon);
                self.control_button(
                    "screenshot-tool-spotlight-shape",
                    ToolPopover::SpotlightShape,
                    tr::screenshot_tools::control::spotlight_shape(),
                    svg()
                        .path(icon)
                        .size(px(14.))
                        .text_color(theme.gray_12)
                        .into_any_element(),
                    cx,
                )
            }
            Control::CounterStyle => self.control_button(
                "screenshot-tool-counter-style",
                ToolPopover::CounterStyle,
                tr::screenshot_tools::control::counter_style(),
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.gray_12)
                    .child(match settings.counter_style {
                        CounterStyle::Numbers => "123",
                        CounterStyle::UpperLetters => "ABC",
                        CounterStyle::Roman => "I II",
                        CounterStyle::LowerLetters => "abc",
                    })
                    .into_any_element(),
                cx,
            ),
            Control::Intensity
                if self
                    .selected()
                    .filter(|annotation| annotation.annotation_type == AnnotationType::Mask)
                    .map_or(self.annotation_state.tools.redact_style, |mask| {
                        tools::redact_style_of(mask).unwrap_or(RedactStyle::Pixelate)
                    })
                    == RedactStyle::BlackOut =>
            {
                return None;
            }
            Control::Intensity => self.render_tool_slider(ToolSlider::Intensity, cx),
            Control::Dim => self.render_tool_slider(ToolSlider::Dim, cx),
            Control::Opacity => self.render_tool_slider(ToolSlider::Opacity, cx),
            Control::Lock => {
                let locked = settings.lock_canvas;
                self.tool_anchor(
                    Control::Lock,
                    div()
                        .id("screenshot-tool-lock")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(28.))
                        .rounded_full()
                        .bg(if locked { theme.blue_9 } else { theme.gray_3 })
                        .hover(|style| style.opacity(0.9))
                        .child(
                            svg()
                                .path(if locked {
                                    "icons/lock.svg"
                                } else {
                                    "icons/lock-open.svg"
                                })
                                .size(px(14.))
                                .text_color(if locked {
                                    gpui::white()
                                } else {
                                    theme.gray_12.into()
                                }),
                        )
                        .when(!quiet, |this| {
                            this.tooltip_show_delay(tools::TOOL_TOOLTIP_DELAY).tooltip(
                                move |_window, cx| {
                                    ToolTooltip::view(
                                        tr::screenshot_tools::control::lock_canvas(),
                                        theme,
                                        cx,
                                    )
                                },
                            )
                        })
                        .on_click(cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.toggle_lock(cx);
                        })),
                )
            }
        };
        Some(element)
    }

    pub(crate) fn properties_row_visible(&self) -> bool {
        self.crop.is_none()
    }

    // Shown for every tool, even with nothing to change, so the canvas never moves on a tool switch.
    pub(crate) fn render_properties_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.properties_row_visible() {
            return None;
        }
        let theme = self.theme;
        let quiet = self.tooltips_quiet();
        let controls = tools::controls(self.options_tool());
        let mut row = div()
            .id("screenshot-properties-row")
            .occlude()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(20.))
            .w_full()
            .h(px(PROPERTIES_ROW_HEIGHT))
            .flex_shrink_0()
            .px(px(16.))
            .overflow_hidden()
            .border_b_1()
            .border_color(crate::screenshot_canvas::chrome_line(&theme))
            .bg(crate::screenshot_canvas::chrome_bg(&theme))
            .text_size(px(12.))
            .text_color(theme.gray_11);
        if self.annotation_state.lens.armed {
            return Some(
                row.child(tr::screenshot_editor::lens_hint())
                    .into_any_element(),
            );
        }
        if let Some(lens) = self.selected().and_then(lens::source) {
            for (i, label) in [
                format!("{}×", lens.zoom),
                "○ / □".to_string(),
                tr::screenshot_editor::lens_shadow().to_string(),
            ]
            .into_iter()
            .enumerate()
            {
                row = row.child(
                    ui::EditorButton::plain(&theme, ["lens-zoom", "lens-shape", "lens-shadow"][i])
                        .label(label)
                        .height(px(26.))
                        .pressed(
                            i == 2
                                && self.selected().and_then(|a| a.style.as_ref()?.shadow)
                                    == Some(true),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.edit_selected(
                                move |a| {
                                    let Some(style) = a.style.as_mut() else {
                                        return false;
                                    };
                                    let Some(lens) = style.magnifier.as_mut() else {
                                        return false;
                                    };
                                    match i {
                                        0 => {
                                            lens.zoom =
                                                if lens.zoom >= 4. { 2. } else { lens.zoom + 1. }
                                        }
                                        1 => {
                                            a.annotation_type =
                                                if a.annotation_type == AnnotationType::Circle {
                                                    AnnotationType::Rectangle
                                                } else {
                                                    AnnotationType::Circle
                                                }
                                        }
                                        _ => style.shadow = Some(!style.shadow.unwrap_or_default()),
                                    }
                                    true
                                },
                                window,
                                cx,
                            );
                        })),
                );
            }
            row = row.child(tr::screenshot_editor::lens_source());
        }
        if controls.is_empty() {
            return Some(
                row.child(tr::screenshot_tools::control::none())
                    .into_any_element(),
            );
        }
        for &control in controls {
            let Some(element) = self.control_element(control, quiet, cx) else {
                continue;
            };
            let label = match control {
                Control::Color | Control::Lock => None,
                Control::Size | Control::TextSize => {
                    Some(tr::screenshot_tools::control::size_label())
                }
                Control::ArrowStyle => Some(tr::screenshot_tools::control::arrow_style()),
                Control::TextStyle => Some(tr::screenshot_tools::control::text_style()),
                Control::RedactStyle => Some(tr::screenshot_tools::control::redact_style()),
                Control::SpotlightShape => Some(tr::screenshot_tools::control::spotlight_shape()),
                Control::CounterStyle => Some(tr::screenshot_tools::control::counter_style()),
                Control::Intensity => Some(tr::screenshot_tools::control::intensity()),
                Control::Dim => Some(tr::screenshot_tools::control::dim()),
                Control::Opacity => None,
            };
            let mut group = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .flex_shrink_0();
            if control == Control::Color {
                group = group.child(self.render_inline_swatches(cx));
            }
            row = row.child(
                group
                    .when_some(label, |this, label| this.child(label))
                    .child(element),
            );
        }
        Some(row.into_any_element())
    }

    fn render_inline_swatches(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.current_color();
        let mut swatches = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(INLINE_SWATCH_GAP));
        for (hex, name) in tools::PALETTE {
            let selected = current.eq_ignore_ascii_case(hex);
            let color = hex_hsla(hex);
            let hex_owned = hex.to_string();
            let theme = self.theme;
            swatches = swatches.child(
                div()
                    .id(SharedString::from(format!("screenshot-row-swatch-{hex}")))
                    .relative()
                    .size(px(INLINE_SWATCH))
                    .flex_shrink_0()
                    .when(selected, |this| {
                        this.child(
                            div()
                                .absolute()
                                .left(px(-3.))
                                .top(px(-3.))
                                .size(px(INLINE_SWATCH + 6.))
                                .rounded_full()
                                .border_2()
                                .border_color(color.opacity(0.55)),
                        )
                    })
                    .child(
                        div()
                            .size_full()
                            .rounded_full()
                            .border_1()
                            .border_color(gpui::black().opacity(0.25))
                            .bg(color),
                    )
                    .when(!self.tooltips_quiet(), |this| {
                        this.tooltip_show_delay(tools::TOOL_TOOLTIP_DELAY)
                            .tooltip(move |_window, cx| ToolTooltip::view(name(), theme, cx))
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.fade_out_tool_popover(cx);
                        this.set_tool_color(hex_owned.clone(), window, cx);
                    })),
            );
        }
        if !tools::PALETTE
            .iter()
            .any(|(hex, _)| current.eq_ignore_ascii_case(hex))
        {
            let color = hex_hsla(&current);
            swatches = swatches.child(
                div()
                    .id("screenshot-row-swatch-custom")
                    .relative()
                    .size(px(INLINE_SWATCH))
                    .flex_shrink_0()
                    .child(
                        div()
                            .absolute()
                            .left(px(-3.))
                            .top(px(-3.))
                            .size(px(INLINE_SWATCH + 6.))
                            .rounded_full()
                            .border_2()
                            .border_color(color.opacity(0.55)),
                    )
                    .child(
                        div()
                            .size_full()
                            .rounded_full()
                            .border_1()
                            .border_color(gpui::black().opacity(0.25))
                            .bg(color),
                    ),
            );
        }
        swatches.into_any_element()
    }

    fn render_tool_slider(&self, slider: ToolSlider, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let (min, max, _) = slider.range();
        let value = self.tool_slider_value(slider);
        let fraction = ((value - min) / (max - min).max(f32::EPSILON)).clamp(0., 1.);
        let track = self
            .annotation_state
            .tool_slider_tracks
            .get(&slider)
            .cloned()
            .unwrap_or_default();
        self.tool_anchor(
            slider.control(),
            ui::Slider::new(
                SharedString::from(format!("screenshot-tool-slider-{}", slider.id())),
                fraction,
                track,
            )
            .row_width(px(100.))
            .track(px(4.), theme.gray_5.into())
            .fill(theme.blue_9.into())
            .thumb(px(14.), gpui::white(), Some(theme.gray_6.into()))
            .thumb_width(px(20.))
            .on_drag_start(cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.begin_tool_slider(slider, event.position, window, cx);
            })),
        )
    }

    pub(super) fn render_tool_overlays(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut layers: Vec<AnyElement> = self.render_held_hint().into_iter().collect();
        if let Some(slider) = self.annotation_state.tool_slider {
            layers.push(
                ui::Slider::drag_layer(
                    "screenshot-tool-slider-drag",
                    cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                        this.apply_tool_slider(slider, event.position, window, cx);
                    }),
                    cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                        this.end_tool_slider(cx);
                    }),
                )
                .into_any_element(),
            );
        }
        if let Some(group) = self.annotation_state.group_menu {
            layers.push(
                div()
                    .id("screenshot-tool-group-backdrop")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            this.annotation_state.group_menu = None;
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
            layers.extend(self.render_group_menu(group, window, cx));
        }
        if let Some(popover) = self.annotation_state.tool_popover {
            layers.push(
                div()
                    .id("screenshot-tool-popover-backdrop")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            this.popover_backdrop_down(event.position, cx);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, window, cx| {
                            this.popover_backdrop_up(window, cx);
                        }),
                    )
                    .into_any_element(),
            );
            layers.push(self.popover_panel(popover, 1., window, cx));
            if popover == ToolPopover::CounterStyle && self.annotation_state.counter_size_open {
                layers.extend(self.render_counter_size_menu(1., window, cx));
            }
            if popover == ToolPopover::Color {
                layers.extend(self.render_favorite_menu(cx));
            }
            if let Some(part) = self.annotation_state.picker_drag {
                layers.push(
                    ui::Slider::drag_layer(
                        "screenshot-tool-picker-drag",
                        cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                            this.apply_picker(part, event.position, window, cx);
                        }),
                        cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                            this.end_picker_drag(cx);
                        }),
                    )
                    .into_any_element(),
                );
            }
        } else if let Some((popover, started)) = self.annotation_state.popover_fade {
            let opacity = tools::popover_fade_opacity(started.elapsed());
            if opacity > 0. {
                window.request_animation_frame();
                layers.push(self.popover_panel(popover, opacity, window, cx));
                if popover == ToolPopover::CounterStyle && self.annotation_state.counter_size_open {
                    layers.extend(self.render_counter_size_menu(opacity, window, cx));
                }
            }
        }
        layers
    }

    fn popover_panel(
        &self,
        popover: ToolPopover,
        opacity: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let anchor = self
            .annotation_state
            .tool_anchors
            .get(&popover.anchor())
            .and_then(|cell| cell.get());
        let viewport = window.viewport_size();
        let content = match popover {
            ToolPopover::Color => self.render_color_popover(cx),
            ToolPopover::Size => self.render_size_popover(cx),
            ToolPopover::ArrowStyle => self.render_arrow_popover(cx),
            ToolPopover::TextStyle => self.render_text_style_popover(cx),
            ToolPopover::RedactStyle => self.render_redact_popover(cx),
            ToolPopover::SpotlightShape => self.render_spotlight_popover(cx),
            ToolPopover::CounterStyle => self.render_counter_popover(cx),
        };
        let (width, placement) = self.popover_layout(popover);
        let (anchor_x, anchor_y, anchor_w, anchor_h) = anchor.map_or((16., 12., 42., 28.), |bounds| {
            (
                f32::from(bounds.origin.x),
                f32::from(bounds.origin.y),
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
            )
        });
        let (left, top) = match placement {
            Placement::Below => (
                anchor_x + anchor_w / 2. - width / 2.,
                (anchor_y + anchor_h / 2.) * 2. + 1.,
            ),
            Placement::Centered => (anchor_x + anchor_w / 2. - width / 2., anchor_y),
            Placement::Over => (anchor_x - 11., anchor_y),
        };
        let left = left.clamp(8., (f32::from(viewport.width) - width - 8.).max(8.));
        let top = top.max(4.);
        div()
            .id(if opacity < 1. {
                "screenshot-tool-popover-closing"
            } else {
                "screenshot-tool-popover"
            })
            .occlude()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .p(px(POPOVER_INSET))
            .rounded(px(POPOVER_RADIUS))
            .border_1()
            .border_color(self.theme.gray_5)
            .bg(self.theme.gray_2)
            .shadow_lg()
            .opacity(opacity)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(content)
            .when(opacity < 1., |panel| {
                panel.child(div().absolute().top_0().left_0().size_full().occlude())
            })
            .into_any_element()
    }

    /// A press outside the popover starts its fade at once; a press on the
    /// button that opened it waits for the release (MOTION-SPEC rows 69-70).
    fn popover_backdrop_down(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let on_own_button = self.annotation_state.tool_popover.is_some_and(|popover| {
            self.annotation_state
                .tool_anchors
                .get(&popover.anchor())
                .and_then(|cell| cell.get())
                .is_some_and(|bounds| bounds.contains(&position))
        });
        if on_own_button {
            self.annotation_state.own_button_close = true;
        } else {
            self.fade_out_tool_popover(cx);
        }
    }

    fn popover_backdrop_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.annotation_state.own_button_close) {
            return;
        }
        let Some(popover) = self.annotation_state.tool_popover else {
            return;
        };
        self.annotation_state.popover_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(tools::OWN_BUTTON_CLOSE_DELAY)
                .await;
            this.update(cx, |this, cx| {
                if this.annotation_state.tool_popover == Some(popover) {
                    this.fade_out_tool_popover(cx);
                }
            })
            .ok();
        }));
    }

    pub(crate) fn dismiss_tool_popover(&mut self, cx: &mut Context<Self>) {
        self.annotation_state.own_button_close = false;
        self.annotation_state.favorite_menu = None;
        self.end_picker_drag(cx);
        self.annotation_state.popover_fade = None;
        let group_menu = self.annotation_state.group_menu.take().is_some();
        if self.annotation_state.tool_popover.take().is_some() || group_menu {
            cx.notify();
        }
    }

    /// A tool popover or a toolbar group menu is open: the canvas's own tooltips
    /// stay hidden, and Esc closes it before the editor.
    pub(crate) fn tool_popover_open(&self) -> bool {
        self.annotation_state.tool_popover.is_some() || self.annotation_state.group_menu.is_some()
    }

    /// The canvas colour pick is armed; Esc cancels it instead of closing.
    pub(crate) fn tool_picking(&self) -> bool {
        self.annotation_state.picking
            || self.annotation_state.lens.armed
            || self.annotation_state.lens.dragging()
    }

    pub(super) fn fade_out_tool_popover(&mut self, cx: &mut Context<Self>) {
        self.annotation_state.own_button_close = false;
        self.annotation_state.favorite_menu = None;
        self.end_picker_drag(cx);
        if let Some(popover) = self.annotation_state.tool_popover.take() {
            self.annotation_state.popover_fade = Some((popover, std::time::Instant::now()));
        }
        cx.notify();
    }

    fn popover_layout(&self, popover: ToolPopover) -> (f32, Placement) {
        match popover {
            ToolPopover::Color => (
                match (
                    self.annotation_state.tools.show_color_names,
                    self.annotation_state.custom_open,
                ) {
                    (names, true) => {
                        (if names { 186. } else { 40. }) + 32. + PICKER_WIDTH + 16. + 12.
                    }
                    (true, false) => 196.,
                    (false, false) => 52.,
                },
                Placement::Below,
            ),
            ToolPopover::Size if self.options_tool() == Tool::Text => (119., Placement::Over),
            ToolPopover::Size => (61., Placement::Centered),
            ToolPopover::ArrowStyle => (149., Placement::Over),
            ToolPopover::TextStyle => (187., Placement::Over),
            ToolPopover::RedactStyle => (141., Placement::Over),
            ToolPopover::SpotlightShape => (52., Placement::Over),
            ToolPopover::CounterStyle => (224., Placement::Over),
        }
    }

    fn popover_row(
        &self,
        id: SharedString,
        height: f32,
        content: AnyElement,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(px(height))
            .rounded(px(5.))
            .text_color(theme.gray_12)
            .hover(|style| style.bg(theme.blue_9).text_color(gpui::white()))
            .text_size(px(13.))
            .child(content)
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on_click(this, window, cx);
            }))
            .into_any_element()
    }

    fn render_color_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let current = self.current_color();
        let names = self.annotation_state.tools.show_color_names;
        let swatch = move |hex: &str, selected: bool| {
            let color = hex_hsla(hex);
            div()
                .relative()
                .size(px(SWATCH))
                .flex_shrink_0()
                .when(selected, |this| {
                    this.child(
                        div()
                            .absolute()
                            .left(px(-5.))
                            .top(px(-5.))
                            .size(px(SWATCH + 10.))
                            .rounded_full()
                            .border_3()
                            .border_color(color.opacity(0.45)),
                    )
                })
                .child(
                    div()
                        .size_full()
                        .rounded_full()
                        .border_1()
                        .border_color(gpui::black().opacity(0.25))
                        .bg(color),
                )
        };
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(SWATCH_PITCH - SWATCH))
            .pt(px(7.))
            .pb(px(8.))
            .when(!names && !self.annotation_state.custom_open, |this| this.items_center());
        for (hex, name) in tools::PALETTE {
            let selected = current.eq_ignore_ascii_case(hex);
            let hex_owned = hex.to_string();
            column = column.child(
                div()
                    .id(SharedString::from(format!("screenshot-tool-swatch-{hex}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .when(names || self.annotation_state.custom_open, |this| this.px(px(8.)))
                    .text_size(px(13.))
                    .text_color(theme.gray_12)
                    .child(swatch(hex, selected))
                    .when(names, |this| this.child(name()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.fade_out_tool_popover(cx);
                        this.set_tool_color(hex_owned.clone(), window, cx);
                    })),
            );
        }
        let custom_open = self.annotation_state.custom_open;
        column = column
            .child(
                div()
                    .h(px(1.))
                    .w(px(SWATCH + 2.))
                    .mt(px(8. - (SWATCH_PITCH - SWATCH)))
                    .mb(px(9. - (SWATCH_PITCH - SWATCH)))
                    .bg(theme.gray_5),
            )
            .child(
                div()
                    .id("screenshot-tool-custom-color")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .when(names || custom_open, |this| this.px(px(8.)))
                    .text_size(px(13.))
                    .text_color(theme.gray_12)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(SWATCH))
                            .rounded_full()
                            .border_1()
                            .border_color(theme.gray_7)
                            .when(custom_open, |this| this.bg(theme.gray_5))
                            .child(svg().path("icons/palette.svg").size(px(14.)).text_color(theme.gray_12)),
                    )
                    .when(names, |this| this.child(tr::screenshot_tools::color::custom()))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.annotation_state.custom_open = !this.annotation_state.custom_open;
                        cx.notify();
                    })),
            );
        if !custom_open {
            return column.into_any_element();
        }

        let favorites = self.annotation_state.tools.favorites.clone();
        let hovered = self.annotation_state.favorite_hover.clone();
        let mut saved = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(SWATCH_PITCH - SWATCH))
            .pt(px(7.))
            .pb(px(8.))
            .px(px(4.));
        for slot in 0..tools::FAVORITES_LIMIT {
            let Some(color) = favorites.get(slot).cloned() else {
                saved = saved.child(
                    div()
                        .size(px(SWATCH))
                        .flex_shrink_0()
                        .rounded_full()
                        .border_1()
                        .border_dashed()
                        .border_color(theme.gray_7),
                );
                continue;
            };
            let selected = current.eq_ignore_ascii_case(&color);
            let (pick, menu, hover, remove) =
                (color.clone(), color.clone(), color.clone(), color.clone());
            let show_badge = hovered.as_deref() == Some(color.as_str());
            saved = saved.child(
                div()
                    .id(SharedString::from(format!("screenshot-tool-favorite-{slot}")))
                    .relative()
                    .child(swatch(&color, selected))
                    .when(show_badge, |this| {
                        this.child(
                            div()
                                .id(SharedString::from(format!("screenshot-tool-favorite-x-{slot}")))
                                .absolute()
                                .left(px(-4.))
                                .top(px(-4.))
                                .size(px(13.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .border_1()
                                .border_color(gpui::white())
                                .bg(gpui::rgb(0x3a3a3c))
                                .child(svg().path("icons/x.svg").size(px(7.)).text_color(gpui::white()))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _window, cx| {
                                    cx.stop_propagation();
                                    this.remove_favorite(&remove, cx);
                                })),
                        )
                    })
                    .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                        let state = &mut this.annotation_state;
                        if *hovered {
                            state.favorite_hover = Some(hover.clone());
                        } else if state.favorite_hover.as_deref() == Some(hover.as_str()) {
                            state.favorite_hover = None;
                        }
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            this.annotation_state.favorite_menu = Some((menu.clone(), event.position));
                            cx.notify();
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.annotation_state.picker_hsv = None;
                        this.set_tool_color(pick.clone(), window, cx);
                        this.sync_hex_field(cx);
                    })),
            );
        }
        let collapse = div()
            .id("screenshot-tool-picker-collapse")
            .flex()
            .items_center()
            .justify_center()
            .size(px(SWATCH))
            .rounded_full()
            .bg(theme.gray_4)
            .hover(|style| style.bg(theme.gray_5))
            .child(svg().path("icons/chevron-left.svg").size(px(12.)).text_color(theme.gray_12))
            .on_click(cx.listener(|this, _, _window, cx| {
                cx.stop_propagation();
                this.annotation_state.custom_open = false;
                cx.notify();
            }));
        let saved = saved.child(
            div()
                .h(px(1.))
                .w(px(SWATCH + 2.))
                .mt(px(8. - (SWATCH_PITCH - SWATCH)))
                .mb(px(9. - (SWATCH_PITCH - SWATCH)))
                .bg(theme.gray_5),
        );
        div()
            .flex()
            .flex_row()
            .child(column)
            .child(saved.child(collapse))
            .child(self.render_picker_pane(&current, cx))
            .into_any_element()
    }

    fn picker_hsv(&self, current: &str) -> (f32, f32, f32) {
        self.annotation_state.picker_hsv.unwrap_or_else(|| {
            let rgb = hex_to_rgb(current).map_or([0, 0, 0], |rgba| [rgba[0], rgba[1], rgba[2]]);
            ui::rgb_to_hsv(rgb)
        })
    }

    fn render_picker_pane(&self, current: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let (hue, sat, val) = self.picker_hsv(current);
        let rgb = ui::hsv_to_rgb(hue, sat, val);
        let hue_rgb = ui::hsv_to_rgb(hue, 1., 1.);
        let color = |rgb: [u8; 3]| -> Hsla { gpui::rgb(u32::from_be_bytes([0, rgb[0], rgb[1], rgb[2]])).into() };
        let sv_cell = self.annotation_state.picker_sv.clone();
        let hue_cell = self.annotation_state.picker_hue.clone();
        const HUE_LEGS: [([u8; 3], [u8; 3]); 6] = [
            ([255, 0, 0], [255, 255, 0]),
            ([255, 255, 0], [0, 255, 0]),
            ([0, 255, 0], [0, 255, 255]),
            ([0, 255, 255], [0, 0, 255]),
            ([0, 0, 255], [255, 0, 255]),
            ([255, 0, 255], [255, 0, 0]),
        ];
        let field = div()
            .id("screenshot-tool-picker-sv")
            .relative()
            .w(px(PICKER_WIDTH))
            .h(px(PICKER_FIELD))
            .rounded(px(6.))
            .overflow_hidden()
            .bg(gpui::linear_gradient(
                90.,
                gpui::linear_color_stop(gpui::white(), 0.),
                gpui::linear_color_stop(color(hue_rgb), 1.),
            ))
            .child(
                canvas(move |bounds, _, _| sv_cell.set(Some(bounds)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(div().size_full().bg(gpui::linear_gradient(
                180.,
                gpui::linear_color_stop(gpui::transparent_black(), 0.),
                gpui::linear_color_stop(gpui::black(), 1.),
            )))
            .child(
                div()
                    .absolute()
                    .left(px(sat * PICKER_WIDTH - 7.))
                    .top(px((1. - val) * PICKER_FIELD - 7.))
                    .size(px(14.))
                    .rounded_full()
                    .border_2()
                    .border_color(gpui::white())
                    .bg(color(rgb)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.begin_picker_drag(PickerPart::Field, event.position, window, cx);
                }),
            );
        let rail = div()
            .id("screenshot-tool-picker-hue")
            .relative()
            .flex_1()
            .h(px(10.))
            .child(
                canvas(move |bounds, _, _| hue_cell.set(Some(bounds)), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .size_full()
                    .rounded_full()
                    .overflow_hidden()
                    .children(HUE_LEGS.iter().map(|(from, to)| {
                        div().flex_1().h_full().bg(gpui::linear_gradient(
                            90.,
                            gpui::linear_color_stop(color(*from), 0.),
                            gpui::linear_color_stop(color(*to), 1.),
                        ))
                    })),
            )
            .child(
                div()
                    .absolute()
                    .left(gpui::relative(hue / 360.))
                    .ml(px(-7.))
                    .top(px(-2.))
                    .size(px(14.))
                    .rounded_full()
                    .border_2()
                    .border_color(gpui::white())
                    .bg(color(hue_rgb)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.begin_picker_drag(PickerPart::Hue, event.position, window, cx);
                }),
            );
        let icon_button = |id: &'static str, icon: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .size(px(26.))
                .rounded(px(6.))
                .hover(|style| style.bg(theme.gray_4))
                .child(svg().path(icon).size(px(14.)).text_color(theme.gray_12))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(8.))
            .w(px(PICKER_WIDTH + 16.))
            .child(field)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(rail)
                    .child(
                        div()
                            .size(px(28.))
                            .flex_shrink_0()
                            .rounded_full()
                            .border_1()
                            .border_color(ui::preview_ring(rgb))
                            .bg(color(rgb)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .children(self.annotation_state.hex_input.as_ref().map(|input| {
                        div().flex_1().child(
                            ui::TextInput::plain(&theme, "screenshot-tool-hex", input)
                                .height(px(24.))
                                .text_size(px(12.)),
                        )
                    }))
                    .child(
                        icon_button("screenshot-tool-eyedropper", "icons/pipette.svg")
                            .tooltip(move |_window, cx| {
                                ui::Tooltip::new(&theme, tr::screenshot_tools::color::eyedropper())
                                    .view(cx)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.start_eyedropper(window, cx);
                            })),
                    ),
            )
            .child(div().h(px(1.)).w_full().bg(theme.gray_5))
            .child(
                div()
                    .id("screenshot-tool-favorite-add")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .h(px(32.))
                    .rounded_full()
                    .bg(theme.blue_9)
                    .hover(|style| style.bg(theme.blue_10))
                    .text_size(px(13.))
                    .text_color(gpui::white())
                    .child(svg().path("icons/plus.svg").size(px(12.)).text_color(gpui::white()))
                    .child(tr::screenshot_tools::color::add_to_my_colors())
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.add_current_to_favorites(window, cx);
                    })),
            )
            .into_any_element()
    }

    fn sync_hex_field(&mut self, cx: &mut Context<Self>) {
        if let Some(input) = self.annotation_state.hex_input.clone() {
            let color = self.current_color();
            input.update(cx, |input, cx| input.set_text(color, cx));
            self.annotation_state.hex_edited = false;
        }
    }

    fn begin_picker_drag(
        &mut self,
        part: PickerPart,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.annotation_state.picker_drag.is_none() {
            self.history.pause();
        }
        self.annotation_state.picker_drag = Some(part);
        self.apply_picker(part, position, window, cx);
    }

    fn apply_picker(
        &mut self,
        part: PickerPart,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.current_color();
        let (mut hue, mut sat, mut val) = self.picker_hsv(&current);
        let cell = match part {
            PickerPart::Field => &self.annotation_state.picker_sv,
            PickerPart::Hue => &self.annotation_state.picker_hue,
        };
        let Some(bounds) = cell.get() else {
            return;
        };
        let fx = ((f32::from(position.x) - f32::from(bounds.origin.x))
            / f32::from(bounds.size.width).max(1.))
        .clamp(0., 1.);
        let fy = ((f32::from(position.y) - f32::from(bounds.origin.y))
            / f32::from(bounds.size.height).max(1.))
        .clamp(0., 1.);
        match part {
            PickerPart::Field => {
                sat = fx;
                val = 1. - fy;
            }
            PickerPart::Hue => hue = fx * 360.,
        }
        self.annotation_state.picker_hsv = Some((hue, sat, val));
        let hex = tools::hex(ui::hsv_to_rgb(hue, sat, val));
        self.set_tool_color(hex, window, cx);
        self.sync_hex_field(cx);
    }

    pub(super) fn end_picker_drag(&mut self, cx: &mut Context<Self>) {
        if self.annotation_state.picker_drag.take().is_some() {
            self.history.resume(&self.project);
        }
        cx.notify();
    }

    // Another editor may have changed the saved colours since this one loaded them.
    fn sync_favorites(&mut self) {
        self.annotation_state.tools.favorites = ToolSettings::stored_favorites();
        self.annotation_state.tools_saved.insert(
            tools::keys::FAVORITES.into(),
            serde_json::Value::from(self.annotation_state.tools.favorites.clone()),
        );
    }

    fn add_current_to_favorites(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The limit counts the shared list, so a colour accepted here is never dropped on save.
        self.sync_favorites();
        let color = self.current_color();
        let favorites = &mut self.annotation_state.tools.favorites;
        if tools::add_favorite(favorites, &color).is_ok() {
            self.save_tools();
            cx.notify();
            return;
        }
        self.annotation_state.color_alert = true;
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            tr::screenshot_tools::color::limit_title(),
            Some(tr::screenshot_tools::color::limit_message()),
            &[gpui::PromptButton::ok(tr::common::ok())],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let _ = answer.await;
            this.update(cx, |this, cx| {
                this.annotation_state.color_alert = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn remove_favorite(&mut self, color: &str, cx: &mut Context<Self>) {
        self.annotation_state.tools.favorites.retain(|entry| entry != color);
        if self.annotation_state.favorite_hover.as_deref() == Some(color) {
            self.annotation_state.favorite_hover = None;
        }
        self.annotation_state.favorite_menu = None;
        self.save_tools();
        cx.notify();
    }

    fn update_favorite(&mut self, color: &str, cx: &mut Context<Self>) {
        let current = self.current_color();
        let favorites = &mut self.annotation_state.tools.favorites;
        if let Some(index) = favorites.iter().position(|entry| entry == color)
            && !favorites.iter().any(|entry| entry.eq_ignore_ascii_case(&current))
        {
            favorites[index] = current;
        }
        self.annotation_state.favorite_menu = None;
        self.save_tools();
        cx.notify();
    }

    fn render_favorite_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (color, at) = self.annotation_state.favorite_menu.clone()?;
        let theme = self.theme;
        let (update, delete) = (color.clone(), color);
        Some(
            div()
                .id("screenshot-tool-favorite-menu")
                .occlude()
                .absolute()
                .left(at.x)
                .top(at.y)
                .w(px(200.))
                .p(px(POPOVER_INSET))
                .rounded(px(POPOVER_RADIUS))
                .border_1()
                .border_color(theme.gray_5)
                .bg(theme.gray_2)
                .shadow_lg()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(self.popover_row(
                    SharedString::from("screenshot-tool-favorite-update"),
                    28.,
                    div()
                        .px(px(10.))
                        .child(tr::screenshot_tools::color::update_with_current())
                        .into_any_element(),
                    move |this, _window, cx| this.update_favorite(&update, cx),
                    cx,
                ))
                .child(self.popover_row(
                    SharedString::from("screenshot-tool-favorite-delete"),
                    28.,
                    div()
                        .px(px(10.))
                        .child(tr::screenshot_tools::color::delete())
                        .into_any_element(),
                    move |this, _window, cx| this.remove_favorite(&delete, cx),
                    cx,
                ))
                .into_any_element(),
        )
    }

    fn on_tool_hex_event(
        &mut self,
        event: &ui::TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = self
            .annotation_state
            .hex_input
            .as_ref()
            .map(|input| input.read(cx).text().to_string())
        else {
            return;
        };
        match event {
            ui::TextInputEvent::Confirmed | ui::TextInputEvent::Blurred => {
                if std::mem::take(&mut self.annotation_state.hex_edited)
                    && let Some(color) = tools::normalize_hex(&text)
                {
                    self.annotation_state.picker_hsv = None;
                    self.set_tool_color(color, window, cx);
                }
            }
            ui::TextInputEvent::Changed => self.annotation_state.hex_edited = true,
            ui::TextInputEvent::Cancelled => self.annotation_state.hex_edited = false,
        }
    }

    fn start_eyedropper(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fade_out_tool_popover(cx);
        #[cfg(target_os = "macos")]
        {
            let (send, receive) = tokio::sync::oneshot::channel::<[u8; 3]>();
            sample_screen_color(send);
            cx.spawn_in(window, async move |this, cx| {
                if let Ok(rgb) = receive.await {
                    this.update_in(cx, |this, window, cx| {
                        this.annotation_state.picker_hsv = None;
                        this.set_tool_color(tools::hex(rgb), window, cx);
                    })
                    .ok();
                }
            })
            .detach();
        }
        #[cfg(target_os = "linux")]
        {
            use crate::linux_pick_color::PickedColor;
            let request = self.annotation_state.eyedropper.start();
            let pick = crate::linux_pick_color::pick_screen_color(window, cx);
            cx.spawn_in(window, async move |this, cx| {
                let picked = pick.await;
                this.update_in(cx, |this, window, cx| match picked {
                    PickedColor::Picked(rgb) => {
                        this.annotation_state.picker_hsv = None;
                        this.set_tool_color(tools::hex(rgb), window, cx);
                    }
                    PickedColor::Cancelled => {}
                    PickedColor::Unavailable(reason) => {
                        if this.annotation_state.eyedropper.is_current(request) {
                            tracing::info!(%reason, "screen color picker unavailable, picking inside the screenshot");
                            this.annotation_state.picking = true;
                            cx.notify();
                        }
                    }
                })
                .ok();
            })
            .detach();
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = window;
            self.annotation_state.picking = true;
        }
        cx.notify();
    }

    fn render_size_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let tool = self.options_tool();
        let current = self
            .selected()
            .and_then(tools::size_of)
            .unwrap_or_else(|| self.annotation_state.tools.size_for(tool));
        let mut column = div().flex().flex_col();
        if tool == Tool::Text {
            for size in tools::TEXT_SIZES {
                let selected = (size - current).abs() < 0.5;
                let preview = (size as f32).clamp(10., 30.);
                column = column.child(self.popover_row(
                    SharedString::from(format!("screenshot-tool-text-size-{size}")),
                    (preview * 1.25).max(24.),
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .px(px(10.))
                        .child(
                            div()
                                .w(px(14.))
                                .when(selected, |this| this.child("✓")),
                        )
                        .child(div().flex_1().text_size(px(preview)).child("Aa"))
                        .child(
                            div()
                                .text_size(px(12.))
                                .child(tr::screenshot_tools::control::points(size as i64)),
                        )
                        .into_any_element(),
                    move |this, window, cx| {
                        this.fade_out_tool_popover(cx);
                        this.set_tool_size(size, window, cx);
                    },
                    cx,
                ));
            }
            return div()
                .id("screenshot-tool-text-sizes")
                .max_h(px(480.))
                .overflow_y_scroll()
                .child(column)
                .into_any_element();
        }
        let sizes = ToolSettings::key_sizes(tool);
        let selected_index = tools::nearest_index(sizes, current);
        for (index, size) in sizes.iter().copied().enumerate() {
            let preview = line_sample(LINE_SAMPLE_WEIGHTS[index], index == selected_index, theme);
            column = column.child(self.popover_row(
                SharedString::from(format!("screenshot-tool-size-{index}")),
                MENU_ROW,
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w_full()
                    .child(preview)
                    .into_any_element(),
                move |this, window, cx| {
                    this.fade_out_tool_popover(cx);
                    this.set_tool_size(size, window, cx);
                },
                cx,
            ));
        }
        column.into_any_element()
    }

    fn render_arrow_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let current = self
            .selected()
            .filter(|annotation| annotation.annotation_type == AnnotationType::Arrow)
            .map_or(self.annotation_state.tools.arrow_style, tools::arrow_style_of);
        let mut column = div().flex().flex_col();
        for (style, icon) in ARROW_STYLES {
            let selected = style == current;
            column = column.child(self.popover_row(
                SharedString::from(format!("screenshot-tool-arrow-{style:?}")),
                MENU_ROW_TALL,
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(28.))
                    .px(px(12.))
                    .child(svg().path(icon).size(px(28.)).text_color(if selected {
                        emphasis(theme)
                    } else {
                        theme.gray_10.into()
                    }))
                    .child(arrow_style_label(style))
                    .into_any_element(),
                move |this, window, cx| {
                    this.fade_out_tool_popover(cx);
                    this.set_arrow_style(style, window, cx);
                },
                cx,
            ));
        }
        column.into_any_element()
    }

    fn render_text_style_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let current = self
            .selected()
            .and_then(tools::text_style_of)
            .unwrap_or(self.annotation_state.tools.text_style);
        let mut column = div().flex().flex_col();
        for style in TEXT_STYLES {
            let selected = style == current;
            let gray = theme.gray_10;
            let ink: tools::Rgba = if selected {
                ([255, 255, 255], 1.)
            } else {
                (
                    [
                        (gray.r * 255.) as u8,
                        (gray.g * 255.) as u8,
                        (gray.b * 255.) as u8,
                    ],
                    1.,
                )
            };
            let look = tools::text_look(style, ink, 16., 1.);
            let weight = if look.bold {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            };
            let word = |color: Hsla| {
                div()
                    .font_family(look.family)
                    .font_weight(weight)
                    .text_size(px(16.))
                    .text_color(color)
                    .child(tr::screenshot_tools::text_styles::sample())
            };
            let ring = look.outline.map(|(ring, _)| {
                [(-1., 0.), (1., 0.), (0., -1.), (0., 1.)].map(|(x, y): (f32, f32)| {
                    word(rgba_hsla(ring))
                        .absolute()
                        .left(px(x))
                        .top(px(y))
                        .into_any_element()
                })
            });
            let sample = div()
                .w(px(52.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .relative()
                        .when_some(look.boxed, |this, (fill, radius)| {
                            this.bg(rgba_hsla(fill))
                                .px(px(5.))
                                .rounded(px((radius as f32).min(10.)))
                        })
                        .when_some(ring, |this, ring| this.children(ring))
                        .child(word(rgba_hsla(look.color)).relative()),
                );
            column = column.child(self.popover_row(
                SharedString::from(format!("screenshot-tool-text-style-{style:?}")),
                MENU_ROW_TALL,
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(18.))
                    .px(px(15.))
                    .child(sample)
                    .child(text_style_label(style))
                    .into_any_element(),
                move |this, window, cx| {
                    this.fade_out_tool_popover(cx);
                    this.set_text_style(style, window, cx);
                },
                cx,
            ));
        }
        column.into_any_element()
    }

    fn icon_rows<T: Copy + PartialEq + std::fmt::Debug + 'static>(
        &self,
        prefix: &'static str,
        entries: &[(T, &'static str)],
        current: T,
        label: fn(T) -> &'static str,
        choose: fn(&mut Self, T, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let mut column = div().flex().flex_col();
        for (entry, icon) in entries.iter().copied() {
            let selected = entry == current;
            column = column.child(self.popover_row(
                SharedString::from(format!("{prefix}-{entry:?}")),
                MENU_ROW,
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(14.))
                    .px(px(8.))
                    .child(svg().path(icon).size(px(16.)).text_color(if selected {
                        emphasis(theme)
                    } else {
                        theme.gray_10.into()
                    }))
                    .child(label(entry))
                    .into_any_element(),
                move |this, window, cx| {
                    this.fade_out_tool_popover(cx);
                    choose(this, entry, window, cx);
                },
                cx,
            ));
        }
        column.into_any_element()
    }

    fn render_redact_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self
            .selected()
            .and_then(tools::redact_style_of)
            .unwrap_or(self.annotation_state.tools.redact_style);
        self.icon_rows(
            "screenshot-tool-redact",
            &REDACT_STYLES,
            current,
            redact_style_label,
            |this, style, window, cx| this.set_redact_style(style, window, cx),
            cx,
        )
    }

    fn render_spotlight_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let current = self
            .selected()
            .filter(|annotation| tools::is_kind(annotation, AnnotationKind::Spotlight))
            .map_or(self.annotation_state.tools.spotlight_shape, tools::spotlight_shape_of);
        let mut column = div().flex().flex_col();
        for (shape, icon) in SPOTLIGHT_SHAPES {
            let selected = shape == current;
            column = column.child(
                div()
                    .id(SharedString::from(format!("screenshot-tool-spotlight-tip-{shape:?}")))
                    .tooltip_show_delay(tools::TOOL_TOOLTIP_DELAY)
                    .tooltip(move |_window, cx| {
                        ToolTooltip::view(spotlight_shape_label(shape), theme, cx)
                    })
                    .child(self.popover_row(
                        SharedString::from(format!("screenshot-tool-spotlight-{shape:?}")),
                        MENU_ROW,
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w_full()
                            .child(svg().path(icon).size(px(16.)).text_color(if selected {
                                emphasis(theme)
                            } else {
                                theme.gray_10.into()
                            }))
                            .into_any_element(),
                        move |this, window, cx| {
                            this.fade_out_tool_popover(cx);
                            this.set_spotlight_shape(shape, window, cx);
                        },
                        cx,
                    )),
            );
        }
        column.into_any_element()
    }

    fn render_counter_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let size_row = self.annotation_state.counter_size_row.clone();
        let (style, start) = self.counter_choice();
        let mut column = div().flex().flex_col();
        for entry in COUNTER_STYLES {
            let selected = entry == style;
            column = column.child(self.popover_row(
                SharedString::from(format!("screenshot-tool-counter-{entry:?}")),
                MENU_ROW,
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(9.))
                    .px(px(8.))
                    .child(div().w(px(14.)).when(selected, |this| this.child("✓")))
                    .child(counter_style_sample(entry))
                    .into_any_element(),
                move |this, window, cx| {
                    let (_, start) = this.counter_choice();
                    this.set_counter_style(entry, start, window, cx);
                },
                cx,
            ));
        }
        let hairline = || div().h(px(1.)).mx(px(10.)).bg(theme.gray_5);
        let stepper = |id: &'static str, icon: &'static str, delta: i64| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.))
                .h(px(11.))
                .hover(|style| style.bg(theme.gray_4))
                .child(svg().path(icon).size(px(10.)).text_color(theme.gray_12))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let (style, start) = this.counter_choice();
                    this.set_counter_style(style, start + delta, window, cx);
                }))
        };
        column = column
            .child(hairline())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(px(40.))
                    .px(px(10.))
                    .text_size(px(13.))
                    .text_color(theme.gray_12)
                    .child(tr::screenshot_tools::counter::starting_number())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .w(px(42.))
                                    .h(px(22.))
                                    .px(px(6.))
                                    .rounded(px(5.))
                                    .bg(theme.gray_3)
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .child(start.to_string()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(stepper("screenshot-tool-counter-up", "icons/chevron-up.svg", 1))
                                    .child(stepper(
                                        "screenshot-tool-counter-down",
                                        "icons/chevron-down.svg",
                                        -1,
                                    )),
                            ),
                    ),
            )
            .child(hairline())
            .child(
                div()
                    .id("screenshot-tool-counter-size-row")
                    .relative()
                    .child(
                        canvas(move |bounds, _, _| size_row.set(Some(bounds)), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                        if *hovered && !this.annotation_state.counter_size_open {
                            this.annotation_state.counter_size_open = true;
                            cx.notify();
                        }
                    }))
                    .child(self.popover_row(
                        SharedString::from("screenshot-tool-counter-size"),
                        33.,
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .w_full()
                            .px(px(10.))
                            .child(tr::screenshot_tools::counter::size_label())
                            .child(
                                svg()
                                    .path("icons/chevron-right.svg")
                                    .size(px(12.))
                                    .text_color(theme.gray_11),
                            )
                            .into_any_element(),
                        |this, _window, cx| {
                            this.annotation_state.counter_size_open = true;
                            cx.notify();
                        },
                        cx,
                    )),
            );
        column.into_any_element()
    }

    fn render_counter_size_menu(
        &self,
        opacity: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let row = self.annotation_state.counter_size_row.get()?;
        let theme = self.theme;
        let current = self
            .selected()
            .filter(|annotation| tools::is_kind(annotation, AnnotationKind::Counter))
            .map_or(self.annotation_state.tools.counter_size, |annotation| {
                annotation.width.abs() / tools::COUNTER_DIAMETER_PER_SIZE
            });
        let mut column = div().flex().flex_col();
        for size in tools::COUNTER_SIZES {
            let selected = (size - current).abs() < 0.5;
            column = column.child(self.popover_row(
                SharedString::from(format!("screenshot-tool-counter-size-{size}")),
                24.5,
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .px(px(8.))
                    .child(div().w(px(16.)).when(selected, |this| this.child("✓")))
                    .child(tr::screenshot_tools::control::points(size as i64))
                    .into_any_element(),
                move |this, window, cx| {
                    this.fade_out_tool_popover(cx);
                    this.set_counter_size(size, window, cx);
                },
                cx,
            ));
        }
        Some(
            div()
                .id("screenshot-tool-counter-sizes")
                .occlude()
                .absolute()
                .left({
                    let right = row.origin.x + row.size.width + px(10.);
                    if right + px(76. + 8.) > window.viewport_size().width {
                        row.origin.x - px(10. + 76.)
                    } else {
                        right
                    }
                })
                .top(row.origin.y - px(4.))
                .w(px(76.))
                .p(px(POPOVER_INSET))
                .rounded(px(POPOVER_RADIUS))
                .border_1()
                .border_color(theme.gray_5)
                .bg(theme.gray_2)
                .shadow_lg()
                .opacity(opacity)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(column)
                .when(opacity < 1., |panel| {
                    panel.child(div().absolute().top_0().left_0().size_full().occlude())
                })
                .into_any_element(),
        )
    }

    fn set_counter_size(&mut self, size: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.annotation_state.tools.counter_size = size;
        self.save_tools();
        if self
            .selected()
            .is_some_and(|annotation| tools::is_kind(annotation, AnnotationKind::Counter))
        {
            self.edit_selected(move |annotation| tools::apply_counter_size(annotation, size), window, cx);
        }
        cx.notify();
    }
}

fn emphasis(theme: Theme) -> Hsla {
    if theme.is_dark() {
        gpui::white()
    } else {
        theme.gray_12.into()
    }
}

fn line_sample(weight: f32, selected: bool, theme: Theme) -> AnyElement {
    let color: Hsla = if selected {
        emphasis(theme)
    } else {
        theme.gray_10.into()
    };
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (x, y) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
            let (from, to) = (gpui::point(px(x + 3.), px(y + 15.)), gpui::point(px(x + 15.), px(y + 3.)));
            let mut builder = PathBuilder::stroke(px(weight));
            builder.move_to(from);
            builder.line_to(to);
            paint_fill(builder, color, window);
            paint_disc(window, from, weight / 2., color);
            paint_disc(window, to, weight / 2., color);
        },
    )
    .size(px(18.))
    .into_any_element()
}

fn set_opacity(annotation: &mut Annotation, value: f64) -> bool {
    if annotation.opacity == value {
        return false;
    }
    annotation.opacity = value;
    true
}

pub(crate) fn show_character_palette() {
    #[cfg(target_os = "macos")]
    unsafe {
        use objc2::runtime::AnyObject;
        use objc2::{class, msg_send};
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if !app.is_null() {
            let nil: *mut AnyObject = std::ptr::null_mut();
            let _: () = msg_send![app, orderFrontCharacterPalette: nil];
        }
    }
}

#[cfg(target_os = "macos")]
fn sample_screen_color(send: tokio::sync::oneshot::Sender<[u8; 3]>) {
    use std::sync::Mutex;

    use block2::RcBlock;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    let send = Mutex::new(Some(send));
    let handler = RcBlock::new(move |color: *mut AnyObject| {
        let Some(send) = send.lock().ok().and_then(|mut slot| slot.take()) else {
            return;
        };
        if color.is_null() {
            return;
        }
        let rgb = unsafe {
            let space: *mut AnyObject = msg_send![class!(NSColorSpace), sRGBColorSpace];
            let converted: *mut AnyObject = msg_send![color, colorUsingColorSpace: space];
            if converted.is_null() {
                return;
            }
            let red: f64 = msg_send![converted, redComponent];
            let green: f64 = msg_send![converted, greenComponent];
            let blue: f64 = msg_send![converted, blueComponent];
            [red, green, blue].map(|channel| (channel.clamp(0., 1.) * 255.).round() as u8)
        };
        let _ = send.send(rgb);
    });
    thread_local! {
        static SAMPLER: std::cell::RefCell<Option<objc2::rc::Retained<AnyObject>>> =
            const { std::cell::RefCell::new(None) };
    }
    // The sampler must outlive this call while its loupe is on screen; keeping one avoids leaking one per pick.
    SAMPLER.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = unsafe { msg_send![class!(NSColorSampler), new] };
        }
        if let Some(sampler) = slot.as_ref() {
            unsafe {
                let _: () = msg_send![&**sampler, showSamplerWithSelectionHandler: &*handler];
            }
        }
    });
}

struct ToolTooltip {
    text: SharedString,
    dark: bool,
}

impl ToolTooltip {
    fn view(text: impl Into<SharedString>, theme: Theme, cx: &mut App) -> gpui::AnyView {
        let text = text.into();
        cx.new(|_| Self {
            text,
            dark: theme.is_dark(),
        })
        .into()
    }
}

impl Render for ToolTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        // gpui puts a tooltip at the pointer + (1, 1); the system one sits 3 pt left of it and
        // 18 pt below.
        let label = div()
            .ml(px(-4.))
            .border_1()
            .whitespace_nowrap()
            .font_weight(FontWeight::NORMAL)
            .child(self.text.clone());
        let label = if self.dark {
            label
                .px(px(7.))
                .py(px(4.))
                .rounded(px(6.))
                .bg(gpui::rgb(0x353434))
                .border_color(gpui::hsla(0., 0., 1., 0.12))
                .text_size(px(12.5))
                .line_height(px(16.))
                .text_color(gpui::rgb(0xe9e8e9))
        } else {
            label
                .px(px(5.))
                .py(px(2.))
                .rounded(px(2.))
                .bg(gpui::rgb(0xd8d9de))
                .border_color(gpui::rgb(0xc2c3c8))
                .text_size(px(11.))
                .line_height(px(15.))
                .text_color(gpui::rgb(0x27272a))
        };
        div().pt(px(17.)).child(label)
    }
}

/// The editor's own cursors. gpui has no custom cursors, so on macOS an
/// `NSCursor` goes over gpui's style on each move; gpui only replaces it when
/// its own style changes. Elsewhere gpui's nearest system cursor stays.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) enum EditorCursor {
    Pen(f64, f64),
    Grip,
}

#[cfg(target_os = "macos")]
pub(super) fn set_editor_cursor(cursor: EditorCursor) {
    use std::cell::RefCell;

    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    thread_local! {
        static CURSORS: RefCell<Vec<(EditorCursor, Option<Retained<AnyObject>>)>> =
            const { RefCell::new(Vec::new()) };
    }
    let key = match cursor {
        EditorCursor::Pen(width, height) => {
            EditorCursor::Pen((width * 4.).round() / 4., (height * 4.).round() / 4.)
        }
        EditorCursor::Grip => EditorCursor::Grip,
    };
    CURSORS.with(|cursors| {
        let mut cursors = cursors.borrow_mut();
        if !cursors.iter().any(|(kind, _)| *kind == key) {
            cursors.push((key, build_cursor(key)));
        }
        let Some(Some(native)) = cursors
            .iter()
            .find(|(kind, _)| *kind == key)
            .map(|(_, native)| native.clone())
        else {
            return;
        };
        let current: *mut AnyObject = unsafe { msg_send![class!(NSCursor), currentCursor] };
        if !std::ptr::eq(current.cast_const(), &*native) {
            let _: () = unsafe { msg_send![&*native, set] };
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub(super) fn set_editor_cursor(_cursor: EditorCursor) {}

/// ⇧ from the system-wide state as well as the event, so a ⇧ held before the
/// drag still counts when the drag events themselves carry no flags.
pub(super) fn shift_held(window: &Window) -> bool {
    if window.modifiers().shift {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        use objc2::{class, msg_send};
        const NS_EVENT_MODIFIER_FLAG_SHIFT: usize = 1 << 17;
        let flags: usize = unsafe { msg_send![class!(NSEvent), modifierFlags] };
        flags & NS_EVENT_MODIFIER_FLAG_SHIFT != 0
    }
    #[cfg(not(target_os = "macos"))]
    false
}

/// Puts the canvas's own system cursor back once an editor cursor is no
/// longer wanted where gpui's style did not change.
#[cfg(target_os = "macos")]
pub(super) fn set_system_cursor(crosshair: bool) {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    unsafe {
        let cursor: *mut AnyObject = if crosshair {
            msg_send![class!(NSCursor), crosshairCursor]
        } else {
            msg_send![class!(NSCursor), arrowCursor]
        };
        if !cursor.is_null() {
            let _: () = msg_send![cursor, set];
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn set_system_cursor(_crosshair: bool) {}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn cursor_svg(cursor: EditorCursor) -> (String, (f64, f64), (f64, f64)) {
    match cursor {
        EditorCursor::Pen(width, height) => {
            let (outer_width, outer_height) = (width + 2., height + 2.);
            let radius = (width - 1.).min(height - 1.).max(1.) / 2.;
            let ring = format!(
                r#"x="1.5" y="1.5" width="{w}" height="{h}" rx="{r}" ry="{r}" fill="none""#,
                w = (width - 1.).max(1.),
                h = (height - 1.).max(1.),
                r = radius,
            );
            (
                format!(
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="{outer_width}" height="{outer_height}" viewBox="0 0 {outer_width} {outer_height}"><rect {ring} stroke="white" stroke-opacity="0.8" stroke-width="3"/><rect {ring} stroke="black" stroke-width="1"/></svg>"#
                ),
                (outer_width, outer_height),
                (outer_width / 2., outer_height / 2.),
            )
        }
        EditorCursor::Grip => (
            concat!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24">"#,
                r#"<path d="M4 2 L4 17.5 L7.6 14.2 L10.2 20 L12.6 19 L10.1 13.3 L15 13.3 Z" fill="black" stroke="white" stroke-width="1.2" stroke-linejoin="round"/>"#,
                r#"<g transform="translate(17.5 17.5)" stroke-linecap="round" stroke-linejoin="round">"#,
                r#"<path d="M0 -5 L0 5 M-5 0 L5 0 M-1.8 -3.2 L0 -5 L1.8 -3.2 M-1.8 3.2 L0 5 L1.8 3.2 M-3.2 -1.8 L-5 0 L-3.2 1.8 M3.2 -1.8 L5 0 L3.2 1.8" fill="none" stroke="white" stroke-width="3"/>"#,
                r#"<path d="M0 -5 L0 5 M-5 0 L5 0 M-1.8 -3.2 L0 -5 L1.8 -3.2 M-1.8 3.2 L0 5 L1.8 3.2 M-3.2 -1.8 L-5 0 L-3.2 1.8 M3.2 -1.8 L5 0 L3.2 1.8" fill="none" stroke="black" stroke-width="1.2"/>"#,
                r#"</g></svg>"#
            )
            .to_string(),
            (24., 24.),
            (4., 2.),
        ),
    }
}

#[cfg(target_os = "macos")]
fn build_cursor(cursor: EditorCursor) -> Option<objc2::rc::Retained<objc2::runtime::AnyObject>> {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    const SCALE: f32 = 2.;
    let (svg, (width, height), hotspot) = cursor_svg(cursor);
    let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(
        (width as f32 * SCALE).ceil() as u32,
        (height as f32 * SCALE).ceil() as u32,
    )?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(SCALE, SCALE),
        &mut pixmap.as_mut(),
    );
    let png = pixmap.encode_png().ok()?;
    unsafe {
        let data: *mut AnyObject = msg_send![
            class!(NSData),
            dataWithBytes: png.as_ptr().cast::<std::ffi::c_void>(),
            length: png.len(),
        ];
        if data.is_null() {
            return None;
        }
        let image: *mut AnyObject = msg_send![class!(NSImage), alloc];
        let image: *mut AnyObject = msg_send![image, initWithData: data];
        let image = Retained::from_raw(image)?;
        let _: () = msg_send![&*image, setSize: objc2_foundation::NSSize::new(width, height)];
        let cursor: *mut AnyObject = msg_send![class!(NSCursor), alloc];
        let cursor: *mut AnyObject = msg_send![
            cursor,
            initWithImage: &*image,
            hotSpot: objc2_foundation::NSPoint::new(hotspot.0, hotspot.1),
        ];
        Retained::from_raw(cursor)
    }
}

fn selected_tool_fill(theme: &Theme) -> Hsla {
    if theme.is_dark() {
        theme.gray_6.into()
    } else {
        gpui::white()
    }
}

fn selected_tool_shadow(theme: &Theme) -> Vec<gpui::BoxShadow> {
    let dark = theme.is_dark();
    vec![
        gpui::BoxShadow {
            color: if dark {
                gpui::hsla(0., 0., 1., 0.08)
            } else {
                gpui::hsla(0., 0., 0., 0.07)
            },
            offset: gpui::point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(0.5),
            inset: false,
        },
        gpui::BoxShadow {
            color: gpui::hsla(0., 0., 0., if dark { 0.32 } else { 0.10 }),
            offset: gpui::point(px(0.), px(1.)),
            blur_radius: px(2.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}
