use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, FocusHandle, FontWeight, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ObjectFit, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Window, div, img, linear_color_stop,
    linear_gradient, prelude::FluentBuilder, px, relative, rgb, rgba, svg,
};

use crate::i18n::tr;
use crate::theme::LocaleFont as _;
use crate::{
    main_window::Mode,
    onboarding_audio::OnboardingAudio,
    permissions::{self, OSPermission, OSPermissionStatus},
    permissions_ui::{PermissionsState, RowAction},
    store,
    theme::Theme,
};

#[cfg(target_os = "windows")]
use crate::ui;

mod stage;
mod welcome_script;

pub use stage::Paper;
pub(crate) use stage::{close_dot, pager, paper_button, paper_card, paper_heading, primary_pill};

pub const ONBOARDING_WIDTH: f32 = 860.;
pub const ONBOARDING_HEIGHT: f32 = 690.;
pub const ONBOARDING_HEADER_HEIGHT: f32 = 36.;

const TOGGLE_HORIZONTAL_PADDING: f32 = 48.;
const TOGGLE_CIRCLE_SIZE: f32 = 80.;
const TOGGLE_PILL_PADDING: f32 = 16.;
const TOGGLE_LABEL_WIDTH: f32 = 184.;
const TOGGLE_LABEL_GAP: f32 = 8.;
const TOGGLE_LABEL_FONT_SIZE: f32 = 13.;
const TOGGLE_NOTE_FONT_SIZE: f32 = 12.;
const TOGGLE_NOTE_LINE_HEIGHT: f32 = 16.;

fn toggle_dimensions(width: f32) -> (f32, f32, f32) {
    let column = ((width - 2. * TOGGLE_HORIZONTAL_PADDING - 2. * TOGGLE_LABEL_GAP) / 3.)
        .clamp(1., TOGGLE_LABEL_WIDTH);
    let circle = TOGGLE_CIRCLE_SIZE.min(column);
    (column, circle, column + TOGGLE_LABEL_GAP - circle)
}

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const REQUEST_GRACE: Duration = Duration::from_secs(2);
const WELCOME_EXIT: Duration = Duration::from_millis(1100);
const WELCOME_REVEAL_DELAY: Duration = Duration::from_millis(450);
struct Cloud {
    art: &'static str,
    aspect: f32,
    top: f32,
    width: f32,
    phase: f32,
}

struct CloudLayer {
    scale: f32,
    pace: f32,
    opacity: f32,
    clouds: &'static [Cloud],
}

const fn cloud(art: (&'static str, f32), top: f32, width: f32, phase: f32) -> Cloud {
    Cloud {
        art: art.0,
        aspect: art.1,
        top,
        width,
        phase,
    }
}

const CUMULUS_A: (&str, f32) = ("onboarding/clouds/cumulus-a.webp", 387. / 896.);
const CUMULUS_B: (&str, f32) = ("onboarding/clouds/cumulus-b.webp", 360. / 760.);
const TUFT: (&str, f32) = ("onboarding/clouds/tuft-a.webp", 300. / 600.);
const BANK: (&str, f32) = ("onboarding/clouds/bank-a.webp", 241. / 864.);
const WISP: (&str, f32) = ("onboarding/clouds/wisp-a.webp", 203. / 860.);
/// The landing page's cloud art (`HomeTwo/HeroSky.tsx`) at three depths, far
/// to near. `pace` is in points per second and stays brisk enough that pixel
/// snapping never shows as stepping.
const WELCOME_CLOUD_LAYERS: [CloudLayer; 3] = [
    CloudLayer {
        scale: 0.6,
        pace: 7.,
        opacity: 0.45,
        clouds: &[
            cloud(CUMULUS_B, 0.06, 380., 0.1),
            cloud(WISP, 0.15, 420., 0.45),
            cloud(TUFT, 0.28, 300., 0.7),
            cloud(BANK, 0.38, 400., 0.25),
            cloud(CUMULUS_A, 0.47, 450., 0.85),
            cloud(WISP, 0.02, 360., 0.6),
        ],
    },
    CloudLayer {
        scale: 0.9,
        pace: 12.,
        opacity: 0.75,
        clouds: &[
            cloud(CUMULUS_A, 0.12, 520., 0.3),
            cloud(BANK, 0.34, 480., 0.75),
            cloud(TUFT, 0.5, 320., 0.05),
            cloud(CUMULUS_B, 0.58, 440., 0.55),
            cloud(WISP, 0.24, 380., 0.95),
        ],
    },
    CloudLayer {
        scale: 1.5,
        pace: 20.,
        opacity: 0.85,
        clouds: &[
            cloud(CUMULUS_A, 0.74, 620., 0.2),
            cloud(BANK, 0.82, 600., 0.7),
            cloud(CUMULUS_B, -0.2, 520., 0.45),
        ],
    },
];
/// The entrance's length; frames are requested until it ends even while the
/// window is inactive, so it never freezes half-faded.
const WELCOME_ENTRANCE_SECS: f32 = 3.4;

/// Whether the welcome scene keeps moving after its entrance: in a focused
/// window, unless motion is reduced or the window draws on the CPU, where
/// every frame of the scene kept several cores busy. It then rests as it
/// does in an unfocused window.
fn welcome_scene_moves(focused: bool, reduce_motion: bool, software: bool) -> bool {
    focused && !reduce_motion && !software
}

/// A renderer that draws on the CPU: one that says so, or Windows' Basic
/// Render Driver (WARP), which DXGI does not always flag as software.
pub(crate) fn draws_on_cpu(specs: &gpui::GpuSpecs) -> bool {
    specs.is_software_emulated || specs.device_name.contains("Basic Render Driver")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
enum Step {
    Permissions,
    Overview,
    Instant,
    Studio,
    Screenshot,
    Toggle,
    Shortcuts,
    Faq,
}

/// Opening Settings for this row also floats the + / drag guide: the
/// required rows, and Input Monitoring, which macOS 27.3 only lists via +.
fn guided_permission(permission: OSPermission) -> bool {
    (permission.required() || permission == OSPermission::InputMonitoring)
        && crate::permission_guide::eligible(permission)
}

impl Step {
    const ALL: [Self; 8] = [
        Self::Permissions,
        Self::Overview,
        Self::Instant,
        Self::Studio,
        Self::Screenshot,
        Self::Toggle,
        Self::Shortcuts,
        Self::Faq,
    ];

    fn first(macos: bool, permissions_only: bool) -> Self {
        if macos || permissions_only {
            Self::Permissions
        } else {
            Self::Overview
        }
    }

    fn next(self, permissions_only: bool, core_granted: bool) -> Option<Self> {
        if permissions_only || (self == Self::Permissions && !core_granted) {
            return None;
        }
        Self::ALL.get(self as usize + 1).copied()
    }

    fn previous(self, first: Self) -> Option<Self> {
        if self as usize <= first as usize {
            return None;
        }
        Self::ALL.get(self as usize - 1).copied()
    }

    fn demo_timing(self) -> Option<(&'static [u64], u64)> {
        match self {
            Self::Instant => Some((&[300, 2350, 3350, 4350, 5350, 6350, 7350, 8350], 9550)),
            Self::Studio => Some((
                &[
                    300, 2350, 3350, 4350, 5350, 6350, 7350, 8150, 9150, 10150, 11150,
                ],
                12250,
            )),
            Self::Screenshot => Some((&[200, 700, 1400, 2600, 3400, 3900, 4900, 5900, 6700], 8000)),
            _ => None,
        }
    }
}

pub(crate) struct ModeDetail {
    mode: Mode,
    pub(crate) title: fn() -> &'static str,
    pub(crate) tagline: fn() -> &'static str,
    description: fn() -> &'static str,
    choice: fn() -> &'static str,
    icon: &'static str,
    pub(crate) features: [fn() -> &'static str; 4],
}

pub(crate) fn mode_detail(mode: Mode) -> &'static ModeDetail {
    match mode {
        Mode::Instant => &MODES[0],
        Mode::Studio => &MODES[1],
        Mode::Screenshot => &MODES[2],
    }
}

static MODES: [ModeDetail; 3] = [
    ModeDetail {
        mode: Mode::Instant,
        title: tr::onboarding::modes::instant::title,
        tagline: tr::onboarding::modes::instant::tagline,
        description: tr::onboarding::modes::instant::description,
        choice: tr::onboarding::toggle::instant,
        icon: "icons/instant.svg",
        features: [
            tr::onboarding::modes::instant::feature_1,
            tr::onboarding::modes::instant::feature_2,
            tr::onboarding::modes::instant::feature_3,
            tr::onboarding::modes::instant::feature_4,
        ],
    },
    ModeDetail {
        mode: Mode::Studio,
        title: tr::onboarding::modes::studio::title,
        tagline: tr::onboarding::modes::studio::tagline,
        description: tr::onboarding::modes::studio::description,
        choice: tr::onboarding::toggle::studio,
        icon: "icons/film-cut.svg",
        features: [
            tr::onboarding::modes::studio::feature_1,
            tr::onboarding::modes::studio::feature_2,
            tr::onboarding::modes::studio::feature_3,
            tr::onboarding::modes::studio::feature_4,
        ],
    },
    ModeDetail {
        mode: Mode::Screenshot,
        title: tr::onboarding::modes::screenshot::title,
        tagline: tr::onboarding::modes::screenshot::tagline,
        description: tr::onboarding::modes::screenshot::description,
        choice: tr::onboarding::toggle::screenshot,
        icon: "icons/screenshot.svg",
        features: [
            tr::onboarding::modes::screenshot::feature_1,
            tr::onboarding::modes::screenshot::feature_2,
            tr::onboarding::modes::screenshot::feature_3,
            tr::onboarding::modes::screenshot::feature_4,
        ],
    },
];

const FAQ: [(fn() -> &'static str, fn() -> &'static str); 5] = [
    (
        tr::onboarding::faq::free::question,
        tr::onboarding::faq::free::answer,
    ),
    (
        tr::onboarding::faq::instant_vs_studio::question,
        tr::onboarding::faq::instant_vs_studio::answer,
    ),
    (
        tr::onboarding::faq::storage::question,
        tr::onboarding::faq::storage::answer,
    ),
    (
        tr::onboarding::faq::shortcuts::question,
        tr::onboarding::faq::shortcuts::answer,
    ),
    (
        tr::onboarding::faq::sharing::question,
        tr::onboarding::faq::sharing::answer,
    ),
];

pub struct OnboardingWindow {
    theme: Theme,
    step: Step,
    first_step: Step,
    permissions_only: bool,
    state: PermissionsState,
    pending: Option<OSPermission>,
    media_request_pending: bool,
    poll: Option<gpui::Task<()>>,
    verify: Option<gpui::Task<()>>,
    refresh: Option<gpui::Task<()>>,
    animated: bool,
    welcome: bool,
    welcome_exiting: bool,
    welcome_exit: Option<gpui::Task<()>>,
    welcome_at: Option<std::time::Instant>,
    welcome_exit_at: Option<std::time::Instant>,
    welcome_scene: f32,
    welcome_tick: Option<std::time::Instant>,
    reduce_motion: bool,
    /// The window draws on the CPU (no GPU), read on the first welcome frame.
    software_render: Option<bool>,
    step_delay: Duration,
    audio: Option<OnboardingAudio>,
    muted: bool,
    demo_task: Option<gpui::Task<()>>,
    demo_phase: usize,
    demo_cycle: usize,
    mode_choice: ModeChoice,
    mode_save_failed: bool,
    step_revision: usize,
    transition_direction: f32,
    faq_open: [bool; FAQ.len()],
    error: Option<String>,
    focus: OnboardingFocus,
    stage: stage::StageState,
    step_at: std::time::Instant,
    open_at_login: bool,
    screenshot_tool_status: ScreenshotToolCache,
    macos_keys_refresh: Option<gpui::Task<()>>,
}

impl OnboardingWindow {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        window.on_window_should_close(cx, |_window, cx| {
            cx.defer(crate::app_windows::onboarding_closed);
            true
        });
        let forced = crate::permissions_ui::surface_forced();
        let state = PermissionsState::initial();
        let revisit = store::has_completed_onboarding() && !state.necessary_granted();
        let permissions_only = revisit || forced;
        let first_step = Step::first(cfg!(target_os = "macos"), permissions_only);
        let welcome = !store::has_completed_startup() && !permissions_only;
        let muted = store::store_section("audioSettings")
            .get("isMuted")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        crate::theme::bind_window(window, cx);
        let granted = std::array::from_fn(|i| state.status(OSPermission::ALL[i]).permitted());
        let mut this = Self {
            theme: Theme::for_window(window, cx, true),
            step: first_step,
            first_step,
            permissions_only,
            state,
            pending: None,
            media_request_pending: false,
            poll: None,
            verify: None,
            refresh: None,
            animated: window.is_window_active(),
            welcome,
            welcome_exiting: false,
            welcome_exit: None,
            welcome_at: None,
            welcome_exit_at: None,
            welcome_scene: 0.,
            welcome_tick: None,
            reduce_motion: cx.reduce_motion(),
            software_render: None,
            step_delay: Duration::ZERO,
            audio: welcome.then(|| OnboardingAudio::new(muted, cx)),
            muted,
            demo_task: None,
            demo_phase: 0,
            demo_cycle: 0,
            mode_save_failed: false,
            mode_choice: ModeChoice {
                selected: ModeChoice::saved(cx),
            },
            step_revision: 0,
            transition_direction: 1.,
            faq_open: [false; FAQ.len()],
            error: None,
            focus: OnboardingFocus::new(cx),
            stage: stage::StageState::new(granted),
            step_at: std::time::Instant::now(),
            open_at_login: false,
            screenshot_tool_status: ScreenshotToolCache::default(),
            macos_keys_refresh: None,
        };
        cx.observe_window_activation(window, |this: &mut Self, window, cx| {
            this.animated = window.is_window_active();
            this.screenshot_tool_status
                .on_window_activation(this.animated);
            this.mode_choice
                .on_window_activation(this.animated, this.step, || ModeChoice::saved(cx));
            if this.animated {
                if this.permissions_visible() {
                    this.refresh_permissions(window, cx);
                }
                if !this.welcome && this.step == Step::Screenshot {
                    this.refresh_macos_screenshot_keys(cx);
                }
                this.arm_demo(window, cx);
            } else {
                this.demo_task = None;
                if !surface_visible(window) {
                    this.poll = None;
                    this.refresh = None;
                }
            }
            cx.notify();
        })
        .detach();
        #[cfg(debug_assertions)]
        if !this.welcome
            && !this.permissions_only
            && let Ok(name) = std::env::var("CAP_GPUI_ONBOARDING_STEP")
            && let Some(step) = Step::ALL
                .into_iter()
                .find(|step| format!("{step:?}").eq_ignore_ascii_case(&name))
        {
            this.step = step;
        }
        this.refresh_macos_screenshot_keys(cx);
        this.arm_poll(window, cx);
        this.arm_demo(window, cx);
        this
    }

    pub fn focus_root(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus.root, cx);
    }

    fn permissions_visible(&self) -> bool {
        !self.welcome && self.step == Step::Permissions
    }

    fn arm_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.permissions_visible()
            || !surface_visible(window)
            || self.poll.is_some()
            || self.state.all_shown_granted()
        {
            return;
        }
        self.poll = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let visible = this
                    .update_in(cx, |this, window, _| {
                        let visible = this.permissions_visible() && surface_visible(window);
                        if !visible {
                            this.poll = None;
                        }
                        visible
                    })
                    .unwrap_or(false);
                if !visible {
                    return;
                }
                let raw = cx
                    .background_executor()
                    .spawn(async { crate::permissions_ui::sweep_raw() })
                    .await;
                let done = this
                    .update_in(cx, |this, window, cx| {
                        if !this.permissions_visible() || !surface_visible(window) {
                            return true;
                        }
                        if this.state.apply_raw(raw) {
                            this.grants_changed();
                            cx.notify();
                        }
                        let media_request_pending = permissions::media_request_pending();
                        if media_request_pending != this.media_request_pending {
                            this.media_request_pending = media_request_pending;
                            cx.notify();
                        }
                        this.state.all_shown_granted()
                    })
                    .unwrap_or(true);
                if done {
                    this.update_in(cx, |this, _, _| {
                        this.poll = None;
                        this.pending = None;
                        this.verify = None;
                    })
                    .ok();
                    return;
                }
            }
        }));
    }

    fn grants_changed(&mut self) {
        if let Some(pending) = self.pending
            && self.state.status(pending) != OSPermissionStatus::NotDetermined
        {
            self.pending = None;
            self.verify = None;
        }
    }

    fn refresh_permissions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !surface_visible(window) || self.refresh.is_some() {
            return;
        }
        self.refresh = Some(cx.spawn_in(window, async move |this, cx| {
            let raw = cx
                .background_executor()
                .spawn(async { crate::permissions_ui::sweep_raw() })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.refresh = None;
                if !this.permissions_visible() || !surface_visible(window) {
                    return;
                }
                if this.state.apply_raw(raw) {
                    this.grants_changed();
                }
                if this.state.all_shown_granted() {
                    this.pending = None;
                    this.verify = None;
                    this.poll = None;
                } else {
                    this.arm_poll(window, cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        if !self.state.necessary_granted() || !self.accept_starting_mode(cx) {
            return;
        }
        if !store::set_has_completed_onboarding(true) || !store::set_has_completed_startup(true) {
            self.error = Some(tr::onboarding::error::save_progress().into());
            cx.notify();
            return;
        }
        self.poll = None;
        self.verify = None;
        self.refresh = None;
        self.demo_task = None;
        self.audio = None;
        self.macos_keys_refresh = None;
        // A Screen Recording grant made in this session only takes effect in a
        // new process, however onboarding was left (Skip the tour included).
        if self.needs_relaunch() {
            permissions::relaunch(cx);
            return;
        }
        cx.defer(crate::app_windows::onboarding_finished);
    }

    fn continue_from_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.welcome || self.welcome_exiting {
            return;
        }
        if !store::set_has_completed_startup(true) {
            self.error = Some(tr::onboarding::error::save_progress().into());
            cx.notify();
            return;
        }
        self.welcome_exiting = true;
        self.welcome_exit_at = Some(std::time::Instant::now());
        self.step_at = std::time::Instant::now();
        self.step_revision = self.step_revision.wrapping_add(1);
        self.step_delay = WELCOME_REVEAL_DELAY;
        self.transition_direction = 1.;
        cx.notify();
        self.welcome_exit = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(WELCOME_EXIT).await;
            this.update_in(cx, |this, window, cx| {
                this.welcome = false;
                this.welcome_exiting = false;
                this.welcome_exit_at = None;
                this.audio = None;
                this.focus_root(window, cx);
                if this.permissions_visible() {
                    this.refresh_permissions(window, cx);
                }
                this.arm_poll(window, cx);
                this.arm_demo(window, cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn go_to(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        if self.welcome || self.permissions_only || self.step == step {
            return;
        }
        self.transition_direction = if step as usize > self.step as usize {
            1.
        } else {
            -1.
        };
        self.step = step;
        self.step_at = std::time::Instant::now();
        self.step_revision = self.step_revision.wrapping_add(1);
        self.step_delay = Duration::ZERO;
        self.poll = None;
        self.verify = None;
        self.refresh = None;
        self.pending = None;
        self.demo_task = None;
        self.demo_phase = 0;
        self.demo_cycle = 0;
        self.mode_choice
            .on_step_entered(step, || ModeChoice::saved(cx));
        self.mode_save_failed = false;
        self.screenshot_tool_status.on_step_entered(step);
        self.focus_root(window, cx);
        if self.permissions_visible() {
            self.refresh_permissions(window, cx);
        }
        if step == Step::Screenshot {
            self.refresh_macos_screenshot_keys(cx);
        }
        self.arm_poll(window, cx);
        self.arm_demo(window, cx);
        cx.notify();
    }

    fn next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.welcome || (self.step == Step::Permissions && !self.state.necessary_granted()) {
            return;
        }
        if self.step == Step::Permissions && self.needs_relaunch() {
            permissions::relaunch(cx);
            return;
        }
        if self.permissions_only || self.step == Step::Faq {
            self.finish(cx);
        } else if let Some(next) = self
            .step
            .next(self.permissions_only, self.state.necessary_granted())
            && self.accept_starting_mode(cx)
        {
            self.go_to(next, window, cx);
        }
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.permissions_only
            && let Some(previous) = self.step.previous(self.first_step)
        {
            self.go_to(previous, window, cx);
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.modifiers.platform && key.key == "w" {
            cx.stop_propagation();
            cx.defer(crate::app_windows::close_onboarding);
            return;
        }
        if key.modifiers.platform || key.modifiers.control || key.modifiers.alt {
            return;
        }
        if ignore_held_key(event, window, cx) {
            return;
        }
        if self.welcome {
            if key.key == "enter" {
                cx.stop_propagation();
                self.continue_from_welcome(window, cx);
            }
            return;
        }
        if self.step == Step::Toggle && matches!(key.key.as_str(), "tab" | "enter" | "space") {
            match self.focus.mode_key(key, window, cx) {
                Some(ModeAction::Choose(mode)) => {
                    self.choose_mode(mode, cx);
                }
                Some(ModeAction::Continue) => self.next(window, cx),
                None => {}
            }
            return;
        }
        match key.key.as_str() {
            "right" if !self.permissions_only && self.step != Step::Faq => self.next(window, cx),
            "left" => self.back(window, cx),
            "enter" => self.next(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn arm_demo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.welcome || !window.is_window_active() || self.demo_task.is_some() {
            return;
        }
        let Some((timings, cycle)) = self.step.demo_timing() else {
            return;
        };
        let step = self.step;
        self.demo_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let mut previous = 0_u64;
                for (index, &at) in timings.iter().enumerate() {
                    cx.background_executor()
                        .timer(Duration::from_millis(at.saturating_sub(previous)))
                        .await;
                    previous = at;
                    let current = this
                        .update_in(cx, |this, window, cx| {
                            if this.welcome || this.step != step || !window.is_window_active() {
                                this.demo_task = None;
                                return false;
                            }
                            this.demo_phase = index + 1;
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if !current {
                        return;
                    }
                }
                cx.background_executor()
                    .timer(Duration::from_millis(cycle.saturating_sub(previous)))
                    .await;
                let current = this
                    .update_in(cx, |this, window, cx| {
                        if this.welcome || this.step != step || !window.is_window_active() {
                            this.demo_task = None;
                            return false;
                        }
                        this.demo_phase = 0;
                        this.demo_cycle = this.demo_cycle.wrapping_add(1);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !current {
                    return;
                }
            }
        }));
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        if let Some(audio) = &self.audio {
            audio.set_muted(self.muted);
        }
        if !store::set_store_setting(
            "audioSettings",
            "isMuted",
            serde_json::Value::Bool(self.muted),
        ) {
            self.error = Some(tr::onboarding::error::save_sound().into());
        }
        cx.notify();
    }

    fn act(&mut self, permission: OSPermission, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending.is_some() || !self.permissions_visible() {
            return;
        }
        self.pending = Some(permission);
        self.stage.waiting_on = Some(permission);
        self.verify = Some(cx.spawn_in(window, async move |this, cx| {
            let raw = cx
                .background_executor()
                .spawn(async { crate::permissions_ui::sweep_raw() })
                .await;
            let should_verify = this
                .update_in(cx, |this, window, cx| {
                    if !this.permissions_visible() {
                        this.pending = None;
                        return false;
                    }
                    let action = this.state.refreshed_action(permission, raw);
                    match action {
                        None => {
                            this.pending = None;
                            cx.notify();
                            false
                        }
                        Some(RowAction::OpenSettings) if guided_permission(permission) => {
                            this.pending = None;
                            this.state.note_settings_opened(permission);
                            permissions::open_permission_settings(permission);
                            cx.defer(move |cx| crate::permission_guide::start(permission, cx));
                            this.arm_poll(window, cx);
                            cx.notify();
                            false
                        }
                        Some(RowAction::OpenSettings) => {
                            this.pending = None;
                            this.state.note_settings_opened(permission);
                            permissions::open_permission_settings(permission);
                            this.arm_poll(window, cx);
                            cx.notify();
                            false
                        }
                        Some(RowAction::Request) => {
                            permissions::request_permission(permission);
                            this.arm_poll(window, cx);
                            cx.notify();
                            true
                        }
                    }
                })
                .unwrap_or(false);
            if !should_verify {
                return;
            }
            cx.background_executor().timer(REQUEST_GRACE).await;
            let raw = cx
                .background_executor()
                .spawn(async { crate::permissions_ui::sweep_raw() })
                .await;
            this.update_in(cx, |this, _, cx| {
                if !this.permissions_visible() {
                    return;
                }
                this.state.apply_raw(raw);
                this.pending = None;
                this.media_request_pending = permissions::media_request_pending();
                if permission.required() && !this.state.status(permission).permitted() {
                    this.state.note_request_failed(permission);
                    // The request has added Cap to the pane's list (the way
                    // the Tauri app always asked first); if the alert did not
                    // end in a grant, the pane opens with the drag guide.
                    if guided_permission(permission) {
                        this.state.note_settings_opened(permission);
                        permissions::open_permission_settings(permission);
                        cx.defer(move |cx| crate::permission_guide::start(permission, cx));
                    }
                }
                if this.state.all_shown_granted() {
                    this.poll = None;
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn success_palette(&self) -> (Hsla, Hsla, Hsla) {
        if self.theme.is_dark() {
            (
                Theme::with_alpha(gpui::rgb(0x46a758), 0.16),
                Theme::with_alpha(gpui::rgb(0x46a758), 0.38),
                gpui::rgb(0x63d489).into(),
            )
        } else {
            (
                gpui::rgb(0xebf9ef).into(),
                gpui::rgb(0xc9ebd5).into(),
                gpui::rgb(0x18794e).into(),
            )
        }
    }

    fn refresh_macos_screenshot_keys(&mut self, cx: &mut Context<Self>) {
        if crate::screenshot_shortcuts::SUPPORTED && self.macos_keys_refresh.is_none() {
            let task = crate::screenshot_shortcuts::refresh_macos_owned(cx);
            self.macos_keys_refresh = Some(cx.spawn(async move |this, cx| {
                task.await;
                this.update(cx, |this, cx| {
                    this.macos_keys_refresh = None;
                    this.screenshot_tool_status.invalidate();
                    if this.step == Step::Screenshot {
                        cx.notify();
                    }
                })
                .ok();
            }));
        }
    }

    fn ensure_screenshot_tool_status(&mut self, cx: &gpui::App) -> ScreenshotToolStatus {
        let Some(keys) = ScreenshotKeys::here() else {
            return ScreenshotToolStatus::default();
        };
        self.screenshot_tool_status.resolve(
            || keys.taken(&store::hotkeys_raw(), cx),
            crate::login_item::offer_box,
        )
    }

    fn run_screenshot_keys(&mut self, keys: ScreenshotKeys, cx: &mut Context<Self>) {
        self.screenshot_tool_status.invalidate();
        let status = self.ensure_screenshot_tool_status(cx);
        let flow = keys.start(status.offer_login_item, self.open_at_login, cx);
        cx.spawn(async move |this, cx| {
            flow.await;
            crate::login_item::take_choice();
            this.update(cx, |this, cx| {
                this.screenshot_tool_status.invalidate();
                if this.step == Step::Screenshot {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

pub(crate) fn mode_doodle(mode: Mode) -> &'static crate::doodle::Doodle {
    match mode {
        Mode::Instant => &crate::onboarding_doodles::UPLOAD,
        Mode::Studio => &crate::onboarding_doodles::TRACKS,
        Mode::Screenshot => &crate::onboarding_doodles::SNAP,
    }
}

fn surface_visible(window: &Window) -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::platform::window_is_visible(window)
    }
    #[cfg(not(target_os = "macos"))]
    {
        window.is_window_active()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ScreenshotToolStatus {
    taken: bool,
    offer_login_item: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ScreenshotToolCache {
    status: Option<ScreenshotToolStatus>,
}

impl ScreenshotToolCache {
    fn resolve(
        &mut self,
        probe_taken: impl FnOnce() -> bool,
        probe_offer_login_item: impl FnOnce() -> bool,
    ) -> ScreenshotToolStatus {
        *self.status.get_or_insert_with(|| {
            let taken = probe_taken();
            let offer_login_item = !taken && probe_offer_login_item();
            ScreenshotToolStatus {
                taken,
                offer_login_item,
            }
        })
    }

    fn invalidate(&mut self) {
        self.status = None;
    }

    fn on_window_activation(&mut self, active: bool) {
        if active {
            self.invalidate();
        }
    }

    fn on_step_entered(&mut self, step: Step) {
        if step == Step::Screenshot {
            self.invalidate();
        }
    }

    fn cached(&self) -> Option<ScreenshotToolStatus> {
        self.status
    }
}

fn ignore_held_key(event: &KeyDownEvent, window: &mut Window, cx: &mut gpui::App) -> bool {
    if event.is_held
        && matches!(
            event.keystroke.key.as_str(),
            "enter" | "space" | "left" | "right"
        )
    {
        window.prevent_default();
        cx.stop_propagation();
        return true;
    }
    false
}

struct OnboardingFocus {
    root: FocusHandle,
    modes: [FocusHandle; 3],
    next: FocusHandle,
}

#[derive(Debug, PartialEq, Eq)]
enum ModeAction {
    Choose(Mode),
    Continue,
}

impl OnboardingFocus {
    fn new(cx: &gpui::App) -> Self {
        Self {
            root: cx.focus_handle(),
            modes: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            next: cx.focus_handle().tab_stop(true),
        }
    }

    fn step_ring(&self, window: &Window) -> Option<Div> {
        (self.root.is_focused(window) && window.last_input_was_keyboard()).then(|| {
            div()
                .debug_selector(|| "onboarding-step-ring".into())
                .absolute()
                .inset_0()
                .rounded(px(16.))
                .border_2()
                .border_color(rgb(Theme::SETTINGS_ACCENT))
        })
    }

    fn mode_key(
        &self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Option<ModeAction> {
        let action = if key.key == "tab" {
            if key.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            None
        } else if let Some(index) = self.modes.iter().position(|mode| mode.is_focused(window)) {
            Some(ModeAction::Choose(MODES[index].mode))
        } else if key.key == "enter"
            && (self.root.is_focused(window) || self.next.is_focused(window))
        {
            Some(ModeAction::Continue)
        } else {
            return None;
        };
        window.prevent_default();
        cx.stop_propagation();
        action
    }
}

struct ModeChoice {
    selected: Mode,
}

impl ModeChoice {
    fn saved(cx: &gpui::App) -> Mode {
        if let Some(mode) = Mode::saved() {
            return mode;
        }
        cx.try_global::<crate::app_windows::AppWindows>()
            .and_then(|windows| windows.main.read(cx).ok())
            .map(|main| main.mode())
            .unwrap_or(Mode::Instant)
    }

    fn on_step_entered(&mut self, step: Step, saved: impl FnOnce() -> Mode) {
        if step == Step::Toggle {
            self.selected = saved();
        }
    }

    fn on_window_activation(&mut self, active: bool, step: Step, saved: impl FnOnce() -> Mode) {
        if active {
            self.on_step_entered(step, saved);
        }
    }

    fn pending_mode(&self, preferred: Mode) -> Option<Mode> {
        (preferred != self.selected).then_some(self.selected)
    }

    fn sync(&mut self, requested: Mode, applied: bool) {
        if applied {
            self.selected = requested;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScreenshotKeys {
    Mac,
    PrintScreen,
}

impl ScreenshotKeys {
    fn here() -> Option<Self> {
        if crate::screenshot_shortcuts::SUPPORTED {
            Some(Self::Mac)
        } else if crate::print_screen::SUPPORTED {
            Some(Self::PrintScreen)
        } else {
            None
        }
    }

    /// Done only when the keys are bound, registered, and (macOS) no longer
    /// answered by the system.
    fn taken(self, bindings: &serde_json::Map<String, serde_json::Value>, cx: &gpui::App) -> bool {
        use crate::screenshot_entry::ShotAction;
        let unavailable = crate::hotkeys::unavailable_actions(cx);
        let live = |action: ShotAction| !unavailable.contains(&action.store_key());
        match self {
            Self::Mac => {
                crate::screenshot_shortcuts::holds_system_defaults(bindings)
                    && live(ShotAction::Area)
                    && live(ShotAction::Fullscreen)
                    && crate::screenshot_shortcuts::keys_free(
                        &crate::screenshot_shortcuts::macos_owned(),
                    )
            }
            Self::PrintScreen => crate::print_screen::holds_key(bindings) && live(ShotAction::Area),
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Mac => tr::shot_entry::onboarding::title(),
            Self::PrintScreen => tr::print_screen::title(),
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Mac => tr::shot_entry::onboarding::description(),
            Self::PrintScreen => tr::shot_entry::onboarding::print_screen_description(),
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::Mac => tr::shot_entry::onboarding::done(),
            Self::PrintScreen => tr::shot_entry::onboarding::print_screen_done(),
        }
    }

    fn start(
        self,
        offer_login_item: bool,
        open_at_login: bool,
        cx: &mut gpui::App,
    ) -> gpui::Task<()> {
        if offer_login_item {
            crate::login_item::set_choice(open_at_login);
        }
        match self {
            Self::Mac => crate::screenshot_shortcuts::run(false, cx),
            Self::PrintScreen => crate::print_screen::run(cx),
        }
    }
}

fn copy(text: impl Into<SharedString>, size: f32, color: impl Into<Hsla>) -> Div {
    div()
        .text_size(px(size))
        .text_color(color.into())
        .child(text.into())
}

fn glyph(path: &'static str, size: f32, color: impl Into<Hsla>) -> gpui::Svg {
    svg().path(path).size(px(size)).text_color(color.into())
}

fn ease(value: f32) -> f32 {
    value * value * (3. - 2. * value)
}

fn ease_in_out(value: f32) -> f32 {
    if value < 0.5 {
        4. * value.powi(3)
    } else {
        1. - (-2. * value + 2.).powi(3) / 2.
    }
}

fn welcome_script(written: f32, opacity: f32) -> impl IntoElement {
    const FEATHER: f32 = 0.16;
    const EDGE: f32 = 2.4;
    const SHADOW_DROP: f32 = 2.;
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            if opacity <= 0. || written <= 0. {
                return;
            }
            let script = &welcome_script::WELCOME;
            let Some((origin, scale)) = script.fit(bounds) else {
                return;
            };
            let shadow_origin = (origin.0, origin.1 + SHADOW_DROP);
            let (Some(fill), Some(edge), Some(shadow)) = (
                script.path(origin, scale),
                script.stroke(origin, scale, EDGE),
                script.stroke(shadow_origin, scale, EDGE),
            ) else {
                return;
            };
            // Shadow, then the edge, then the white over it: the fill hides
            // the inner half of every stroke, joins included.
            let layers = [
                (shadow, Hsla::from(rgba(0x3f5a821f))),
                (edge, Hsla::from(rgba(0x5f7fae73))),
                (fill.clone(), Hsla::from(rgba(0xfffffff2))),
            ];
            let left = f32::from(fill.bounds.left()) - EDGE;
            let width = f32::from(fill.bounds.size.width) + 2. * EDGE;
            let top = fill.bounds.top() - px(EDGE);
            let height = fill.bounds.size.height + px(2. * EDGE + SHADOW_DROP);
            let mask = |from: f32, to: f32| gpui::ContentMask {
                bounds: gpui::Bounds {
                    origin: gpui::point(px(left + from * width), top),
                    size: gpui::size(px((to - from) * width), height),
                },
            };
            let reach = written * (1. + FEATHER);
            let solid = (reach - FEATHER).clamp(0., 1.);
            let (start, end) = (solid, reach.min(1.));
            for (path, color) in layers {
                let color = color.opacity(opacity);
                if solid > 0. {
                    window.with_content_mask(Some(mask(0., solid)), |window| {
                        window.paint_path(path.clone(), color);
                    });
                }
                // Path gradients span the path's bounds clipped to the
                // content mask, so the feather's stops run across its strip.
                if end > start {
                    let fade = (1. - (end - start) / FEATHER).max(0.);
                    window.with_content_mask(Some(mask(start, end)), |window| {
                        window.paint_path(
                            path,
                            linear_gradient(
                                90.,
                                linear_color_stop(color, 0.),
                                linear_color_stop(color.opacity(fade), 1.),
                            ),
                        );
                    });
                }
            }
        },
    )
    .size_full()
}

fn ease_out(value: f32) -> f32 {
    1. - (1. - value).powi(3)
}

fn beat(elapsed: f32, delay: f32, duration: f32) -> f32 {
    ((elapsed - delay) / duration).clamp(0., 1.)
}

#[derive(Clone, Copy)]
struct WelcomeMotion {
    t: f32,
    /// Advances only while frames are driven, so ambient motion holds still
    /// while the window is inactive instead of jumping ahead on return.
    scene: f32,
    exit: f32,
    /// 0 under Reduce Motion: fades only.
    travel: f32,
}

impl OnboardingWindow {
    fn card(&self) -> Div {
        div()
            .rounded(px(12.))
            .border_1()
            .border_color(self.theme.body_border(4))
            .bg(if self.theme.is_dark() {
                self.theme.body_fill(2)
            } else {
                gpui::white()
            })
    }

    fn paper_card(&self) -> Div {
        stage::paper_card(&stage::Paper::new(&self.theme))
    }

    fn heading(&self, title: &'static str, subtitle: &'static str) -> Div {
        stage::paper_heading(
            &stage::Paper::new(&self.theme),
            title,
            Some(subtitle.into()),
            self.step_at,
            !self.animated,
        )
    }

    fn tick_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        self.reduce_motion = cx.reduce_motion();
        let started = *self.welcome_at.get_or_insert(now);
        let entering = !self.reduce_motion
            && now.duration_since(started).as_secs_f32() < WELCOME_ENTRANCE_SECS;
        let software = *self
            .software_render
            .get_or_insert_with(|| window.gpu_specs().is_some_and(|s| draws_on_cpu(&s)));
        let running = self.welcome_exit_at.is_some()
            || entering
            || welcome_scene_moves(self.animated, self.reduce_motion, software);
        if running {
            if let Some(last) = self.welcome_tick {
                self.welcome_scene += now.duration_since(last).as_secs_f32().min(0.1);
            }
            self.welcome_tick = Some(now);
            window.request_animation_frame();
        } else {
            self.welcome_tick = None;
        }
    }

    fn welcome_motion(&self) -> WelcomeMotion {
        let still = self.reduce_motion;
        WelcomeMotion {
            t: match self.welcome_at {
                Some(at) if !still => at.elapsed().as_secs_f32(),
                _ => WELCOME_ENTRANCE_SECS,
            },
            scene: self.welcome_scene,
            exit: self.welcome_exit_at.map_or(0., |at| {
                (at.elapsed().as_secs_f32() / WELCOME_EXIT.as_secs_f32()).clamp(0., 1.)
            }),
            travel: if still { 0. } else { 1. },
        }
    }

    fn welcome_sky(&self, width: f32, height: f32, m: WelcomeMotion) -> AnyElement {
        let travel = m.travel;
        let gone = ease(m.exit);
        let unit = width / 1100.;
        let clouds_in = ease(beat(m.t, 0.4, 2.2));
        // Constant pace, never eased: images snap to device pixels, so an even
        // speed is what keeps the steps invisible.
        let layer = |depth: usize| {
            let CloudLayer {
                scale,
                pace,
                opacity,
                clouds,
            } = WELCOME_CLOUD_LAYERS[depth];
            let lift = (120. + 140. * depth as f32) * gone * travel;
            clouds.iter().map(move |cloud| {
                let Cloud {
                    art,
                    aspect,
                    top,
                    width: cloud_width,
                    phase,
                } = *cloud;
                let cloud_width = cloud_width * scale * unit * (1. + 0.25 * gone * travel);
                let span = width + cloud_width;
                let x = (phase * span + m.scene * pace * travel).rem_euclid(span) - cloud_width;
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(top * height - lift))
                    .opacity(opacity * clouds_in * (1. - gone))
                    .child(img(art).w(px(cloud_width)).h(px(cloud_width * aspect)))
            })
        };
        let mist = img("onboarding/mist.svg")
            .absolute()
            .left(px(-width * 0.1 + 20. * (m.scene / 7.).sin() * travel))
            .top(px(-200. * gone * travel))
            .w(px(width * 1.2))
            .h(px(height * 1.5))
            .object_fit(ObjectFit::Fill)
            .opacity(clouds_in * (1. - gone));
        let wave = |period: f32, phase: f32| {
            (std::f32::consts::TAU * m.scene / period + phase).sin() * travel
        };
        let light_in = ease(beat(m.t, 0.6, 3.)) * (1. - gone);
        // Twice the window's width so the sheet's edges stay off screen.
        let sun_size = width * 2.;
        let sun = img("onboarding/sun.svg")
            .absolute()
            .left(px(width * 0.84 - sun_size / 2.))
            .top(px(-height * 0.06 - sun_size / 2.))
            .size(px(sun_size))
            .object_fit(ObjectFit::Fill)
            .opacity(light_in * (0.85 + 0.15 * wave(9., 0.)));
        const RAY_BLEED: f32 = 40.;
        let rays = |art: &'static str, sway: f32, period: f32, phase: f32, strength: f32| {
            img(art)
                .absolute()
                .top_0()
                .left(px(-RAY_BLEED + sway * wave(period * 1.6, phase) * travel))
                .w(px(width + 2. * RAY_BLEED))
                .h(px(height))
                .object_fit(ObjectFit::Fill)
                .opacity(light_in * strength * (0.62 + 0.38 * wave(period, phase)))
        };

        const GRAIN_JITTER: f32 = 200.;
        let film_frame = (m.scene * 24. * travel) as u32;
        let shift = |salt: u32| ((film_frame.wrapping_mul(salt) >> 7) % 200) as f32;
        let grain = img("onboarding/grain.svg")
            .absolute()
            .left(px(-shift(2_654_435_761)))
            .top(px(-shift(2_246_822_519)))
            .w(px(width + GRAIN_JITTER))
            .h(px(height + GRAIN_JITTER))
            .object_fit(ObjectFit::Cover);
        let wash = (std::f32::consts::PI * beat(m.exit, 0.1, 0.75)).sin();
        let fill =
            |color: Hsla, opacity: f32| div().absolute().inset_0().bg(color).opacity(opacity);

        div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .bg(rgb(0xedf1f6))
            .child(
                img("onboarding/sky.svg")
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
            .child(rays("onboarding/rays-far.svg", 14., 10., 0., 0.9))
            .children(layer(0))
            .child(mist)
            .children(layer(1))
            .children(layer(2))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(relative(0.4))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(gpui::hsla(0.59, 0.36, 0.95, 0.), 0.),
                        linear_color_stop(gpui::hsla(0.59, 0.36, 0.95, 0.55), 1.),
                    )),
            )
            .child(
                img("onboarding/vignette.svg")
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill)
                    .opacity(1. - gone),
            )
            // Over the vignette, which otherwise darkens the sun's corner.
            .child(sun)
            .child(rays("onboarding/rays-near.svg", -18., 13., 2.1, 0.85))
            .child(fill(gpui::white(), 0.6 * wash))
            .child(grain)
            .child(fill(rgb(0xf6f8fb).into(), 1. - ease(beat(m.t, 0.1, 2.4))))
            .into_any_element()
    }

    /// Drawn over the whole window, header included, so no strip of the page
    /// shows above the sky as it fades. `height` is the full window's.
    fn render_welcome(&self, width: f32, height: f32, cx: &mut Context<Self>) -> AnyElement {
        let m = self.welcome_motion();
        let travel = m.travel;
        let ink = Hsla::from(rgb(0x1e2a40));

        let rise = |delay: f32, exit_delay: f32| {
            let arrive = ease_out(beat(m.t, delay, 1.3));
            let leave = ease(beat(m.exit, exit_delay, 0.4));
            let offset = (10. * (1. - arrive) - 24. * leave) * travel;
            (offset, ease(beat(m.t, delay, 1.2)) * (1. - leave))
        };
        let (title_y, title_opacity) = rise(1.0, 0.06);
        let written = if travel > 0. {
            ease_in_out(beat(m.t, 1.0, 1.8))
        } else {
            1.
        };
        let (subtitle_y, subtitle_opacity) = rise(1.35, 0.03);
        let (button_y, button_opacity) = rise(1.8, 0.);
        let logo_leave = ease(beat(m.exit, 0.09, 0.4));
        let logo_y = -24. * logo_leave * travel;
        let logo_opacity = ease(beat(m.t, 0.6, 1.2)) * (1. - logo_leave);

        let logo = img("onboarding/wordmark.svg")
            .w(px(120.))
            .h(px(40.))
            .object_fit(ObjectFit::Contain);

        let shadow = |color: u32, y: f32, blur: f32, spread: f32, inset: bool| gpui::BoxShadow {
            color: rgba(color).into(),
            offset: gpui::point(px(0.), px(y)),
            blur_radius: px(blur),
            spread_radius: px(spread),
            inset,
        };
        let button_shadow = move |lift: bool| {
            vec![
                shadow(0xffffffcc, 2., 3., -1., true),
                shadow(0x3d77c233, -1., 1., 0., true),
                shadow(
                    if lift { 0x3d77c238 } else { 0x3d77c233 },
                    if lift { 2. } else { 1. },
                    if lift { 4. } else { 2. },
                    0.,
                    false,
                ),
                shadow(
                    if lift { 0x78b2f0a6 } else { 0x78b2f08c },
                    if lift { 14. } else { 10. },
                    if lift { 30. } else { 24. },
                    -10.,
                    false,
                ),
            ]
        };
        let button = div()
            .id("onboarding-get-started")
            .tab_index(0)
            .cursor_pointer()
            .relative()
            .top(px(button_y))
            .opacity(button_opacity)
            .mt(px(52.))
            .w(px(274.))
            .h(px(58.))
            .rounded(px(14.))
            .border_1()
            .border_color(rgba(0x3f7fcda6))
            .bg(linear_gradient(
                180.,
                linear_color_stop(rgb(0xf5fafe), 0.),
                linear_color_stop(rgb(0xcfe2f6), 1.),
            ))
            .shadow(button_shadow(false))
            .hover(move |el| {
                el.border_color(rgba(0x3474c4c7))
                    .shadow(button_shadow(true))
            })
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(2.))
            .on_click(cx.listener(|this, _, window, cx| this.continue_from_welcome(window, cx)))
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(3.))
                    .right(px(3.))
                    .h(relative(0.44))
                    .rounded_t(px(11.))
                    .bg(linear_gradient(
                        180.,
                        linear_color_stop(rgba(0xffffff59), 0.),
                        linear_color_stop(rgba(0xffffff00), 1.),
                    )),
            )
            .child(
                copy(tr::onboarding::welcome::get_started(), 16., ink)
                    .line_height(px(20.))
                    .font_weight(FontWeight::MEDIUM),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(4.))
                    .child(
                        copy(
                            tr::onboarding::welcome::click_or_press(),
                            11.,
                            ink.opacity(0.55),
                        )
                        .font_weight(FontWeight::NORMAL)
                        .line_height(px(14.)),
                    )
                    .child(
                        copy(tr::onboarding::welcome::enter_key(), 10., ink.opacity(0.7))
                            .font_weight(FontWeight::MEDIUM)
                            .line_height(px(14.))
                            .px(px(4.))
                            .py(px(1.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(rgba(0x3f7fcd40))
                            .bg(rgba(0xffffffcc)),
                    ),
            );

        let content = div()
            .relative()
            .size_full()
            .pt(px(ONBOARDING_HEADER_HEIGHT))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(16.))
            .child(
                div()
                    .relative()
                    .top(px(logo_y))
                    .opacity(logo_opacity)
                    .child(logo),
            )
            .child(
                div()
                    .relative()
                    .top(px(title_y))
                    .mt(px(30.))
                    .mb(px(18.))
                    .w(px(380.))
                    .h(px(96.))
                    .when(crate::i18n::current() == crate::i18n::Locale::En, |el| {
                        el.child(welcome_script(written, title_opacity))
                    })
                    // The handwritten word is English; every other language
                    // gets its own word, fading in as the script would write.
                    .when(crate::i18n::current() != crate::i18n::Locale::En, |el| {
                        el.flex().items_center().justify_center().child(
                            copy(tr::onboarding::welcome::title(), 64., gpui::white())
                                .font_family("Source Serif 4")
                                .font_weight(FontWeight::SEMIBOLD)
                                .italic()
                                .line_height(px(80.))
                                .opacity((title_opacity * written.clamp(0., 1.)).clamp(0., 1.)),
                        )
                    }),
            )
            .child(
                copy(tr::onboarding::welcome::tagline(), 22., ink.opacity(0.75))
                    .relative()
                    .top(px(subtitle_y))
                    .opacity(subtitle_opacity)
                    .font_family("Source Serif 4")
                    .font_weight(FontWeight::LIGHT)
                    .line_height(px(32.))
                    .whitespace_nowrap(),
            )
            .child(button)
            .when_some(self.error.clone(), |el, error| {
                el.child(copy(error, 12., ink).mt(px(12.)))
            });
        let mute = div()
            .id("onboarding-mute")
            .tab_index(0)
            .absolute()
            .top(px(ONBOARDING_HEADER_HEIGHT + 12.))
            .p(px(4.))
            .when(cfg!(target_os = "macos"), |el| el.right(px(16.)))
            .when(!cfg!(target_os = "macos"), |el| el.left(px(16.)))
            .cursor_pointer()
            .hover(|el| el.opacity(0.8))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx)))
            .child(glyph(
                if self.muted {
                    "onboarding/volume-x.svg"
                } else {
                    "onboarding/volume-2.svg"
                },
                24.,
                ink.opacity(0.55),
            ));
        let dissolve = ease(beat(m.exit, 0.45, 0.55));
        div()
            .id("onboarding-welcome")
            .absolute()
            .inset_0()
            .overflow_hidden()
            .opacity(1. - dissolve)
            .child(self.welcome_sky(width, height, m))
            .child(content)
            .when(!self.welcome_exiting, |el| el.child(mute))
            .into_any_element()
    }

    fn render_overview(&self) -> AnyElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .min_h_full()
            .px(px(40.))
            .gap(px(32.))
            .child(self.heading(
                tr::onboarding::overview::title(),
                tr::onboarding::overview::subtitle(),
            ))
            .child(div().flex().gap(px(16.)).w_full().max_w(px(540.)).children(
                MODES.iter().enumerate().map(|(index, mode)| {
                    let paper = stage::Paper::new(&theme);
                    let card = self
                        .paper_card()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.))
                        .px(px(20.))
                        .pt(px(22.))
                        .pb(px(24.))
                        .child(crate::doodle::doodle(
                            mode_doodle(mode.mode),
                            paper.palette(),
                            self.step_at + Duration::from_millis(index as u64 * 180),
                            !self.animated,
                            96.,
                            84.,
                        ))
                        .child(
                            copy((mode.title)(), 15., paper.ink)
                                .font_weight(FontWeight::MEDIUM)
                                .text_center()
                                .mt(px(4.)),
                        )
                        .child(
                            copy((mode.tagline)(), 12., paper.soft)
                                .font_weight(FontWeight::NORMAL)
                                .line_height(px(16.))
                                .text_center(),
                        );
                    if !self.animated {
                        return card.into_any_element();
                    }
                    card.with_animation(
                        ("overview-card", index),
                        Animation::new(Duration::from_millis(700 + index as u64 * 100)),
                        |el, t| el.relative().top(px(16. * (1. - ease(t)))).opacity(ease(t)),
                    )
                    .into_any_element()
                }),
            ))
            .into_any_element()
    }

    fn render_detail(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let paper = stage::Paper::new(&self.theme);
        let mode = &MODES[index];
        let keys = (mode.mode == Mode::Screenshot)
            .then(ScreenshotKeys::here)
            .flatten();
        let row = div()
            .flex()
            .items_center()
            .w_full()
            .gap(px(32.))
            .child(
                div()
                    .w(px(240.))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(crate::doodle::doodle(
                                mode_doodle(mode.mode),
                                paper.palette(),
                                self.step_at,
                                !self.animated,
                                58.,
                                50.,
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.))
                                    .child(
                                        copy((mode.title)(), 20., paper.ink)
                                            .font_weight(FontWeight::MEDIUM),
                                    )
                                    .child(
                                        copy((mode.tagline)(), 12., paper.soft)
                                            .font_weight(FontWeight::NORMAL),
                                    ),
                            ),
                    )
                    .child(
                        copy((mode.description)(), 13., paper.soft)
                            .font_weight(FontWeight::NORMAL)
                            .line_height(px(20.)),
                    )
                    .child(div().flex().flex_col().gap(px(10.)).children(
                        mode.features.iter().enumerate().map(|(i, feature)| {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(crate::doodle::doodle(
                                    &crate::onboarding_doodles::TICK,
                                    paper.palette(),
                                    self.step_at + Duration::from_millis(400 + i as u64 * 140),
                                    !self.animated,
                                    18.,
                                    18.,
                                ))
                                .child(
                                    copy(feature(), 13., paper.ink).font_weight(FontWeight::NORMAL),
                                )
                        }),
                    )),
            )
            .child(
                self.paper_card()
                    .flex_1()
                    .min_w_0()
                    .h(px(if index == 1 { 300. } else { 288. }))
                    .rounded(px(16.))
                    .p(px(16.))
                    .child(self.render_demo(index)),
            );
        let page = div()
            .flex()
            .flex_col()
            .justify_center()
            .min_h_full()
            .px(px(40.))
            .py(px(24.))
            .gap(px(20.))
            .child(row);
        match keys {
            Some(keys) => page
                .child(self.render_screenshot_tool_card(keys, cx))
                .into_any_element(),
            None => page.into_any_element(),
        }
    }

    fn accept_starting_mode(&mut self, cx: &mut Context<Self>) -> bool {
        if self.step != Step::Toggle {
            return true;
        }
        let main = cx.global::<crate::app_windows::AppWindows>().main;
        let pending = match main.read(cx) {
            Ok(view) => self.mode_choice.pending_mode(view.mode()),
            Err(_) => Some(self.mode_choice.selected),
        };
        let Some(mode) = pending else {
            return true;
        };
        self.choose_mode(mode, cx)
    }

    fn choose_mode(&mut self, mode: Mode, cx: &mut Context<Self>) -> bool {
        let main = cx.global::<crate::app_windows::AppWindows>().main;
        let applied = main
            .update(cx, |view, _, cx| view.try_set_starting_mode(mode, cx))
            .unwrap_or(false);
        self.mode_changed(mode, applied, cx);
        applied
    }

    pub(crate) fn mode_changed(&mut self, requested: Mode, applied: bool, cx: &mut Context<Self>) {
        if self.step == Step::Toggle {
            self.mode_choice.sync(requested, applied);
            self.mode_save_failed = !applied;
            cx.notify();
        }
    }

    fn render_toggle(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let (column, circle, circle_gap) = toggle_dimensions(width);
        let theme = self.theme;
        let selected = self.mode_choice.selected;
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .min_h_full()
            .px(px(TOGGLE_HORIZONTAL_PADDING))
            .gap(px(32.))
            .child(self.heading(
                tr::onboarding::toggle::title(),
                tr::onboarding::toggle::subtitle(),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(20.))
                    .child(
                        self.paper_card()
                            .rounded_full()
                            .flex()
                            .gap(px(circle_gap))
                            .p(px(TOGGLE_PILL_PADDING))
                            .children(MODES.iter().enumerate().map(|(index, mode)| {
                                let active = mode.mode == selected;
                                div()
                                    .id(("onboarding-mode", index))
                                    .track_focus(&self.focus.modes[index])
                                    .map(crate::ui::keyboard_nav::ring)
                                    .role(gpui::Role::Button)
                                    .aria_label((mode.title)())
                                    .aria_description((mode.choice)())
                                    .aria_selected(active)
                                    .size(px(circle))
                                    .rounded_full()
                                    .border_2()
                                    .border_color(if active { theme.blue_9 } else { theme.gray_5 })
                                    .bg(if active {
                                        theme.body_fill(7)
                                    } else if theme.is_dark() {
                                        theme.body_fill(3)
                                    } else {
                                        gpui::white()
                                    })
                                    .cursor_pointer()
                                    .hover(|el| el.opacity(0.85))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.choose_mode(mode.mode, cx);
                                    }))
                                    .child(
                                        glyph(
                                            mode.icon,
                                            if active { 35. } else { 32. },
                                            theme.gray_12,
                                        )
                                        .opacity(if active { 1. } else { 0.5 }),
                                    )
                            })),
                    )
                    .child(div().flex().gap(px(TOGGLE_LABEL_GAP)).children(
                        MODES.iter().enumerate().map(|(index, mode)| {
                            div()
                                .id(("onboarding-mode-label", index))
                                .w(px(column))
                                .flex_shrink_0()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(4.))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.choose_mode(mode.mode, cx);
                                }))
                                .child(
                                    copy(
                                        (mode.title)(),
                                        TOGGLE_LABEL_FONT_SIZE,
                                        if mode.mode == selected {
                                            theme.gray_12
                                        } else {
                                            theme.gray_9
                                        },
                                    )
                                    .w_full()
                                    .text_center()
                                    .font_weight(FontWeight::MEDIUM),
                                )
                                .child(
                                    copy((mode.choice)(), TOGGLE_NOTE_FONT_SIZE, theme.gray_10)
                                        .w_full()
                                        .text_center()
                                        .font_weight(FontWeight::NORMAL)
                                        .line_height(px(TOGGLE_NOTE_LINE_HEIGHT)),
                                )
                        }),
                    )),
            )
            .when(self.mode_save_failed, |step| {
                step.child(copy(
                    tr::onboarding::error::save_progress(),
                    12.,
                    stage::Paper::new(&theme).red,
                ))
            })
            .into_any_element()
    }

    fn render_shortcuts(&self) -> AnyElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .min_h_full()
            .px(px(48.))
            .gap(px(24.))
            .child(self.heading(
                tr::onboarding::customize::title(),
                tr::onboarding::customize::subtitle(),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(420.))
                    .gap(px(8.))
                    .children(
                        [
                            (
                                tr::onboarding::customize::shortcuts::title(),
                                tr::onboarding::customize::shortcuts::description(),
                            ),
                            (
                                tr::onboarding::customize::s3::title(),
                                tr::onboarding::customize::s3::description(),
                            ),
                            (
                                tr::onboarding::customize::domain::title(),
                                tr::onboarding::customize::domain::description(),
                            ),
                            (
                                tr::onboarding::customize::preferences::title(),
                                tr::onboarding::customize::preferences::description(),
                            ),
                        ]
                        .into_iter()
                        .map(|(title, description)| {
                            self.paper_card()
                                .rounded(px(16.))
                                .px(px(18.))
                                .py(px(13.))
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(
                                    copy(title, 13., theme.gray_12).font_weight(FontWeight::MEDIUM),
                                )
                                .child(copy(description, 11., theme.gray_10).line_height(px(15.)))
                        }),
                    ),
            )
            .child(copy(tr::onboarding::customize::footer(), 12., theme.gray_9))
            .into_any_element()
    }

    fn render_screenshot_tool_card(
        &self,
        keys: ScreenshotKeys,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let paper = stage::Paper::new(&theme);
        let (ink, track) = (paper.ink, paper.track);
        let status = self.screenshot_tool_status.cached().unwrap_or_default();
        let taken = status.taken;
        let description = if taken {
            keys.done()
        } else {
            keys.description()
        };
        self.paper_card()
            .w_full()
            .rounded(px(16.))
            .px(px(18.))
            .py(px(13.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(copy(keys.title(), 13., theme.gray_12).font_weight(FontWeight::MEDIUM))
                    .child(copy(description, 11., theme.gray_10).line_height(px(15.)))
                    .when(status.offer_login_item, |el| {
                        el.child(self.render_open_at_login_box(ink, cx))
                    }),
            )
            .child(if taken {
                div()
                    .id("onboarding-screenshot-tool-done")
                    .flex_shrink_0()
                    .size(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(glyph("icons/circle-check.svg", 18., ink))
                    .into_any_element()
            } else {
                div()
                    .id("onboarding-screenshot-tool")
                    .flex_shrink_0()
                    .h(px(30.))
                    .px(px(14.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .border(px(1.5))
                    .border_color(ink)
                    .cursor_pointer()
                    .hover(move |el| el.bg(track))
                    .child(copy(tr::shot_entry::onboarding::set_up(), 12., ink))
                    .on_click(cx.listener(move |this, _, _, cx| this.run_screenshot_keys(keys, cx)))
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_open_at_login_box(&self, ink: Hsla, cx: &mut Context<Self>) -> AnyElement {
        let on = self.open_at_login;
        div()
            .id("onboarding-open-at-login")
            .mt(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(14.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .border(px(1.5))
                    .border_color(ink)
                    .when(on, |el| el.bg(ink))
                    .when(on, |el| {
                        el.child(glyph("icons/check.svg", 10., self.theme.gray_1))
                    }),
            )
            .child(copy(tr::login_item::with_keys(), 11., self.theme.gray_11))
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_at_login = !this.open_at_login;
                this.screenshot_tool_status.invalidate();
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_faq(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .min_h_full()
            .px(px(48.))
            .py(px(24.))
            .gap(px(24.))
            .child(self.heading(
                tr::onboarding::faq::title(),
                tr::onboarding::faq::subtitle(),
            ))
            .child(
                self.paper_card()
                    .w_full()
                    .max_w(px(480.))
                    .overflow_hidden()
                    .children(FAQ.iter().enumerate().map(|(index, (question, answer))| {
                        let open = self.faq_open[index];
                        div()
                            .when(index > 0, |el| {
                                el.border_t_1().border_color(theme.body_border(4))
                            })
                            .child(
                                div()
                                    .id(("onboarding-faq", index))
                                    .tab_index(0)
                                    .cursor_pointer()
                                    .px(px(20.))
                                    .py(px(16.))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.faq_open[index] = !this.faq_open[index];
                                        cx.notify();
                                    }))
                                    .child(
                                        copy(question(), 13., theme.gray_12)
                                            .font_weight(FontWeight::MEDIUM),
                                    )
                                    .child(glyph(
                                        if open {
                                            "icons/chevron-up.svg"
                                        } else {
                                            "icons/chevron-down.svg"
                                        },
                                        16.,
                                        theme.gray_10,
                                    )),
                            )
                            .when(open, |el| {
                                el.child(
                                    div()
                                        .px(px(20.))
                                        .pb(px(16.))
                                        .child(
                                            copy(answer(), 13., theme.gray_10).line_height(px(20.)),
                                        )
                                        .when(index == 0, |el| {
                                            el.child(
                                                copy(
                                                    tr::onboarding::faq::pricing(),
                                                    13.,
                                                    theme.blue_10,
                                                )
                                                .id("onboarding-faq-pricing")
                                                .cursor_pointer()
                                                .mt(px(8.))
                                                .on_click(|_, _, cx| {
                                                    cx.open_url(crate::auth::PRICING_URL)
                                                }),
                                            )
                                        }),
                                )
                            })
                    })),
            )
            .child(
                copy(tr::onboarding::faq::pricing_link(), 13., theme.blue_10)
                    .id("onboarding-pricing")
                    .cursor_pointer()
                    .on_click(|_, _, cx| cx.open_url(crate::auth::PRICING_URL)),
            )
            .into_any_element()
    }

    fn render_navigation(&self, cx: &mut Context<Self>) -> AnyElement {
        let paper = stage::Paper::new(&self.theme);
        let first = self.first_step as usize;
        let current = self.step as usize - first;
        let total = if self.permissions_only {
            1
        } else {
            Step::ALL.len() - first
        };
        let disabled = self.step == Step::Permissions && !self.state.necessary_granted();
        let last = self.permissions_only || self.step == Step::Faq;
        let relaunch = self.step == Step::Permissions && !disabled && self.needs_relaunch();
        let label = if relaunch {
            tr::onboarding::nav::relaunch()
        } else if self.permissions_only {
            tr::onboarding::nav::continue_to_cap()
        } else if last {
            tr::onboarding::nav::start()
        } else {
            tr::onboarding::nav::next()
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.))
            .px(px(36.))
            .pb(px(18.))
            .pt(px(8.))
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .child(div().flex_1().when(current > 0, |el| {
                        el.child(
                            copy(tr::onboarding::nav::back(), 13., paper.soft)
                                .id("onboarding-back")
                                .cursor_pointer()
                                .hover(move |el| el.text_color(paper.ink))
                                .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                        )
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .when(total > 1, |el| {
                                el.children((0..total).map(|index| {
                                    div()
                                        .h(px(6.))
                                        .w(px(if current == index { 22. } else { 6. }))
                                        .rounded_full()
                                        .bg(if current == index {
                                            paper.ink
                                        } else if current > index {
                                            paper.soft
                                        } else {
                                            paper.track
                                        })
                                }))
                            }),
                    )
                    .child(
                        div().flex_1().flex().justify_end().child(
                            div().flex().flex_col().items_end().gap(px(8.)).child(
                                div()
                                    .id("onboarding-continue")
                                    .track_focus(&self.focus.next)
                                    .map(crate::ui::keyboard_nav::ring)
                                    .h(px(46.))
                                    .px(px(26.))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(8.))
                                    .border(px(1.5))
                                    .border_color(if disabled { paper.track } else { paper.ink })
                                    .bg(if disabled {
                                        gpui::transparent_black()
                                    } else {
                                        paper.ink
                                    })
                                    .text_color(if disabled { paper.soft } else { paper.bg })
                                    .when(!disabled, |el| {
                                        el.cursor_pointer().hover(|el| el.opacity(0.88)).on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.next(window, cx)
                                            }),
                                        )
                                    })
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(label),
                                    )
                                    .child(glyph(
                                        if relaunch {
                                            "icons/rotate-ccw.svg"
                                        } else if last {
                                            "icons/check.svg"
                                        } else {
                                            "icons/move-right.svg"
                                        },
                                        15.,
                                        if disabled { paper.soft } else { paper.bg },
                                    )),
                            ),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .child(copy(
                        if disabled {
                            tr::onboarding::nav::permissions_needed()
                        } else {
                            tr::onboarding::nav::keyboard_hint()
                        },
                        11.,
                        paper.soft,
                    ))
                    .when(
                        self.state.necessary_granted() && !self.permissions_only && !last,
                        |el| {
                            el.child(
                                copy(tr::onboarding::nav::skip(), 11., paper.soft)
                                    .id("onboarding-skip")
                                    .cursor_pointer()
                                    .hover(move |el| el.text_color(paper.ink))
                                    .on_click(cx.listener(|this, _, _, cx| this.finish(cx))),
                            )
                        },
                    ),
            )
            .when_some(self.error.clone(), |el, error| {
                el.child(copy(error, 12., paper.red))
            })
            .into_any_element()
    }
}

const DEMO_RECORDING_BAR_PADDING: f32 = 24.;

const fn demo_recording_bar_max_width(live_draw_supported: bool) -> f32 {
    if live_draw_supported {
        384. - DEMO_RECORDING_BAR_PADDING
    } else {
        352. - DEMO_RECORDING_BAR_PADDING
    }
}

fn demo_recording_action_icons(studio: bool, live_draw_supported: bool) -> Vec<(&'static str, f32)> {
    let mut icons = vec![
        ("icons/pause-circle.svg", 20.),
        ("icons/restart.svg", 20.),
        ("icons/trash.svg", 20.),
    ];
    if live_draw_supported {
        icons.push(("icons/pencil.svg", 18.));
    }
    if studio {
        icons.push(("icons/flag.svg", 20.));
    }
    icons.push(("icons/settings.svg", 20.));
    icons
}

impl OnboardingWindow {
    fn demo_steps(&self, labels: [&'static str; 3], active: usize) -> Div {
        let theme = self.theme;
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .pb(px(12.))
            .children(labels.into_iter().enumerate().map(|(index, label)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(index > 0, |el| {
                        el.child(div().w(px(12.)).h(px(1.)).bg(theme.gray_5))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .px(px(8.))
                            .py(px(4.))
                            .rounded_full()
                            .border_1()
                            .border_color(if index == active {
                                theme.blue_5
                            } else {
                                theme.gray_4
                            })
                            .bg(if index == active {
                                Hsla::from(theme.blue_3)
                            } else {
                                theme.body_fill(1)
                            })
                            .child(copy(
                                format!("{}", index + 1),
                                9.,
                                if index == active {
                                    theme.blue_11
                                } else {
                                    theme.gray_9
                                },
                            ))
                            .child(copy(
                                label,
                                10.,
                                if index == active {
                                    theme.blue_11
                                } else {
                                    theme.gray_10
                                },
                            )),
                    )
            }))
    }

    fn demo_cursor(&self) -> gpui::Img {
        let windows = cfg!(target_os = "windows");
        img(if windows {
            "onboarding/cursor-windows.svg"
        } else {
            "onboarding/cursor-macos.svg"
        })
        .w(px(if windows { 24. } else { 22. }))
        .h(px(if windows { 34. } else { 32. }))
        .object_fit(ObjectFit::Contain)
    }

    fn demo_start(&self, index: usize) -> AnyElement {
        let theme = self.theme;
        let cursor = div().absolute().child(self.demo_cursor());
        let cursor = if self.animated {
            cursor
                .with_animation(
                    ("demo-start-cursor", self.demo_cycle),
                    Animation::new(Duration::from_millis(1950)),
                    |el, t| {
                        let arrival = ease(((t * 1950. - 40.) / 1450.).clamp(0., 1.));
                        let press = if t * 1950. >= 1770. { 3. } else { 0. };
                        el.left(px(-44. + 124. * arrival))
                            .top(px(54. - 28. * arrival + press))
                    },
                )
                .into_any_element()
        } else {
            cursor.left(px(80.)).top(px(29.)).into_any_element()
        };
        div()
            .relative()
            .w_full()
            .max_w(px(288.))
            .pb(px(32.))
            .child(
                div()
                    .h(px(44.))
                    .w_full()
                    .rounded_full()
                    .flex()
                    .overflow_hidden()
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(theme.blue_10, 0.),
                        linear_color_stop(theme.blue_11, 1.),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .pl(px(16.))
                            .gap(px(12.))
                            .child(glyph(MODES[index].icon, 16., gpui::white()))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        copy(
                                            tr::onboarding::demo::start_recording(),
                                            15.,
                                            gpui::white(),
                                        )
                                        .font_weight(FontWeight::MEDIUM)
                                        .whitespace_nowrap(),
                                    )
                                    .child(
                                        copy((MODES[index].title)(), 11., gpui::white())
                                            .opacity(0.9),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .px(px(12.))
                            .border_l_1()
                            .border_color(rgba(0xffffff33))
                            .bg(rgba(0xffffff0d))
                            .child(glyph("icons/caret-down.svg", 16., gpui::white())),
                    ),
            )
            .child(cursor)
            .into_any_element()
    }

    fn demo_recording(&self, studio: bool) -> Div {
        let theme = self.theme;
        let stopped = self.demo_phase >= 6;
        let time = format!("0:0{}", self.demo_phase.saturating_sub(2).min(3));
        div()
            .h(px(40.))
            .flex_shrink_0()
            .w_full()
            .max_w(px(demo_recording_bar_max_width(crate::live_draw::SUPPORTED)))
            .flex()
            .flex_row()
            .items_stretch()
            .overflow_hidden()
            .rounded(px(16.))
            .bg(theme.gray_1)
            .border_1()
            .border_color(theme.gray_5)
            .shadow(vec![gpui::BoxShadow {
                color: gpui::hsla(0., 0., 0., 0.1),
                offset: gpui::point(px(0.), px(1.)),
                blur_radius: px(3.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(4.))
                    .p(px(4.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .rounded(px(8.))
                            .py(px(4.))
                            .px(px(6.))
                            .when(stopped, |el| {
                                el.child(
                                    div()
                                        .size(px(8.))
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(theme.gray_8),
                                )
                            })
                            .when(!stopped, |el| {
                                el.child(
                                    glyph("icons/stop-circle.svg", 20., theme.red_300)
                                        .flex_shrink_0(),
                                )
                            })
                            .child(
                                copy(
                                    if stopped {
                                        tr::onboarding::demo::stopped().into()
                                    } else {
                                        time
                                    },
                                    14.,
                                    if stopped {
                                        theme.gray_10
                                    } else {
                                        theme.red_300
                                    },
                                )
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.))
                            .flex_shrink_0()
                            .opacity(if stopped { 0.45 } else { 1. })
                            .child(
                                div()
                                    .relative()
                                    .w(px(28.))
                                    .h(px(32.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(glyph("icons/microphone.svg", 20., theme.gray_12))
                                    .child(
                                        div()
                                            .absolute()
                                            .bottom(px(4.))
                                            .left(px(4.))
                                            .right(px(4.))
                                            .h(px(2.))
                                            .rounded_full()
                                            .overflow_hidden()
                                            .bg(theme.gray_10)
                                            .child(
                                                div().w(relative(0.6)).h_full().bg(theme.blue_9),
                                            ),
                                    ),
                            )
                            .children(
                                demo_recording_action_icons(studio, crate::live_draw::SUPPORTED)
                                    .into_iter()
                                    .map(|(path, size)| {
                                        div()
                                            .w(px(28.))
                                            .h(px(32.))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(8.))
                                            .child(glyph(path, size, theme.gray_11))
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .w(px(24.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_r(px(15.))
                    .border_l_1()
                    .border_color(theme.gray_5)
                    .p(px(4.))
                    .opacity(if stopped { 0.45 } else { 1. })
                    .child(glyph("icons/more-vertical.svg", 16., theme.gray_10)),
            )
    }

    fn demo_link(&self) -> Div {
        let theme = self.theme;
        let copied = self.demo_phase >= 8;
        self.card()
            .bg(if theme.is_dark() {
                theme.gray_1.into()
            } else {
                gpui::white()
            })
            .w_full()
            .max_w(px(340.))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(16.))
                    .pt(px(14.))
                    .pb(px(10.))
                    .child(
                        div()
                            .size(px(20.))
                            .rounded_full()
                            .bg(self.success_palette().0)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(glyph("icons/check.svg", 12., self.success_palette().2)),
                    )
                    .child(copy(tr::onboarding::demo::link_ready(), 12., theme.gray_12)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .m(px(12.))
                    .mt_0()
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(theme.body_fill(3))
                    .child(
                        copy("cap.so/s/m4k92x", 11., theme.gray_11)
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .px(px(8.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .bg(if copied {
                                self.success_palette().0
                            } else {
                                theme.body_fill(1)
                            })
                            .child(glyph(
                                if copied {
                                    "icons/check.svg"
                                } else {
                                    "icons/copy.svg"
                                },
                                12.,
                                if copied {
                                    self.success_palette().2
                                } else {
                                    theme.body_text()
                                },
                            ))
                            .child(copy(
                                if copied {
                                    tr::onboarding::demo::copied()
                                } else {
                                    tr::onboarding::demo::copy()
                                },
                                11.,
                                if copied {
                                    self.success_palette().2
                                } else {
                                    theme.body_text()
                                },
                            )),
                    ),
            )
    }

    fn demo_document(&self) -> Div {
        let theme = self.theme;
        self.card()
            .bg(if theme.is_dark() {
                theme.gray_1.into()
            } else {
                gpui::white()
            })
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(6.))
            .p(px(12.))
            .child(
                div()
                    .w(relative(0.75))
                    .h(px(6.))
                    .rounded_full()
                    .bg(theme.gray_5)
                    .opacity(0.5),
            )
            .child(
                div()
                    .w(relative(0.5))
                    .h(px(6.))
                    .rounded_full()
                    .bg(theme.gray_5)
                    .opacity(0.3),
            )
            .child(
                div()
                    .w_full()
                    .h(px(20.))
                    .mt(px(4.))
                    .rounded(px(3.))
                    .bg(theme.gray_5)
                    .opacity(0.2),
            )
    }

    fn demo_editor(&self) -> Div {
        let theme = self.theme;
        let phase = self.demo_phase;
        let progress = if phase >= 11 {
            100
        } else if phase >= 10 {
            75
        } else {
            25
        };
        self.card()
            .bg(if theme.is_dark() {
                theme.gray_1.into()
            } else {
                gpui::white()
            })
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .h(px(36.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .px(px(12.))
                    .border_b_1()
                    .border_color(theme.gray_3)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(self.demo_window_dots())
                            .child(copy(tr::onboarding::demo::editor(), 10., theme.gray_11)),
                    )
                    .child(
                        copy(tr::onboarding::demo::export(), 9., gpui::white())
                            .px(px(10.))
                            .py(px(4.))
                            .rounded(px(6.))
                            .bg(theme.blue_9)
                            .when(phase >= 8, |el| el.border_2().border_color(theme.blue_5)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        div().flex_1().min_w_0().p(px(12.)).child(
                            div()
                                .size_full()
                                .p(px(10.))
                                .rounded(px(8.))
                                .bg(linear_gradient(
                                    135.,
                                    linear_color_stop(rgb(0x667eea), 0.),
                                    linear_color_stop(rgb(0x764ba2), 1.),
                                ))
                                .child(self.demo_document().w_full().h(px(80.))),
                        ),
                    )
                    .child(
                        div()
                            .w(px(90.))
                            .flex_shrink_0()
                            .border_l_1()
                            .border_color(theme.gray_3)
                            .p(px(8.))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(copy(tr::onboarding::demo::style(), 8., theme.gray_9))
                            .child(
                                div()
                                    .h(px(20.))
                                    .rounded(px(3.))
                                    .border_1()
                                    .border_color(theme.gray_3)
                                    .bg(theme.body_fill(2)),
                            )
                            .child(
                                copy(tr::onboarding::demo::background(), 8., theme.gray_9)
                                    .mt(px(4.)),
                            )
                            .child(div().flex().gap(px(4.)).children(
                                [0x667eea, 0xf78c88, 0xcccccc].map(|color| {
                                    div()
                                        .size(px(16.))
                                        .rounded_full()
                                        .border_1()
                                        .border_color(theme.gray_3)
                                        .bg(rgb(color))
                                }),
                            )),
                    )
                    .when(phase >= 9, |el| {
                        el.child(
                            div()
                                .absolute()
                                .inset_0()
                                .bg(rgba(0x00000040))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    self.card()
                                        .min_w(px(200.))
                                        .px(px(24.))
                                        .py(px(20.))
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .gap(px(12.))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.))
                                                .when(phase >= 11, |el| {
                                                    el.child(glyph(
                                                        "icons/check.svg",
                                                        18.,
                                                        self.success_palette().2,
                                                    ))
                                                })
                                                .child(copy(
                                                    if phase >= 11 {
                                                        tr::onboarding::demo::export_complete()
                                                    } else {
                                                        tr::onboarding::demo::exporting()
                                                    },
                                                    14.,
                                                    theme.gray_12,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .h(px(8.))
                                                .rounded_full()
                                                .bg(theme.gray_4)
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .h_full()
                                                        .w(relative(progress as f32 / 100.))
                                                        .rounded_full()
                                                        .bg(theme.blue_9),
                                                ),
                                        )
                                        .child(copy(format!("{progress}%"), 12., theme.gray_10)),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(theme.gray_3)
                    .px(px(12.))
                    .py(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .h(px(24.))
                            .px(px(8.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(theme.gray_3)
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(3.))
                                    .rounded_full()
                                    .bg(theme.gray_4)
                                    .child(
                                        div()
                                            .w(relative(0.42))
                                            .h_full()
                                            .rounded_full()
                                            .bg(theme.gray_8),
                                    ),
                            )
                            .child(copy("0:12", 8., theme.gray_10)),
                    ),
            )
    }

    fn demo_window_dots(&self) -> Div {
        div()
            .flex()
            .gap(px(4.))
            .children((0..3).map(|_| div().size(px(8.)).rounded_full().bg(self.theme.gray_6)))
    }

    fn demo_screenshot(&self) -> AnyElement {
        let theme = self.theme;
        let phase = self.demo_phase;
        if phase <= 5 {
            let selection = div()
                .absolute()
                .left(relative(0.06))
                .top(relative(0.1))
                .w(relative(0.84))
                .h(relative(0.78))
                .border_2()
                .border_color(theme.blue_9)
                .bg(rgba(0xffffff12))
                .when(phase >= 4, |el| {
                    el.children(
                        [(false, false), (false, true), (true, false), (true, true)].map(
                            |(right, bottom)| {
                                div()
                                    .absolute()
                                    .size(px(6.))
                                    .rounded(px(1.))
                                    .bg(gpui::white())
                                    .border_1()
                                    .border_color(theme.blue_9)
                                    .when(right, |el| el.right(px(-3.)))
                                    .when(!right, |el| el.left(px(-3.)))
                                    .when(bottom, |el| el.bottom(px(-3.)))
                                    .when(!bottom, |el| el.top(px(-3.)))
                            },
                        ),
                    )
                })
                .child(
                    copy("640 × 480", 10., gpui::white())
                        .absolute()
                        .bottom(px(-26.))
                        .left(relative(0.35))
                        .rounded(px(4.))
                        .px(px(8.))
                        .py(px(3.))
                        .bg(rgba(0x000000b3)),
                );
            let selection = if phase == 3 && self.animated {
                selection
                    .with_animation(
                        ("screenshot-selection", self.demo_cycle),
                        Animation::new(Duration::from_millis(1200)).with_easing(ease),
                        |el, t| el.w(relative(0.84 * t)).h(relative(0.78 * t)),
                    )
                    .into_any_element()
            } else {
                selection.into_any_element()
            };
            return self
                .demo_document()
                .relative()
                .w_full()
                .max_w(px(380.))
                .h(px(200.))
                .overflow_hidden()
                .opacity(if phase == 0 { 0. } else { 1. })
                .when(phase >= 2, |el| {
                    el.child(div().absolute().inset_0().bg(rgba(0x00000073)))
                })
                .when(phase >= 3, |el| el.child(selection))
                .when(phase == 2, |el| {
                    el.child(
                        self.demo_cursor()
                            .absolute()
                            .left(relative(0.06))
                            .top(relative(0.1)),
                    )
                })
                .when(phase == 5, |el| {
                    el.child(div().absolute().inset_0().bg(rgba(0xffffff4d)))
                })
                .into_any_element();
        }
        self.card()
            .w_full()
            .max_w(px(420.))
            .overflow_hidden()
            .child(
                div()
                    .h(px(40.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.))
                    .border_b_1()
                    .border_color(theme.gray_3)
                    .child(self.demo_window_dots())
                    .child(
                        div().flex().gap(px(4.)).children(
                            [
                                "icons/cursor.svg",
                                "icons/square.svg",
                                "icons/circle.svg",
                                "icons/move-right.svg",
                                "icons/type.svg",
                            ]
                            .map(|path| {
                                div()
                                    .size(px(20.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.))
                                    .bg(theme.body_fill(3))
                                    .child(glyph(path, 12., theme.gray_11))
                            }),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .child(
                                copy(tr::onboarding::demo::copy(), 9., theme.gray_12)
                                    .px(px(6.))
                                    .py(px(4.))
                                    .rounded(px(4.))
                                    .bg(theme.body_fill(3)),
                            )
                            .child(
                                copy(tr::onboarding::demo::save(), 9., gpui::white())
                                    .px(px(6.))
                                    .py(px(4.))
                                    .rounded(px(4.))
                                    .bg(theme.blue_9),
                            ),
                    ),
            )
            .child(
                div().p(px(12.)).child(
                    div()
                        .relative()
                        .h(px(140.))
                        .w_full()
                        .overflow_hidden()
                        .rounded(px(4.))
                        .when(phase >= 7, |el| {
                            el.bg(linear_gradient(
                                135.,
                                linear_color_stop(rgb(0x667eea), 0.),
                                linear_color_stop(rgb(0x764ba2), 1.),
                            ))
                        })
                        .child(
                            self.demo_document()
                                .absolute()
                                .inset(px(if phase >= 8 { 12. } else { 0. }))
                                .rounded(px(if phase >= 8 { 8. } else { 0. })),
                        )
                        .when(phase >= 9, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .bottom(px(8.))
                                    .left_0()
                                    .right_0()
                                    .flex()
                                    .justify_center()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .px(px(12.))
                                            .py(px(6.))
                                            .rounded_full()
                                            .bg(theme.body_fill(1))
                                            .child(glyph(
                                                "icons/check.svg",
                                                12.,
                                                self.success_palette().2,
                                            ))
                                            .child(copy(
                                                tr::onboarding::demo::copied_to_clipboard(),
                                                11.,
                                                theme.gray_12,
                                            )),
                                    ),
                            )
                        }),
                ),
            )
            .into_any_element()
    }

    fn render_demo(&self, index: usize) -> AnyElement {
        let phase = self.demo_phase;
        let (labels, active) = match index {
            0 => (
                [
                    tr::onboarding::demo::steps::record(),
                    tr::onboarding::demo::steps::stop(),
                    tr::onboarding::demo::steps::share_link(),
                ],
                if phase <= 5 {
                    0
                } else if phase == 6 {
                    1
                } else {
                    2
                },
            ),
            1 => (
                [
                    tr::onboarding::demo::steps::record(),
                    tr::onboarding::demo::steps::edit(),
                    tr::onboarding::demo::export(),
                ],
                if phase < 7 {
                    0
                } else if phase < 9 {
                    1
                } else {
                    2
                },
            ),
            _ => (
                [
                    tr::onboarding::demo::steps::select_area(),
                    tr::onboarding::demo::steps::beautify(),
                    tr::onboarding::demo::copy(),
                ],
                if phase <= 5 {
                    0
                } else if phase <= 8 {
                    1
                } else {
                    2
                },
            ),
        };
        let content = if index == 2 {
            self.demo_screenshot()
        } else if phase <= 1 {
            div()
                .w_full()
                .flex()
                .justify_center()
                .opacity(if phase == 0 { 0. } else { 1. })
                .child(self.demo_start(index))
                .into_any_element()
        } else if phase <= 6 {
            self.demo_recording(index == 1).into_any_element()
        } else if index == 0 {
            self.demo_link().into_any_element()
        } else {
            self.demo_editor().into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.demo_steps(labels, active))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(content),
            )
            .into_any_element()
    }
}

impl Render for OnboardingWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.theme = Theme::for_window(window, cx, true);
        if self.permissions_visible() {
            self.sync_stage(window, cx);
        }
        if self.welcome {
            self.tick_welcome(window, cx);
        }
        if self.step == Step::Screenshot {
            self.ensure_screenshot_tool_status(cx);
        }
        let theme = self.theme;
        let paper = stage::Paper::new(&theme);
        let viewport = window.viewport_size();
        let width = f32::from(viewport.width);
        let content = match self.step {
            Step::Permissions => self.render_permissions(cx),
            Step::Overview => self.render_overview(),
            Step::Instant => self.render_detail(0, cx),
            Step::Studio => self.render_detail(1, cx),
            Step::Screenshot => self.render_detail(2, cx),
            Step::Toggle => self.render_toggle(width, cx),
            Step::Shortcuts => self.render_shortcuts(),
            Step::Faq => self.render_faq(cx),
        };
        let content = div().relative().min_h_full().w_full().child(content);
        let step_visible = !self.welcome || self.welcome_exiting;
        let content = if self.animated && step_visible {
            let direction = self.transition_direction;
            let delay = self.step_delay.as_secs_f32();
            content
                .with_animation(
                    ("onboarding-step", self.step_revision),
                    Animation::new(Duration::from_secs_f32(0.5 + delay)),
                    move |el, t| {
                        let t = ease(((t * (0.5 + delay) - delay) / 0.5).clamp(0., 1.));
                        el.left(px(direction * 24. * (1. - t))).opacity(t)
                    },
                )
                .into_any_element()
        } else {
            content.into_any_element()
        };
        let header = div()
            .id("onboarding-header")
            .h(px(ONBOARDING_HEADER_HEIGHT))
            .flex_shrink_0()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .when(!self.welcome, |el| el.bg(paper.bg))
            .window_control_area(gpui::WindowControlArea::Drag);
        #[cfg(target_os = "windows")]
        let header = header.justify_end().child(ui::windows_caption_controls(
            theme,
            window.is_window_active(),
            window.is_maximized(),
            true,
            false,
        ));
        #[cfg(not(target_os = "windows"))]
        let header = header
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.start_window_move()
            })
            .child(
                div()
                    .id("onboarding-close")
                    .group("onboarding-close")
                    .map(crate::ui::keyboard_nav::stop)
                    .size(px(14.))
                    .ml(px(12.))
                    .rounded_full()
                    .bg(rgb(Theme::TRAFFIC_CLOSE))
                    .hover(|el| el.bg(rgb(0xf25a53)))
                    .active(|el| el.bg(rgb(0xe6564e)))
                    .cursor_default()
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(
                        cx.listener(|_, _, _, cx| cx.defer(crate::app_windows::close_onboarding)),
                    )
                    .child(
                        glyph("icons/traffic-close.svg", 10., rgba(0x00000080))
                            .invisible()
                            .group_hover("onboarding-close", |el| el.visible()),
                    ),
            );
        let body = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .when(step_visible, |el| {
                el.bg(paper.bg).child(
                    div()
                        .relative()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .id("onboarding-scroll")
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .overflow_y_scroll()
                                .child(content),
                        )
                        .child(self.render_navigation(cx)),
                )
            });
        let choosing_mode = !self.welcome && self.step == Step::Toggle;
        let header = header.when(choosing_mode, |header| header.tab_group());
        let root = div()
            .id("onboarding")
            .track_focus(&self.focus.root.clone().tab_stop(choosing_mode))
            .key_context("OnboardingWindow")
            .capture_key_down(cx.listener(Self::on_key))
            .relative()
            .size_full()
            .overflow_hidden()
            .rounded(px(16.))
            .bg(theme.shell_bg())
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.body_text());
        if self.welcome {
            let full_height = f32::from(viewport.height);
            root.child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .bg(paper.bg)
                    .child(div().h(px(ONBOARDING_HEADER_HEIGHT)).flex_shrink_0())
                    .child(body),
            )
            .child(self.render_welcome(width, full_height, cx))
            .child(header.absolute().top_0().left_0().right_0())
        } else {
            root.flex()
                .flex_col()
                .child(header)
                .child(body)
                .when(choosing_mode, |root| {
                    root.children(self.focus.step_ring(window))
                })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::{MediaAuthorization, RawPermissions};

    #[test]
    fn windows_basic_render_driver_draws_on_the_cpu() {
        let specs = |software: bool, name: &str| gpui::GpuSpecs {
            is_software_emulated: software,
            device_name: name.into(),
            driver_name: String::new(),
            driver_info: String::new(),
        };
        assert!(draws_on_cpu(&specs(false, "Microsoft Basic Render Driver")));
        assert!(draws_on_cpu(&specs(true, "llvmpipe (LLVM 20.1.2, 256 bits)")));
        assert!(!draws_on_cpu(&specs(false, "NVIDIA GeForce RTX 4090")));
        assert!(!draws_on_cpu(&specs(false, "Intel(R) UHD Graphics 620")));
    }

    #[test]
    fn welcome_scene_rests_on_a_software_renderer() {
        assert!(welcome_scene_moves(true, false, false));
        assert!(!welcome_scene_moves(true, false, true));
        assert!(!welcome_scene_moves(true, true, false));
        assert!(!welcome_scene_moves(false, false, false));
    }

    #[test]
    fn first_run_visits_every_platform_stage_and_back_never_opens_an_omitted_step() {
        for (macos, expected) in [(true, 8), (false, 7)] {
            let first = Step::first(macos, false);
            let mut visited = vec![first];
            while let Some(next) = visited.last().unwrap().next(false, true) {
                visited.push(next);
            }
            assert_eq!(visited.len(), expected);
            assert_eq!(visited.last(), Some(&Step::Faq));
            for pair in visited.windows(2).rev() {
                assert_eq!(pair[1].previous(first), Some(pair[0]));
            }
            assert_eq!(first.previous(first), None);
            assert_eq!(visited.contains(&Step::Permissions), macos);
        }
    }

    #[test]
    fn permissions_revisit_stays_on_required_permissions_on_every_platform() {
        for macos in [false, true] {
            let first = Step::first(macos, true);
            assert_eq!(first, Step::Permissions);
            assert_eq!(first.next(true, false), None);
            assert_eq!(first.next(true, true), None);
            assert_eq!(first.previous(first), None);
        }
    }

    #[test]
    fn denied_optional_devices_do_not_block_the_tour_but_either_required_permission_does() {
        for (screen, accessibility) in [(false, false), (false, true), (true, false), (true, true)]
        {
            let state = PermissionsState::from_raw_for_test(Some(RawPermissions {
                screen_granted: screen,
                accessibility_granted: accessibility,
                input_monitoring: MediaAuthorization::NotDetermined,
                microphone: MediaAuthorization::Denied,
                camera: MediaAuthorization::Restricted,
            }));
            assert_eq!(
                Step::Permissions.next(false, state.necessary_granted()),
                (screen && accessibility).then_some(Step::Overview)
            );
            assert!(!state.all_shown_granted());
        }
    }

    #[test]
    fn a_revoked_required_permission_blocks_continuing_after_a_refresh() {
        let mut raw = RawPermissions {
            screen_granted: true,
            accessibility_granted: true,
            input_monitoring: MediaAuthorization::NotDetermined,
            microphone: MediaAuthorization::Authorized,
            camera: MediaAuthorization::Authorized,
        };
        let mut state = PermissionsState::from_raw_for_test(Some(raw));
        assert_eq!(
            Step::Permissions.next(false, state.necessary_granted()),
            Some(Step::Overview)
        );
        raw.screen_granted = false;
        assert!(state.apply_raw(Some(raw)));
        assert_eq!(
            Step::Permissions.next(false, state.necessary_granted()),
            None
        );
    }

    #[test]
    fn screenshot_tool_cache_probes_once_across_animation_frames() {
        let mut cache = ScreenshotToolCache::default();
        let mut hotkeys_probes = 0usize;
        let mut login_item_probes = 0usize;

        for _ in 0..60 {
            let status = cache.resolve(
                || {
                    hotkeys_probes += 1;
                    false
                },
                || {
                    login_item_probes += 1;
                    true
                },
            );
            assert_eq!(
                status,
                ScreenshotToolStatus {
                    taken: false,
                    offer_login_item: true,
                }
            );
        }

        assert_eq!(hotkeys_probes, 1);
        assert_eq!(login_item_probes, 1);
    }

    #[test]
    fn screenshot_tool_cache_refreshes_on_focus_step_entry_and_invalidation() {
        fn sample(
            cache: &mut ScreenshotToolCache,
            hotkeys_probes: &mut usize,
            login_item_probes: &mut usize,
            taken: bool,
            offer: bool,
        ) -> ScreenshotToolStatus {
            cache.resolve(
                || {
                    *hotkeys_probes += 1;
                    taken
                },
                || {
                    *login_item_probes += 1;
                    offer
                },
            )
        }

        let mut cache = ScreenshotToolCache::default();
        let mut hotkeys = 0usize;
        let mut login = 0usize;

        assert_eq!(
            sample(&mut cache, &mut hotkeys, &mut login, false, true),
            ScreenshotToolStatus {
                taken: false,
                offer_login_item: true,
            }
        );
        assert_eq!((hotkeys, login), (1, 1));

        cache.on_window_activation(false);
        cache.on_step_entered(Step::Toggle);
        assert_eq!(
            sample(&mut cache, &mut hotkeys, &mut login, false, false),
            ScreenshotToolStatus {
                taken: false,
                offer_login_item: true,
            }
        );
        assert_eq!((hotkeys, login), (1, 1));

        cache.on_window_activation(true);
        assert_eq!(
            sample(&mut cache, &mut hotkeys, &mut login, false, false),
            ScreenshotToolStatus {
                taken: false,
                offer_login_item: false,
            }
        );
        assert_eq!((hotkeys, login), (2, 2));

        cache.on_step_entered(Step::Screenshot);
        assert_eq!(
            sample(&mut cache, &mut hotkeys, &mut login, true, true),
            ScreenshotToolStatus {
                taken: true,
                offer_login_item: false,
            }
        );
        assert_eq!((hotkeys, login), (3, 2));

        cache.invalidate();
        assert_eq!(
            sample(&mut cache, &mut hotkeys, &mut login, false, true),
            ScreenshotToolStatus {
                taken: false,
                offer_login_item: true,
            }
        );
        assert_eq!((hotkeys, login), (4, 3));
    }

    #[test]
    fn demo_recording_bar_matches_controls_width_and_mode_buttons() {
        assert_eq!(demo_recording_bar_max_width(true), 360.);
        assert_eq!(demo_recording_bar_max_width(false), 328.);
        assert_eq!(
            demo_recording_bar_max_width(crate::live_draw::SUPPORTED),
            crate::app_windows::CONTROLS_WIDTH - DEMO_RECORDING_BAR_PADDING
        );

        let studio_draw = demo_recording_action_icons(true, true);
        let instant_draw = demo_recording_action_icons(false, true);
        let studio_no_draw = demo_recording_action_icons(true, false);
        let instant_no_draw = demo_recording_action_icons(false, false);

        assert_eq!(studio_draw.len(), 6);
        assert_eq!(instant_draw.len(), 5);
        assert_eq!(studio_no_draw.len(), 5);
        assert_eq!(instant_no_draw.len(), 4);

        assert!(studio_draw.contains(&("icons/pencil.svg", 18.)));
        assert!(studio_draw.contains(&("icons/flag.svg", 20.)));
        assert!(instant_draw.contains(&("icons/pencil.svg", 18.)));
        assert!(!instant_draw.contains(&("icons/flag.svg", 20.)));
        assert!(!studio_no_draw.contains(&("icons/pencil.svg", 18.)));
        assert!(studio_no_draw.contains(&("icons/flag.svg", 20.)));
        assert!(!instant_no_draw.contains(&("icons/pencil.svg", 18.)));
        assert!(!instant_no_draw.contains(&("icons/flag.svg", 20.)));
    }

    fn geist_medium_width() -> impl FnMut(&str, f32) -> f32 {
        use cosmic_text::{
            Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Weight, fontdb::Database,
        };

        let fonts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/fonts");
        let mut database = Database::new();
        for name in ["Geist.ttf", "Geist-Medium.ttf"] {
            database.load_font_data(std::fs::read(fonts.join(name)).unwrap());
        }
        let mut system = FontSystem::new_with_locale_and_db("en-US".into(), database);

        move |text, size| {
            let attrs = Attrs::new()
                .family(Family::Name("Geist"))
                .weight(Weight::MEDIUM);
            let mut buffer = Buffer::new(&mut system, Metrics::new(size, size * 1.25));
            buffer.set_size(&mut system, None, None);
            buffer.set_text(&mut system, text, &attrs, Shaping::Advanced);
            buffer.shape_until_scroll(&mut system, false);
            buffer
                .layout_runs()
                .map(|run| {
                    let mut width = 0.;
                    let mut missing_cluster = None;
                    for glyph in run.glyphs {
                        if glyph.glyph_id != 0 {
                            width += glyph.w;
                        } else if missing_cluster != Some((glyph.start, glyph.end)) {
                            missing_cluster = Some((glyph.start, glyph.end));
                            width += run.text[glyph.start..glyph.end]
                                .chars()
                                .map(|ch| match ch {
                                    '\u{0900}'..='\u{0902}'
                                    | '\u{093A}'
                                    | '\u{093C}'
                                    | '\u{0941}'..='\u{0948}'
                                    | '\u{094D}'
                                    | '\u{0951}'..='\u{0957}'
                                    | '\u{0962}'..='\u{0963}' => 0.,
                                    '\u{0903}'
                                    | '\u{093B}'
                                    | '\u{093E}'..='\u{0940}'
                                    | '\u{0949}'..='\u{094C}'
                                    | '\u{094E}'..='\u{094F}' => 0.34,
                                    '\u{0900}'..='\u{097F}' => 0.62,
                                    _ => 1.,
                                })
                                .sum::<f32>()
                                * size;
                        }
                    }
                    width
                })
                .fold(0., f32::max)
        }
    }

    #[test]
    fn toggle_mode_labels_align_with_circles_and_fit_all_locales_on_one_line() {
        let (_, circle, gap) = toggle_dimensions(ONBOARDING_WIDTH);
        let circle_pitch = circle + gap;
        let label_pitch = TOGGLE_LABEL_WIDTH + TOGGLE_LABEL_GAP;
        assert_eq!(circle_pitch, label_pitch);

        let content_width = ONBOARDING_WIDTH - 2. * TOGGLE_HORIZONTAL_PADDING;
        let count = MODES.len() as f32;
        let pill_width = count * TOGGLE_CIRCLE_SIZE + (count - 1.) * gap + 2. * TOGGLE_PILL_PADDING;
        let label_row_width = count * TOGGLE_LABEL_WIDTH + (count - 1.) * TOGGLE_LABEL_GAP;
        assert!(pill_width <= content_width);
        assert!(label_row_width <= content_width);

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut measure = geist_medium_width();

        let sections = [
            "[onboarding.modes.instant]",
            "[onboarding.modes.studio]",
            "[onboarding.modes.screenshot]",
        ];
        for locale in crate::i18n::Locale::ALL {
            let path = root.join(format!("locales/{}.toml", locale.code()));
            if !path.exists() {
                continue;
            }
            let catalog = std::fs::read_to_string(&path).unwrap();
            let mut section = "";
            let mut checked = 0usize;
            for line in catalog.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with('[') && trimmed.ends_with(']') {
                    section = trimmed;
                    continue;
                }
                if sections.contains(&section)
                    && let Some(raw) = trimmed.strip_prefix("title = ")
                {
                    let title: String = serde_json::from_str(raw).unwrap();
                    let width = measure(&title, TOGGLE_LABEL_FONT_SIZE);
                    assert!(
                        width < TOGGLE_LABEL_WIDTH,
                        "{} {section} {title:?} measured {width:.1}px >= {TOGGLE_LABEL_WIDTH}px",
                        locale.code()
                    );
                    checked += 1;
                }
            }
            assert_eq!(
                checked,
                sections.len(),
                "missing mode titles in {}",
                locale.code()
            );
        }
    }

    #[gpui::test]
    fn mode_step_keyboard_navigation_includes_the_window_buttons(cx: &mut gpui::TestAppContext) {
        struct ModeStep {
            focus: OnboardingFocus,
            actions: Vec<ModeAction>,
        }

        impl Render for ModeStep {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .relative()
                    .size_full()
                    .track_focus(&self.focus.root.clone().tab_stop(true))
                    .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if !ignore_held_key(event, window, cx)
                            && let Some(action) = this.focus.mode_key(&event.keystroke, window, cx)
                        {
                            this.actions.push(action);
                        }
                    }))
                    .child(div().tab_group().child(crate::ui::windows_caption_controls(
                        Theme::light(),
                        true,
                        false,
                        true,
                        false,
                    )))
                    .children(self.focus.modes.iter().map(|mode| div().track_focus(mode)))
                    .child(div().id("continue").track_focus(&self.focus.next).on_click(
                        cx.listener(|this, _, _, _| this.actions.push(ModeAction::Continue)),
                    ))
                    .children(self.focus.step_ring(window))
            }
        }

        let (step, visual) = cx.add_window_view(|window, cx| {
            let focus = OnboardingFocus::new(cx);
            window.focus(&focus.root, cx);
            ModeStep {
                focus,
                actions: Vec::new(),
            }
        });
        let draw = |visual: &mut gpui::VisualTestContext| {
            visual.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
        };
        draw(visual);
        let mut press = |key: &str| {
            visual.simulate_keystrokes(key);
            if matches!(key, "enter" | "space") {
                visual.simulate_event(KeyDownEvent {
                    keystroke: gpui::Keystroke::parse(key).unwrap(),
                    is_held: true,
                    prefer_character_input: false,
                });
            }
            visual.simulate_event(gpui::KeyUpEvent {
                keystroke: gpui::Keystroke::parse(key).unwrap(),
            });
            draw(visual);
            let ring = visual.debug_bounds("onboarding-step-ring");
            visual.update(|window, cx| {
                let root = &step.read(cx).focus.root;
                assert_eq!(ring.is_some(), root.is_focused(window));
                window.focused(cx).unwrap()
            })
        };
        let instant = press("tab");
        let root = press("shift-tab");
        press("enter");
        assert_eq!(press("tab"), instant);
        press("enter");
        let studio = press("tab");
        press("space");
        let screenshot = press("tab");
        let next = press("tab");
        press("enter");
        let minimize = press("tab");
        let close = press("tab");
        assert_ne!(minimize, close);
        assert_eq!(press("tab"), root);
        for expected in [close, minimize, next, screenshot, studio, instant, root] {
            assert_eq!(press("shift-tab"), expected);
        }
        visual.update(|_, cx| {
            assert_eq!(
                step.read(cx).actions,
                [
                    ModeAction::Continue,
                    ModeAction::Choose(Mode::Instant),
                    ModeAction::Choose(Mode::Studio),
                    ModeAction::Continue,
                ]
            );
        });
    }

    #[test]
    fn mode_choice_columns_fit_a_scaled_display() {
        for width in [328., 508., 540., ONBOARDING_WIDTH] {
            let (column, circle, gap) = toggle_dimensions(width);
            assert_eq!(circle + gap, column + TOGGLE_LABEL_GAP);
            assert!(3. * column + 2. * TOGGLE_LABEL_GAP <= width - 2. * TOGGLE_HORIZONTAL_PADDING);
        }
        assert_eq!(toggle_dimensions(ONBOARDING_WIDTH).0, TOGGLE_LABEL_WIDTH);
    }

    #[test]
    fn failed_or_blocked_mode_changes_keep_the_saved_choice_and_can_retry() {
        let mut choice = ModeChoice {
            selected: Mode::Instant,
        };
        choice.sync(Mode::Studio, false);
        assert_eq!(choice.selected, Mode::Instant);
        choice.sync(Mode::Studio, true);
        assert_eq!(choice.selected, Mode::Studio);
        choice.sync(Mode::Screenshot, false);
        assert_eq!(choice.selected, Mode::Studio);
    }

    #[gpui::test]
    fn mode_choice_shows_the_saved_mode_on_entry_and_after_back_and_forward(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        store::set_test_tauri_store_path(Some(dir.path().join("store")));

        let saved = || cx.update(|cx| ModeChoice::saved(cx));
        assert_eq!(Mode::saved(), Some(Mode::Instant));
        assert!(Mode::Instant.save_for_onboarding());
        assert!(!dir.path().join("store").exists());
        let mut choice = ModeChoice { selected: saved() };
        assert_eq!(choice.selected, Mode::Instant);
        assert_eq!(choice.pending_mode(Mode::Studio), Some(Mode::Instant));
        assert_eq!(choice.pending_mode(Mode::Instant), None);

        let no_mode = br#"{ "recording_settings": { "microphoneOff": true } }"#;
        std::fs::write(dir.path().join("store"), no_mode).unwrap();
        assert_eq!(Mode::saved(), Some(Mode::Instant));
        choice.selected = Mode::Studio;
        choice.on_step_entered(Step::Toggle, saved);
        assert_eq!(choice.pending_mode(Mode::Studio), Some(Mode::Instant));
        assert_eq!(std::fs::read(dir.path().join("store")).unwrap(), no_mode);

        let original = br#"{ "recording_settings": { "mode": "studio" } }"#;
        std::fs::write(dir.path().join("store"), original).unwrap();
        assert!(Mode::Studio.save_for_onboarding());
        assert_eq!(std::fs::read(dir.path().join("store")).unwrap(), original);
        choice.on_step_entered(Step::Toggle, saved);
        assert_eq!(choice.selected, Mode::Studio);

        store::set_test_tauri_store_path(Some(dir.path().to_path_buf()));
        assert_eq!(Mode::saved(), None);
        assert!(!Mode::Instant.save_for_onboarding());
        choice.sync(Mode::Screenshot, Mode::Screenshot.save_for_onboarding());
        assert_eq!(choice.selected, Mode::Studio);
        store::set_test_tauri_store_path(Some(dir.path().join("store")));
        choice.sync(Mode::Screenshot, Mode::Screenshot.save_for_onboarding());
        assert_eq!(choice.selected, Mode::Screenshot);
        assert_eq!(choice.pending_mode(Mode::Screenshot), None);
        assert_eq!(choice.pending_mode(Mode::Studio), Some(Mode::Screenshot));
        for step in [
            Step::Screenshot,
            Step::Toggle,
            Step::Shortcuts,
            Step::Toggle,
        ] {
            choice.on_step_entered(step, saved);
            assert_eq!(choice.selected, Mode::Screenshot);
        }

        assert!(store::set_recording_mode_slug("unknown"));
        choice.on_step_entered(Step::Toggle, saved);
        assert_eq!(choice.selected, Mode::Instant);

        store::set_test_tauri_store_path(None);
    }

    #[test]
    fn mode_choice_drops_an_unsaved_pick_and_reads_the_saved_mode_only_on_its_step() {
        let mut reads = 0usize;
        let mut choice = ModeChoice {
            selected: Mode::Instant,
        };

        choice.sync(Mode::Screenshot, true);
        for step in Step::ALL {
            if step == Step::Toggle {
                continue;
            }
            choice.on_step_entered(step, || {
                reads += 1;
                Mode::Studio
            });
            choice.on_window_activation(true, step, || {
                reads += 1;
                Mode::Studio
            });
        }
        choice.on_window_activation(false, Step::Toggle, || {
            reads += 1;
            Mode::Studio
        });
        assert_eq!((choice.selected, reads), (Mode::Screenshot, 0));

        choice.on_step_entered(Step::Toggle, || {
            reads += 1;
            Mode::Studio
        });
        assert_eq!((choice.selected, reads), (Mode::Studio, 1));

        choice.sync(Mode::Screenshot, true);
        choice.on_window_activation(true, Step::Toggle, || {
            reads += 1;
            Mode::Instant
        });
        assert_eq!((choice.selected, reads), (Mode::Instant, 2));
    }

    #[test]
    fn mode_choice_step_runs_no_demo_and_each_mode_keeps_its_own_demo_and_note() {
        assert_eq!(Step::Toggle.demo_timing(), None);
        for step in [Step::Instant, Step::Studio, Step::Screenshot] {
            assert!(step.demo_timing().is_some());
        }

        for (mode, note) in [
            (Mode::Instant, tr::onboarding::toggle::instant()),
            (Mode::Studio, tr::onboarding::toggle::studio()),
            (Mode::Screenshot, tr::onboarding::toggle::screenshot()),
        ] {
            assert_eq!((mode_detail(mode).choice)(), note);
        }
    }

    #[test]
    fn mode_choice_notes_wrap_within_three_lines_of_their_column_in_all_locales() {
        const LINES: usize = 3;
        let limit = TOGGLE_LABEL_WIDTH * 0.95;
        let mut measure = geist_medium_width();
        let mut lines_of = |text: &str| -> usize {
            let mut pieces: Vec<String> = Vec::new();
            for word in text.split(' ') {
                let mut current = String::new();
                for ch in word.chars() {
                    if matches!(ch, '\u{3000}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}') {
                        if !current.is_empty() {
                            pieces.push(std::mem::take(&mut current));
                        }
                        pieces.push(ch.to_string());
                    } else {
                        current.push(ch);
                    }
                }
                if !current.is_empty() {
                    pieces.push(current);
                }
                pieces.push(" ".into());
            }
            let (mut lines, mut line) = (1, String::new());
            for piece in pieces {
                let candidate = format!("{line}{piece}");
                if measure(candidate.trim_end(), TOGGLE_NOTE_FONT_SIZE) > limit
                    && !line.trim().is_empty()
                {
                    lines += 1;
                    line = piece.trim_start().to_string();
                } else {
                    line = candidate;
                }
            }
            lines
        };

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let notes = ["instant", "screenshot", "studio"];
        for locale in crate::i18n::Locale::ALL {
            let path = root.join(format!("locales/{}.toml", locale.code()));
            if !path.exists() {
                continue;
            }
            let catalog = std::fs::read_to_string(&path).unwrap();
            let mut inside = false;
            let mut checked = 0usize;
            for line in catalog.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with('[') && trimmed.ends_with(']') {
                    inside = trimmed == "[onboarding.toggle]";
                    continue;
                }
                if inside
                    && let Some((key, raw)) = trimmed.split_once(" = ")
                    && notes.contains(&key)
                {
                    let note: String = serde_json::from_str(raw).unwrap();
                    let lines = lines_of(&note);
                    assert!(
                        lines <= LINES,
                        "{} onboarding.toggle.{key} {note:?} wraps to {lines} lines",
                        locale.code()
                    );
                    checked += 1;
                }
            }
            assert_eq!(
                checked,
                notes.len(),
                "missing mode notes in {}",
                locale.code()
            );
        }
    }
}
