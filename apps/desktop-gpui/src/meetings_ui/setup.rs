#[cfg(debug_assertions)]
pub mod dev;
mod permissions;
#[cfg(test)]
mod tests;
mod view;

pub const TITLE: &str = "Cap Meeting Setup";

use cap_meetings::settings::{Engine, MeetingSettings};
use std::time::Instant;

use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, KeyDownEvent, Subscription, Task, Window,
};

pub(crate) use permissions::{Mark, Perm};

use super::{
    MeetingWindows,
    settings::{
        accounts::LinkForm,
        picker::Pickers,
        shared::{self, Access, CloudState},
    },
};
use crate::{
    meetings::{CalendarError, MeetingEvent, Meetings, StartSource},
    permissions::OSPermission,
    theme::Theme,
    ui,
};

pub const SETUP_WIDTH: f32 = crate::onboarding_window::ONBOARDING_WIDTH;
pub const SETUP_HEIGHT: f32 = crate::onboarding_window::ONBOARDING_HEIGHT;
const PROGRESS_FILE: &str = "setup-progress.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Transcription,
    Permissions,
    Calendar,
}

impl Step {
    pub const ALL: [Step; 3] = [Self::Transcription, Self::Permissions, Self::Calendar];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    pub fn slug(self) -> &'static str {
        match self {
            Step::Permissions => "permissions",
            Step::Transcription => "transcription",
            Step::Calendar => "calendar",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Step> {
        match slug {
            "welcome" => Some(Self::Transcription),
            "behavior" | "ready" => Some(Self::Calendar),
            _ => Self::ALL.into_iter().find(|s| s.slug() == slug),
        }
    }
}

fn progress_path() -> std::path::PathBuf {
    crate::store::app_data_dir()
        .join("meetings")
        .join(PROGRESS_FILE)
}

pub fn saved_step() -> Option<Step> {
    let text = std::fs::read_to_string(progress_path()).ok()?;
    progress_step(&text)
}

fn progress_step(text: &str) -> Option<Step> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let step = Step::from_slug(value.get("step")?.as_str()?)?;
    if step == Step::Permissions && value.get("version").is_none() {
        return Some(Step::Transcription);
    }
    Some(step)
}

fn save_step(step: Step) {
    if cfg!(test) {
        return;
    }
    let path = progress_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(
        &path,
        serde_json::json!({ "version": 2, "step": step.slug() }).to_string(),
    );
}

fn clear_saved_step() {
    if cfg!(test) {
        return;
    }
    let _ = std::fs::remove_file(progress_path());
}

pub fn resume_step(settings: &MeetingSettings, saved: Option<Step>) -> Step {
    if settings.setup_completed {
        Step::Transcription
    } else {
        saved.unwrap_or(Step::Transcription)
    }
}

pub fn open(cx: &mut App) {
    open_at(None, cx);
}

#[cfg(test)]
thread_local! {
    pub(crate) static RECORDING_REQUEST: std::cell::RefCell<Option<StartSource>> = const { std::cell::RefCell::new(None) };
    pub(crate) static OPEN_REQUESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub fn open_at(step: Option<Step>, cx: &mut App) {
    open_setup(step, None, cx);
}

pub fn open_for_recording(source: StartSource, cx: &mut App) {
    open_setup(None, Some(source), cx);
}

fn open_setup(step: Option<Step>, recording: Option<StartSource>, cx: &mut App) {
    if Meetings::try_global(cx).is_none() {
        return;
    }
    #[cfg(test)]
    {
        let _ = step;
        RECORDING_REQUEST.set(recording);
        OPEN_REQUESTS.with(|count| count.set(count.get() + 1));
        return;
    }
    #[cfg(not(test))]
    open_window(step, recording, cx);
}

#[cfg(not(test))]
fn open_window(step: Option<Step>, recording: Option<StartSource>, cx: &mut App) {
    use gpui::{Bounds, WindowBounds, WindowKind, WindowOptions, px, size};
    crate::app_windows::hide_main_for_meeting_window(cx);
    if let Some(handle) = MeetingWindows::get(cx).setup {
        let open = handle.update(cx, |view, window, cx| {
            if let Ok(view) = view.downcast::<SetupWindow>() {
                view.update(cx, |view, cx| {
                    view.set_request(step, recording.clone(), window, cx);
                });
            }
        });
        if open.is_ok() {
            super::bring_to_front(handle, cx);
            return;
        }
        MeetingWindows::get(cx).setup = None;
    }
    let (width, height) = window_size(cx);
    let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
    let handle = cx.open_window(
        WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(crate::app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: WindowKind::Normal,
            focus: true,
            show: true,
            is_resizable: false,
            is_minimizable: true,
            window_min_size: Some(bounds.size),
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| {
            window.set_window_title(TITLE);
            cx.new(|cx| SetupWindow::new(step, recording, window, cx))
        },
    );
    let handle = match handle {
        Ok(handle) => handle,
        Err(error) => {
            tracing::error!("meeting setup window failed to open: {error:#}");
            return;
        }
    };
    MeetingWindows::get(cx).setup = Some(handle.into());
    let native = handle
        .update(cx, |view, window, cx| {
            crate::platform::kick_display_link(window);
            view.focus_root(window, cx);
            view.step_shown(window, cx);
            crate::platform::native_window(window)
        })
        .ok()
        .flatten();
    #[cfg(target_os = "macos")]
    super::bring_to_front(handle.into(), cx);
    cx.spawn(async move |cx| {
        if let Some(native) = &native {
            crate::platform::show_native(native);
        }
        handle
            .update(cx, |view, window, cx| {
                view.theme = Theme::for_window(window, cx, true);
                cx.notify();
                window.refresh();
            })
            .ok();
    })
    .detach();
}

/// The onboarding window's proportions: 58% of the display's width within
/// 860 to 1080 points, 0.72 of that tall within 690 to 780.
#[cfg(not(test))]
fn window_size(cx: &App) -> (f32, f32) {
    let Some(display) = cx.primary_display() else {
        return (SETUP_WIDTH, SETUP_HEIGHT);
    };
    let screen = display.bounds().size;
    let (screen_w, screen_h) = (f32::from(screen.width), f32::from(screen.height));
    let width = (screen_w * 0.58)
        .clamp(SETUP_WIDTH, 1080.)
        .min((screen_w - 32.).max(1.));
    let height = (width * 0.72)
        .clamp(SETUP_HEIGHT, 780.)
        .min((screen_h - 32.).max(1.));
    (width, height)
}

pub fn close(cx: &mut App) {
    if let Some(handle) = MeetingWindows::get(cx).setup.take() {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
}

/// Where a permission request stands, beyond what the OS reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ask {
    Idle,
    /// The macOS prompt is up and the request is blocked on it.
    Waiting,
    /// The request came back without an answer (the prompt timed out or
    /// never showed).
    NoAnswer,
    /// System Settings was opened for it; the poll picks up the change.
    InSettings,
}

pub struct SetupWindow {
    pub(crate) theme: Theme,
    pub(crate) step: Step,
    pub(crate) settings: MeetingSettings,
    pub(crate) mic: Access,
    pub(crate) audio: Access,
    pub(crate) calendar: Access,
    pub(crate) asks: [Ask; Perm::ALL.len()],
    pub(crate) calendar_requesting: bool,
    pub(crate) cloud: CloudState,
    pub(crate) local_setup: bool,
    local_details: bool,
    pub(crate) url_input: Entity<ui::TextInputState>,
    pub(crate) url_draft: String,
    pub(crate) add_error: Option<CalendarError>,
    pub(crate) link_form: LinkForm,
    pub(crate) pickers: Pickers,
    recording: Option<StartSource>,
    #[cfg(test)]
    confirmed: Option<flume::Sender<StartSource>>,
    skip_audio: bool,
    finishing: bool,
    pub(crate) visible_override: Option<bool>,
    pub(crate) poll: Option<Task<()>>,
    pub(crate) download_tick: Option<Task<()>>,
    pub(crate) step_at: Instant,
    pub(crate) step_revision: usize,
    pub(crate) direction: f32,
    pub(crate) active: bool,
    pub(crate) keyboard: bool,
    recheck: Option<Task<()>>,
    request: Option<Task<()>>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

pub(crate) fn surface_visible(window: &Window) -> bool {
    #[cfg(test)]
    {
        let _ = window;
        false
    }
    #[cfg(all(target_os = "macos", not(test)))]
    {
        crate::platform::window_is_visible(window)
    }
    #[cfg(all(not(target_os = "macos"), not(test)))]
    {
        window.is_window_active()
    }
}

impl SetupWindow {
    pub fn new(
        step: Option<Step>,
        recording: Option<StartSource>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        #[cfg(not(test))]
        crate::theme::bind_window(window, cx);
        window.on_window_should_close(cx, |_window, cx| {
            cx.defer(|cx| {
                MeetingWindows::get(cx).setup = None;
                // Back to the notes window when setup came from it.
                if MeetingWindows::get(cx).documents.is_some() {
                    super::documents::open(None, cx);
                }
            });
            true
        });
        let meetings = Meetings::global(cx);
        let settings = meetings.read(cx).settings().clone();
        let cloud = shared::cloud_state(meetings.read(cx));
        let url_input = cx.new(|cx| ui::TextInputState::single_line(window, cx));
        let mut subscriptions = vec![
            cx.subscribe_in(
                &url_input,
                window,
                |this, input, event, window, cx| match event {
                    ui::TextInputEvent::Changed => {
                        this.url_draft = input.read(cx).text().to_string();
                        this.add_error = None;
                        cx.notify();
                    }
                    ui::TextInputEvent::Confirmed => this.add_link(window, cx),
                    ui::TextInputEvent::Cancelled => this.close_link(window, cx),
                    _ => {}
                },
            ),
            cx.subscribe(&meetings, |this, meetings, event, cx| match event {
                MeetingEvent::SettingsChanged => {
                    let settings = meetings.read(cx).settings();
                    if settings.transcription.engine != this.settings.transcription.engine {
                        this.local_setup = settings.transcription.engine == Engine::Local;
                    }
                    this.settings = settings.clone();
                    cx.notify();
                }
                MeetingEvent::CalendarChanged => {
                    this.pickers.reconcile(meetings.read(cx).calendar_sources());
                    cx.notify();
                }
                _ => {}
            }),
            cx.observe(&meetings, |this, meetings, cx| {
                let cloud = shared::cloud_state(meetings.read(cx));
                if cloud != this.cloud {
                    this.cloud = cloud;
                    cx.notify();
                }
            }),
            cx.observe(
                &crate::media_access::MediaAccess::global(cx),
                |this, _, cx| {
                    this.mic = shared::microphone_access(cx);
                    this.reconcile_requests();
                    cx.notify();
                },
            ),
            cx.observe(&crate::sign_in::SignIn::global(cx), |_, _, cx| cx.notify()),
            cx.subscribe(&crate::sign_in::SignIn::global(cx), |this, _, event, cx| {
                use crate::sign_in::{SignInEvent, SignInOutcome};
                match event {
                    SignInEvent::Finished {
                        outcome: SignInOutcome::SignedIn,
                        ..
                    } => {
                        this.cloud = CloudState::Checking;
                    }
                    SignInEvent::AccountRefreshed => {
                        shared::retry_capabilities(cx);
                        this.cloud = shared::cloud_state(Meetings::global(cx).read(cx));
                    }
                    SignInEvent::Finished { .. } => return,
                }
                cx.notify();
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.active = window.is_window_active();
                if this.active {
                    this.recheck(window, cx);
                    this.step_shown(window, cx);
                } else if !this.visible(window) {
                    this.poll = None;
                    this.download_tick = None;
                }
                cx.notify();
            }),
        ];
        subscriptions.push(crate::ui::keyboard_nav::install(window, cx, |_, _| false));
        subscriptions.shrink_to_fit();
        let mic = shared::microphone_access(cx);
        let explicit = step.is_some();
        let mut step = step.unwrap_or_else(|| resume_step(&settings, saved_step()));
        if step == Step::Calendar && (recording.is_some() || (!explicit && !mic.ready())) {
            step = Step::Permissions;
        }
        let local_setup = settings.transcription.engine == Engine::Local
            && (settings.setup_completed
                || matches!(
                    shared::notes_model(&settings).state,
                    shared::ModelState::Downloading(_) | shared::ModelState::Failed
                ));
        let (audio, calendar) = permissions::sweep();
        #[cfg(not(test))]
        let theme = Theme::for_window(window, cx, true);
        #[cfg(test)]
        let theme = Theme::light();
        let now = Instant::now();
        Self {
            theme,
            step,
            mic,
            audio,
            calendar,
            settings,
            asks: [Ask::Idle; Perm::ALL.len()],
            calendar_requesting: false,
            cloud,
            local_setup,
            local_details: false,
            url_input,
            url_draft: String::new(),
            add_error: None,
            link_form: LinkForm::Closed,
            pickers: Pickers::default(),
            recording,
            #[cfg(test)]
            confirmed: None,
            skip_audio: false,
            finishing: false,
            visible_override: None,
            poll: None,
            download_tick: None,
            step_at: now,
            step_revision: 0,
            direction: 1.,
            active: window.is_window_active(),
            keyboard: false,
            recheck: None,
            request: None,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn visible(&self, window: &Window) -> bool {
        self.visible_override
            .unwrap_or_else(|| surface_visible(window))
    }

    /// Doodles boil and entrances play only while the window is in front and
    /// the person has not asked for reduced motion.
    pub(crate) fn still(&self, cx: &App) -> bool {
        !self.active || cx.reduce_motion()
    }

    pub fn focus_root(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    pub(crate) fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn step_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        shared::ensure_capabilities(cx);
        crate::media_access::MediaAccess::refresh_global(cx);
        self.mic = shared::microphone_access(cx);
        self.reconcile_requests();
        if self.step == Step::Transcription {
            crate::transcription::refresh_downloaded_models();
        }
        if self.step == Step::Calendar {
            shared::sync_unsynced_calendars(cx);
        }
        self.arm_poll(window, cx);
        self.arm_download_tick(window, cx);
    }

    /// One sweep right away, for coming back from System Settings or the
    /// macOS prompt: the poll would otherwise take up to a second.
    pub(crate) fn recheck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::media_access::MediaAccess::refresh_global(cx);
        self.recheck = Some(cx.spawn_in(window, async move |this, cx| {
            let sweep = cx
                .background_executor()
                .spawn(async { permissions::sweep() })
                .await;
            this.update(cx, |this, cx| {
                this.recheck = None;
                this.apply_sweep(sweep, cx);
            })
            .ok();
        }));
    }

    fn apply_sweep(&mut self, (audio, calendar): (Access, Access), cx: &mut Context<Self>) {
        let mic = shared::microphone_access(cx);
        if (audio, calendar, mic) != (self.audio, self.calendar, self.mic) {
            self.audio = audio;
            self.calendar = calendar;
            self.mic = mic;
            self.reconcile_requests();
            cx.notify();
        }
    }

    pub(crate) fn update_settings(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut MeetingSettings),
    ) {
        let meetings = Meetings::global(cx);
        meetings.update(cx, |m, cx| m.update_settings(change, cx));
        self.settings = meetings.read(cx).settings().clone();
        cx.notify();
    }

    fn choose_local(&mut self, cx: &mut Context<Self>) {
        self.local_details = false;
        self.local_setup = true;
        self.update_settings(cx, |s| s.transcription.engine = Engine::Local);
    }

    fn set_request(
        &mut self,
        step: Option<Step>,
        recording: Option<StartSource>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.finishing || (step.is_none() && recording.is_none() && self.recording.is_none()) {
            return;
        }
        if self.recording != recording {
            self.step_revision += 1;
        }
        self.recording = recording;
        self.skip_audio = false;
        let mut target = step.unwrap_or(self.step);
        if self.recording.is_some() && target == Step::Calendar {
            target = Step::Permissions;
        }
        self.go_to(target, window, cx);
        self.focus_root(window, cx);
        cx.notify();
    }

    fn steps(&self) -> &'static [Step] {
        if self.recording.is_some() {
            &[Step::Transcription, Step::Permissions]
        } else if self.skip_audio || (self.step == Step::Transcription && self.audio_ready()) {
            &[Step::Transcription, Step::Calendar]
        } else {
            &Step::ALL
        }
    }

    fn audio_ready(&self) -> bool {
        self.mic.ready() && (self.audio.ready() || self.audio == Access::Unsupported)
    }

    fn confirming_recording(&self) -> bool {
        self.recording.is_some() && self.step == Step::Permissions
    }

    fn previewing_local(&self) -> bool {
        self.step == Step::Transcription && self.local_details && !self.local_setup
    }

    fn skipping_transcription(&self, local_model: Option<&shared::NotesModel>) -> bool {
        self.step == Step::Transcription
            && if self.local_setup {
                !local_model.map_or_else(
                    || shared::notes_model(&self.settings).ready_or_downloading(),
                    shared::NotesModel::ready_or_downloading,
                )
            } else {
                !self.cloud.selectable() || self.settings.transcription.engine != Engine::Cloud
            }
    }

    fn selecting_calendars(&self, cx: &App) -> bool {
        self.step == Step::Calendar
            && Meetings::global(cx)
                .read(cx)
                .calendar_sources()
                .iter()
                .any(|source| source.needs_calendar_selection())
    }

    pub fn can_continue(&self) -> bool {
        !self.finishing
            && !self.previewing_local()
            && (self.step != Step::Permissions
                || (self.mic.ready() && !self.asks.contains(&Ask::Waiting)))
    }

    pub fn go_to(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        if self.step == step {
            return;
        }
        if self.step == Step::Calendar && self.link_form != LinkForm::Closed {
            self.close_link(window, cx);
        }
        self.direction = if step > self.step { 1. } else { -1. };
        self.step = step;
        self.local_details = false;
        self.step_at = Instant::now();
        self.step_revision += 1;
        self.poll = None;
        self.request = None;
        self.calendar_requesting = false;
        for ask in &mut self.asks {
            if *ask == Ask::Waiting {
                *ask = Ask::Idle;
            }
        }
        save_step(step);
        self.focus_root(window, cx);
        self.step_shown(window, cx);
        cx.notify();
    }

    fn accepts_transcription_action(&self, revision: usize) -> bool {
        self.step == Step::Transcription && revision == self.step_revision && !self.finishing
    }

    fn accepts_advance(&self, revision: usize, clicks: usize) -> bool {
        revision == self.step_revision && (!self.confirming_recording() || clicks == 1)
    }

    pub fn next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_continue() {
            return;
        }
        match self.step {
            Step::Transcription => {
                self.skip_audio = self.recording.is_none() && self.audio_ready();
                self.go_to(self.steps()[1], window, cx);
            }
            Step::Permissions if self.recording.is_none() => self.go_to(Step::Calendar, window, cx),
            Step::Calendar if !self.settings.setup_completed && !self.mic.ready() => {
                self.skip_audio = false;
                self.go_to(Step::Permissions, window, cx);
            }
            Step::Permissions | Step::Calendar => self.finish(cx),
        }
    }

    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = match self.step {
            Step::Transcription => return,
            Step::Calendar if !self.skip_audio => Step::Permissions,
            _ => Step::Transcription,
        };
        self.skip_audio = false;
        self.go_to(target, window, cx);
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        if !self.can_continue() || (self.recording.is_some() && !self.confirming_recording()) {
            return;
        }
        self.finishing = true;
        self.update_settings(cx, |s| {
            if !s.setup_completed {
                s.enabled = true;
            }
            s.setup_completed = true;
        });
        clear_saved_step();
        self.poll = None;
        self.download_tick = None;
        let recording = self.recording.take();
        #[cfg(test)]
        let confirmed = self.confirmed.take();
        cx.defer(move |cx| {
            close(cx);
            if let Some(active) = super::live::active(cx) {
                super::documents::open(Some(active.doc_id), cx);
            } else if let Some(source) = recording {
                #[cfg(test)]
                if let Some(confirmed) = confirmed {
                    confirmed.send(source).unwrap();
                    return;
                }
                super::documents::start_listening(source, cx);
            } else {
                super::documents::open(None, cx);
            }
        });
    }

    pub(crate) fn on_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let close_chord = if cfg!(target_os = "macos") {
            key.modifiers.platform
        } else {
            key.modifiers.control
        };
        if close_chord && key.key == "w" {
            cx.stop_propagation();
            cx.defer(close);
            return;
        }
        if key.modifiers.platform || key.modifiers.control || key.modifiers.alt {
            return;
        }
        if ui::text_input_has_focus(window, cx)
            || (key.key == "enter"
                && !self.focus.is_focused(window)
                && window.focused(cx).is_some())
        {
            return;
        }
        match key.key.as_str() {
            "left" | "escape" if self.local_details => {
                self.local_details = false;
                self.focus_root(window, cx);
                cx.notify();
            }
            "enter" | "right"
                if !self.confirming_recording()
                    && !self.skipping_transcription(None)
                    && !self.selecting_calendars(cx) =>
            {
                self.next(window, cx)
            }
            "left" => self.back(window, cx),
            "escape" => cx.defer(close),
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(crate) fn arm_poll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.step != Step::Permissions || self.poll.is_some() || !self.visible(window) {
            return;
        }
        tracing::debug!("meeting setup permission poll started");
        self.poll = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let sweep = cx
                    .background_executor()
                    .spawn(async { permissions::sweep() })
                    .await;
                let keep = this
                    .update_in(cx, |this, window, cx| {
                        let visible = this.step == Step::Permissions && this.visible(window);
                        if !visible {
                            this.poll = None;
                            tracing::debug!("meeting setup permission poll stopped");
                            return false;
                        }
                        tracing::debug!("meeting setup permission poll tick");
                        crate::media_access::MediaAccess::refresh_global(cx);
                        this.apply_sweep(sweep, cx);
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    return;
                }
                cx.background_executor()
                    .timer(shared::PERMISSION_POLL)
                    .await;
            }
        }));
    }

    pub(crate) fn arm_download_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.step != Step::Transcription
            || self.download_tick.is_some()
            || !shared::download_running()
        {
            return;
        }
        self.download_tick = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(shared::DOWNLOAD_REPAINT)
                    .await;
                let keep = this
                    .update_in(cx, |this, window, cx| {
                        cx.notify();
                        let keep = this.step == Step::Transcription
                            && this.visible(window)
                            && shared::download_running();
                        if !keep {
                            this.download_tick = None;
                        }
                        keep
                    })
                    .unwrap_or(false);
                if !keep {
                    return;
                }
            }
        }));
    }

    pub(crate) fn request_microphone(&mut self, cx: &mut Context<Self>) {
        if self.mic == Access::Denied {
            self.asks[Perm::Microphone.index()] = Ask::InSettings;
        }
        crate::media_access::MediaAccess::global(cx)
            .update(cx, |m, cx| m.request(OSPermission::Microphone, cx));
        cx.notify();
    }

    /// The system audio request blocks until the person answers the macOS
    /// prompt (or it gives up after about 90 seconds), so it runs on the
    /// background executor and the card says where to look meanwhile.
    pub(crate) fn request_audio(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let slot = Perm::Audio.index();
        match self.audio {
            Access::Denied => {
                self.asks[slot] = Ask::InSettings;
                shared::open_audio_settings();
            }
            Access::NotDetermined if self.asks[slot] != Ask::Waiting => {
                self.asks[slot] = Ask::Waiting;
                self.request = Some(cx.spawn_in(window, async move |this, cx| {
                    let audio = cx
                        .background_executor()
                        .spawn(async {
                            #[cfg(target_os = "macos")]
                            cap_meeting_platform::request_audio_capture_permission();
                            shared::audio_access()
                        })
                        .await;
                    this.update(cx, |this, cx| {
                        this.audio_answered(audio, cx);
                    })
                    .ok();
                }));
            }
            _ => {}
        }
        cx.notify();
    }

    pub(crate) fn audio_answered(&mut self, audio: Access, cx: &mut Context<Self>) {
        let slot = Perm::Audio.index();
        self.request = None;
        self.audio = audio;
        self.asks[slot] = match audio {
            Access::NotDetermined => Ask::NoAnswer,
            _ => Ask::Idle,
        };
        cx.notify();
    }

    pub(crate) fn open_audio_settings(&mut self, cx: &mut Context<Self>) {
        self.asks[Perm::Audio.index()] = Ask::InSettings;
        shared::open_audio_settings();
        cx.notify();
    }

    pub(crate) fn connect_system(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.calendar {
            Access::Granted => self.add_system(cx),
            Access::NotDetermined if !self.calendar_requesting => {
                self.calendar_requesting = true;
                let (tx, rx) = flume::bounded::<bool>(1);
                cap_meeting_platform::request_calendar_access(move |granted| {
                    let _ = tx.send(granted);
                });
                self.request = Some(cx.spawn_in(window, async move |this, cx| {
                    let granted = rx.recv_async().await.unwrap_or(false);
                    this.update(cx, |this, cx| {
                        this.calendar_requesting = false;
                        this.calendar = if granted {
                            Access::Granted
                        } else {
                            Access::Denied
                        };
                        if granted {
                            this.add_system(cx);
                        }
                        cx.notify();
                    })
                    .ok();
                }));
                cx.notify();
            }
            Access::Denied => shared::open_calendar_settings(),
            _ => {}
        }
    }

    fn add_system(&mut self, cx: &mut Context<Self>) {
        let result = Meetings::global(cx).update(cx, |m, cx| m.add_system_calendar(cx));
        match result {
            Ok(_) | Err(CalendarError::Duplicate) => self.add_error = None,
            Err(error) => self.add_error = Some(error),
        }
        cx.notify();
    }

    fn close_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.link_form = LinkForm::Closed;
        self.add_error = None;
        self.url_draft.clear();
        self.url_input.update(cx, |input, cx| {
            input.set_text("", cx);
            input.clear_history();
        });
        self.focus_root(window, cx);
        cx.notify();
    }

    fn toggle_link(&mut self, form: LinkForm, window: &mut Window, cx: &mut Context<Self>) {
        if self.link_form == form {
            self.close_link(window, cx);
            return;
        }
        if self.link_form != LinkForm::Closed {
            self.close_link(window, cx);
        }
        self.link_form = form;
        self.add_error = None;
        self.url_input
            .update(cx, |i, cx| i.focus_and_select_all(window, cx));
        cx.notify();
    }

    pub(crate) fn add_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.url_draft.trim().to_string();
        if url.is_empty() {
            return;
        }
        let result = Meetings::global(cx).update(cx, |m, cx| m.add_calendar_feed(&url, None, cx));
        match result {
            Ok(_) => self.close_link(window, cx),
            Err(error) => {
                self.add_error = Some(error);
                cx.notify();
            }
        }
    }

    pub(crate) fn download(&mut self, model: &str, window: &mut Window, cx: &mut Context<Self>) {
        shared::start_download(model, cx);
        self.choose_local(cx);
        self.arm_download_tick(window, cx);
        cx.notify();
    }
}
