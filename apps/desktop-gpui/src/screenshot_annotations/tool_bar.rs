//! The toolbar's tool group, the contextual controls after it, their
//! popovers, the tool keys and the colour picker.
//!
//! The controls show the options of the selected annotation's tool, or of
//! the armed tool when nothing is selected. A change applies to both: the
//! selection repaints and the tool remembers it for the next drawing.

use cap_project::{ArrowStyle, CounterStyle, RedactStyle, SpotlightShape, TextStyle};
use gpui::SharedString;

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
pub enum ToolSlider {
    Intensity,
    Dim,
    Opacity,
}

impl ToolSlider {
    const ALL: [ToolSlider; 3] = [ToolSlider::Intensity, ToolSlider::Dim, ToolSlider::Opacity];

    /// `(min, max, step)`.
    fn range(self) -> (f32, f32, f32) {
        match self {
            Self::Intensity => (
                tools::REDACT_RANGE.0 as f32,
                tools::REDACT_RANGE.1 as f32,
                1.,
            ),
            Self::Dim => (0.1, 0.9, 0.05),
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

/// Where a popover opens against its button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Placement {
    /// Under the toolbar, centred on the button (the colour panel).
    Below,
    /// Over the button, centred on it (the line-weight menu).
    Centered,
    /// Over the button, 11 pt left of it, like a pop-up menu.
    Over,
}

const POPOVER_INSET: f32 = 5.;
const POPOVER_RADIUS: f32 = 10.;
const MENU_ROW: f32 = 36.;
const MENU_ROW_TALL: f32 = 42.;
const SWATCH: f32 = 24.;
const SWATCH_PITCH: f32 = 34.;
/// The six diagonal samples in the line-weight menu, thinnest first.
const LINE_SAMPLE_WEIGHTS: [f32; 6] = [1.5, 2., 3.5, 4.5, 5., 6.5];

/// One tool button plus the hairline after it.
const TOOL_PITCH: f32 = 36.;
const TOOL_HEIGHT: f32 = 24.;
/// A contextual control: 42 x 28 pt, 4 pt apart.
const CONTROL_SIZE: (f32, f32) = (42., 28.);

/// The widest control set (highlighter: colour, size, opacity, lock).
const CONTROLS_WIDTH: f32 = 220.;

/// How long a tool button is held before its key shows under it.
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

/// The size each tool's glyph renders at, so its drawn extent matches the
/// reference toolbar's (measured at 1x: about 11 pt for the plain shapes,
/// wider for spotlight and highlighter).
fn icon_px(tool: Tool) -> f32 {
    match tool {
        Tool::Select => 16.,
        Tool::Circle | Tool::Draw => 13.,
        Tool::Line => 18.,
        Tool::Arrow => 23.,
        Tool::Mask | Tool::Spotlight => 20.,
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
    pub(super) fn init_tool_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = ToolSettings::load();
        self.tool = settings.tool;
        self.annotation_state.tools = settings;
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

    /// The tool whose options the controls show.
    pub(crate) fn options_tool(&self) -> Tool {
        self.selected()
            .map(tools::tool_for_annotation)
            .unwrap_or(self.tool)
    }

    /// Arm a tool from its button or its key.
    pub(crate) fn select_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.tool = tool;
        if tool != Tool::Select {
            self.selected_annotation = None;
        }
        self.annotation_state.tool_popover = None;
        self.annotation_state.picking = false;
        if self.annotation_state.tools.tool != tool {
            self.annotation_state.tools.tool = tool;
            self.annotation_state.tools.save();
        }
        cx.notify();
    }

    /// One change to the selected annotation, as one undo step.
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

    /// Does the selection belong to `tool`?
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
        self.annotation_state.tools.save();
        self.edit_selected(move |annotation| tools::apply_color(annotation, &color), window, cx);
        cx.notify();
    }

    fn set_tool_size(&mut self, value: f64, window: &mut Window, cx: &mut Context<Self>) {
        let tool = self.options_tool();
        self.annotation_state.tools.set_size_for(tool, value);
        self.annotation_state.tools.save();
        if self.selected().is_some() {
            self.edit_selected(move |annotation| tools::apply_size(annotation, value), window, cx);
            if tool == Tool::Text
                && let Some(id) = self.selected_annotation.clone()
            {
                self.fit_text_width(&id, window);
            }
        }
        cx.notify();
    }

    fn set_arrow_style(&mut self, style: ArrowStyle, window: &mut Window, cx: &mut Context<Self>) {
        self.annotation_state.tools.arrow_style = style;
        self.annotation_state.tools.save();
        if self.selection_is(Tool::Arrow) {
            self.edit_selected(
                move |annotation| {
                    let entry = annotation.style.get_or_insert_with(Default::default);
                    if entry.arrow_style == Some(style) {
                        return false;
                    }
                    entry.arrow_style = Some(style);
                    if matches!(style, ArrowStyle::Curved | ArrowStyle::Double) && entry.bend.is_none() {
                        entry.bend = Some(tools::DEFAULT_BEND);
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
        self.annotation_state.tools.save();
        if self.selection_is(Tool::Text)
            && self.selected().is_some_and(|annotation| annotation.style.is_some())
        {
            self.edit_selected(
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
            if let Some(id) = self.selected_annotation.clone() {
                self.fit_text_width(&id, window);
            }
        }
        cx.notify();
    }

    fn set_redact_style(&mut self, style: RedactStyle, window: &mut Window, cx: &mut Context<Self>) {
        self.annotation_state.tools.redact_style = style;
        self.annotation_state.tools.save();
        if self.selection_is(Tool::Mask) {
            self.edit_selected(
                move |annotation| {
                    let entry = annotation.style.get_or_insert_with(Default::default);
                    if entry.redact_style == Some(style) {
                        return false;
                    }
                    entry.redact_style = Some(style);
                    annotation.mask_type = Some(tools::legacy_mask_type(style));
                    true
                },
                window,
                cx,
            );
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
        self.annotation_state.tools.save();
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

    /// The counter style and start apply to every counter on the canvas, so
    /// the badges stay one sequence.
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
        self.annotation_state.tools.save();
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
        tools.save();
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
        if self.selection_is(tool) {
            self.edit_selected(move |annotation| apply(annotation, value), window, cx);
        }
        cx.notify();
    }

    fn end_tool_slider(&mut self, cx: &mut Context<Self>) {
        if self.annotation_state.tool_slider.take().is_some() {
            self.history.resume(&self.project);
            self.annotation_state.tools.save();
        }
        cx.notify();
    }

    // -- Keys -----------------------------------------------------------------

    /// The tool keys: a letter arms its tool, 1-6 pick a size, `=` and `-`
    /// step it, Command-D duplicates. `true` when the key was used.
    pub(crate) fn annotation_key_down(
        &mut self,
        key: &str,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if key == "escape" {
            if self.annotation_state.tool_popover.take().is_some() {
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
        if modifiers.alt || modifiers.function {
            return false;
        }
        if !modifiers.shift {
            if let Some(tool) = tools::tool_for_key(key) {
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
        let up = match key {
            "=" | "+" => true,
            "-" => false,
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

    /// Command-D: a copy of the selection, offset and selected.
    pub(crate) fn duplicate_selected_annotation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(source) = self.selected().cloned() else {
            return false;
        };
        let copy = tools::duplicate(&source, crate::store::new_uuid_v4(), (16., 16.));
        self.selected_annotation = Some(copy.id.clone());
        self.project.annotations.push(copy);
        self.commit_annotations(window, cx);
        true
    }

    // -- The tool group ---------------------------------------------------------

    pub(crate) fn render_tool_group(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        // Measured off the reference at 1x: a 24 pt pill, 35 pt cells on a
        // 36 pt pitch with 1 x 14 pt hairlines, the armed tool a full-height
        // pill.
        let mut group = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(TOOL_HEIGHT))
            .rounded(px(TOOL_HEIGHT / 2.))
            .bg(theme.gray_3);
        for (index, tool) in Tool::ALL.into_iter().enumerate() {
            if index > 0 {
                group = group.child(div().w(px(1.)).h(px(14.)).flex_shrink_0().bg(theme.gray_5));
            }
            let active = self.tool == tool;
            let label = tool.label();
            let key = tool.shortcut();
            group = group.child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(
                        div()
                            .id(SharedString::from(format!("screenshot-tool-{}", tool.id())))
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(TOOL_PITCH - 1.))
                            .h(px(TOOL_HEIGHT))
                            .rounded(px(TOOL_HEIGHT / 2.))
                            .cursor_pointer()
                            .when(active, |this| this.bg(theme.blue_9))
                            .when(!active, |this| this.hover(|style| style.bg(theme.gray_4)))
                            .child(svg().path(tool.icon()).size(px(icon_px(tool))).text_color(if active {
                                gpui::white()
                            } else {
                                theme.gray_12.into()
                            }))
                            .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                            .tooltip(move |_window, cx| {
                                ui::Tooltip::new(&theme, label).keys([key]).view(cx)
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
                            })),
                    )
            );
        }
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

    /// The key a held tool button answers to, under the button. It hangs off
    /// the window root: the toolbar row clips anything below itself.
    fn render_held_hint(&self) -> Option<AnyElement> {
        let (tool, shown) = self.annotation_state.held_tool?;
        let group = self.annotation_state.tool_group.get()?;
        if !shown {
            return None;
        }
        let index = Tool::ALL.iter().position(|entry| *entry == tool)? as f32;
        let theme = self.theme;
        Some(
            div()
                .absolute()
                .left(group.origin.x + px(index * TOOL_PITCH + 7.))
                .top(group.origin.y + group.size.height + px(4.))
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
                .child(tool.shortcut())
                .into_any_element(),
        )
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

    // -- The contextual controls -------------------------------------------------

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
                .cursor_pointer()
                .bg(if open { theme.gray_5 } else { theme.gray_3 })
                .hover(|style| style.bg(theme.gray_4))
                .child(content)
                .child(
                    svg()
                        .path("icons/chevron-down.svg")
                        .size(px(10.))
                        .text_color(theme.gray_10),
                )
                // An open menu covers its button; no tooltip over it.
                .when(!open, |this| {
                    this.tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                        .tooltip(move |_window, cx| ui::Tooltip::new(&theme, tooltip).view(cx))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_tool_popover(popover, window, cx);
                })),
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
                self.annotation_state.favorites_full = false;
                self.annotation_state.tools.refresh_settings();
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

    /// The controls for the tool in force, in the reference order, in a
    /// fixed-width slot so switching tools never moves the tool buttons.
    pub(crate) fn render_tool_controls(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tool = self.options_tool();
        let controls = tools::controls(tool);
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .w(px(CONTROLS_WIDTH))
            .flex_shrink_0();
        if controls.is_empty() {
            return Some(row.into_any_element());
        }
        let theme = self.theme;
        let settings = &self.annotation_state.tools;
        for control in controls {
            let element = match control {
                Control::Color => {
                    let color = self.current_color();
                    self.control_button(
                        "screenshot-tool-color",
                        ToolPopover::Color,
                        tr::screenshot_tools::control::color(),
                        div()
                            .size(px(14.))
                            .rounded_full()
                            .border_1()
                            .border_color(gpui::white().opacity(0.85))
                            .bg(hex_hsla(&color))
                            .into_any_element(),
                        cx,
                    )
                }
                Control::Size => self.control_button(
                    "screenshot-tool-size",
                    ToolPopover::Size,
                    tr::screenshot_tools::control::size_label(),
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
                            .child(tr::screenshot_tools::control::points(
                                &format!("{}", size.round() as i64),
                            ))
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
                            .cursor_pointer()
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
                            .tooltip_show_delay(ui::TOOLTIP_SHOW_DELAY)
                            .tooltip(move |_window, cx| {
                                ui::Tooltip::new(&theme, tr::screenshot_tools::control::lock_canvas())
                                    .view(cx)
                            })
                            .on_click(cx.listener(|this, _, _window, cx| {
                                cx.stop_propagation();
                                this.toggle_lock(cx);
                            })),
                    )
                }
            };
            row = row.child(element);
        }
        Some(row.into_any_element())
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
            .row_width(px(72.))
            .track(px(4.), theme.gray_5.into())
            .fill(theme.blue_9.into())
            .thumb(px(14.), gpui::white(), Some(theme.gray_6.into()))
            .on_drag_start(cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.begin_tool_slider(slider, event.position, window, cx);
            })),
        )
    }

    // -- Popovers -------------------------------------------------------------

    /// The open popover, its click-away backdrop, and the slider drag layer.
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
        let Some(popover) = self.annotation_state.tool_popover else {
            return layers;
        };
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
            // One point under the toolbar's bottom edge; the button sits on
            // the toolbar's centre line, so that edge is twice its centre.
            Placement::Below => (
                anchor_x + anchor_w / 2. - width / 2.,
                (anchor_y + anchor_h / 2.) * 2. + 1.,
            ),
            Placement::Centered => (anchor_x + anchor_w / 2. - width / 2., anchor_y),
            Placement::Over => (anchor_x - 11., anchor_y),
        };
        let left = left.clamp(8., (f32::from(viewport.width) - width - 8.).max(8.));
        let top = top.max(4.);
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
                    cx.listener(|this, _: &MouseDownEvent, _window, cx| {
                        cx.stop_propagation();
                        this.annotation_state.tool_popover = None;
                        cx.notify();
                    }),
                )
                .into_any_element(),
        );
        layers.push(
            div()
                .id("screenshot-tool-popover")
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
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(content)
                .into_any_element(),
        );
        layers
    }

    /// The geometry each popover was measured at: its width, and where it
    /// opens against its button.
    fn popover_layout(&self, popover: ToolPopover) -> (f32, Placement) {
        match popover {
            ToolPopover::Color => (
                if self.annotation_state.tools.show_color_names || self.annotation_state.custom_open {
                    196.
                } else {
                    52.
                },
                Placement::Below,
            ),
            ToolPopover::Size if self.options_tool() == Tool::Text => (119., Placement::Over),
            ToolPopover::Size => (61., Placement::Centered),
            ToolPopover::ArrowStyle => (149., Placement::Over),
            ToolPopover::TextStyle => (187., Placement::Over),
            ToolPopover::RedactStyle | ToolPopover::SpotlightShape => (141., Placement::Over),
            ToolPopover::CounterStyle => (224., Placement::Over),
        }
    }

    /// One menu row: the blue highlight follows the pointer, as a menu's
    /// does; the current choice is marked by its content.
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
            .cursor_pointer()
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

    /// The colour panel, measured: 24 pt swatches on a 34 pt pitch in a
    /// 52 pt column, a ring around the current one, a hairline, then the
    /// custom colour button. The custom section (hex, eyedropper, saved
    /// colours) opens under it.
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
                    .cursor_pointer()
                    .text_size(px(13.))
                    .text_color(theme.gray_12)
                    .child(swatch(hex, selected))
                    .when(names, |this| this.child(name()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.annotation_state.tool_popover = None;
                        this.set_tool_color(hex_owned.clone(), window, cx);
                    })),
            );
        }
        let custom_open = self.annotation_state.custom_open;
        column = column
            // Measured: 8 pt from the last swatch to the hairline, 9 pt on.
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
                    .cursor_pointer()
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
        let icon_button = |id: &'static str, icon: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .size(px(26.))
                .rounded(px(6.))
                .cursor_pointer()
                .bg(theme.gray_3)
                .hover(|style| style.bg(theme.gray_4))
                .child(svg().path(icon).size(px(14.)).text_color(theme.gray_12))
        };
        let mut custom = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(8.))
            .pb(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .children(self.annotation_state.hex_input.as_ref().map(|input| {
                        div().w(px(96.)).child(
                            ui::TextInput::plain(&theme, "screenshot-tool-hex", input)
                                .height(px(26.))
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
                    )
                    .child(
                        icon_button("screenshot-tool-favorite-add", "icons/plus.svg")
                            .tooltip(move |_window, cx| {
                                ui::Tooltip::new(&theme, tr::screenshot_tools::color::save_color())
                                    .view(cx)
                            })
                            .on_click(cx.listener(|this, _, _window, cx| {
                                cx.stop_propagation();
                                let color = this.current_color();
                                let settings = &mut this.annotation_state.tools;
                                this.annotation_state.favorites_full =
                                    tools::add_favorite(&mut settings.favorites, &color).is_err();
                                settings.save();
                                cx.notify();
                            })),
                    ),
            );
        if !favorites.is_empty() {
            let mut row = div().flex().flex_row().flex_wrap().gap(px(6.));
            for color in favorites {
                let selected = current.eq_ignore_ascii_case(&color);
                let pick = color.clone();
                let remove = color.clone();
                row = row.child(
                    div()
                        .id(SharedString::from(format!("screenshot-tool-favorite-{color}")))
                        .cursor_pointer()
                        .child(swatch(&color, selected))
                        .tooltip(move |_window, cx| {
                            ui::Tooltip::new(&theme, tr::screenshot_tools::color::remove_hint())
                                .view(cx)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            if window.modifiers().alt {
                                this.annotation_state
                                    .tools
                                    .favorites
                                    .retain(|entry| *entry != remove);
                                this.annotation_state.favorites_full = false;
                                this.annotation_state.tools.save();
                                cx.notify();
                                return;
                            }
                            this.set_tool_color(pick.clone(), window, cx);
                        })),
                );
            }
            custom = custom.child(row);
        }
        if self.annotation_state.favorites_full {
            custom = custom.child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.gray_11)
                    .child(tr::screenshot_tools::color::favorites_full()),
            );
        }
        div()
            .flex()
            .flex_col()
            .child(column)
            .child(custom)
            .into_any_element()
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
                if let Some(color) = tools::normalize_hex(&text) {
                    self.set_tool_color(color, window, cx);
                }
            }
            ui::TextInputEvent::Changed | ui::TextInputEvent::Cancelled => {}
        }
    }

    /// Pick a colour off the screen: the system sampler on macOS, a press on
    /// the screenshot elsewhere.
    fn start_eyedropper(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.annotation_state.tool_popover = None;
        #[cfg(target_os = "macos")]
        {
            let (send, receive) = tokio::sync::oneshot::channel::<[u8; 3]>();
            sample_screen_color(send);
            cx.spawn_in(window, async move |this, cx| {
                if let Ok(rgb) = receive.await {
                    this.update_in(cx, |this, window, cx| {
                        this.set_tool_color(tools::hex(rgb), window, cx);
                    })
                    .ok();
                }
            })
            .detach();
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = window;
            self.annotation_state.picking = true;
        }
        cx.notify();
    }

    /// The line-weight menu: 36 pt rows of diagonal samples, the current
    /// weight drawn white. The text tool's size menu lists point sizes with
    /// an "Aa" at each size.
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
                        this.annotation_state.tool_popover = None;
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
            let preview: AnyElement = if tool == Tool::Counter {
                let diameter = (size as f32 * 0.55).clamp(8., 26.);
                div()
                    .size(px(diameter))
                    .rounded_full()
                    .bg(if index == selected_index {
                        gpui::white()
                    } else {
                        theme.gray_11.into()
                    })
                    .into_any_element()
            } else {
                line_sample(LINE_SAMPLE_WEIGHTS[index], index == selected_index, theme)
            };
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
                    this.annotation_state.tool_popover = None;
                    this.set_tool_size(size, window, cx);
                },
                cx,
            ));
        }
        column.into_any_element()
    }

    /// Icon and label rows, 42 pt tall: Standard, Fancy, Curved, Double.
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
                        gpui::white()
                    } else {
                        theme.gray_10.into()
                    }))
                    .child(arrow_style_label(style))
                    .into_any_element(),
                move |this, window, cx| {
                    this.annotation_state.tool_popover = None;
                    this.set_arrow_style(style, window, cx);
                },
                cx,
            ));
        }
        column.into_any_element()
    }

    /// A "Text" preview in each style, then its name: 42 pt rows.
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
            let look = tools::text_look(style, ink, 16.);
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
                    this.annotation_state.tool_popover = None;
                    this.set_text_style(style, window, cx);
                },
                cx,
            ));
        }
        column.into_any_element()
    }

    /// A 16 pt icon and the style's name: 36 pt rows.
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
                        gpui::white()
                    } else {
                        theme.gray_10.into()
                    }))
                    .child(label(entry))
                    .into_any_element(),
                move |this, window, cx| {
                    this.annotation_state.tool_popover = None;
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
        let current = self
            .selected()
            .filter(|annotation| tools::is_kind(annotation, AnnotationKind::Spotlight))
            .map_or(self.annotation_state.tools.spotlight_shape, tools::spotlight_shape_of);
        self.icon_rows(
            "screenshot-tool-spotlight",
            &SPOTLIGHT_SHAPES,
            current,
            spotlight_shape_label,
            |this, shape, window, cx| this.set_spotlight_shape(shape, window, cx),
            cx,
        )
    }

    /// Four styles with a check on the current one, a hairline, the starting
    /// number with its stepper, a hairline, and Size.
    fn render_counter_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let style = self.annotation_state.tools.counter_style;
        let start = self.annotation_state.tools.counter_start;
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
                    let start = this.annotation_state.tools.counter_start;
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
                .cursor_pointer()
                .hover(|style| style.bg(theme.gray_4))
                .child(svg().path(icon).size(px(10.)).text_color(theme.gray_12))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let tools = &this.annotation_state.tools;
                    let (style, start) = (tools.counter_style, tools.counter_start + delta);
                    this.set_counter_style(style, start, window, cx);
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
                    .child(svg().path("icons/chevron-right.svg").size(px(12.)).text_color(theme.gray_11))
                    .into_any_element(),
                |this, _window, cx| {
                    this.annotation_state.tool_popover = Some(ToolPopover::Size);
                    cx.notify();
                },
                cx,
            ));
        column.into_any_element()
    }
}

/// One diagonal stroke sample, 18 pt across, round-capped.
fn line_sample(weight: f32, selected: bool, theme: Theme) -> AnyElement {
    let color: Hsla = if selected {
        gpui::white()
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

/// Open the system character palette, which types into the focused field.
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

/// The system colour sampler: a magnifier that picks any pixel on any
/// screen. `send` gets the sRGB colour, or is dropped when the person
/// cancels.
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
    unsafe {
        let sampler: Option<objc2::rc::Retained<AnyObject>> =
            msg_send![class!(NSColorSampler), new];
        let Some(sampler) = sampler else {
            return;
        };
        // The sampler copies the handler. The sampler itself is left alive:
        // one small object per pick, and releasing it while its magnifier is
        // up is not safe.
        let _: () = msg_send![&*sampler, showSamplerWithSelectionHandler: &*handler];
        std::mem::forget(sampler);
    }
}
