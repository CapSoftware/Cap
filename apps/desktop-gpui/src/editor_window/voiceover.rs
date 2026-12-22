use super::*;
use cap_recording::feeds::microphone::MicrophoneFeed;

mod capture;
mod take_file;

pub(super) struct Voiceover {
    start: f64,
    capture_start: Option<f64>,
    lane: u32,
    play_audio: bool,
    previous_speed: cap_editor::PreviewSpeed,
    previous_view: Transform,
    previous_scroll: Point<Pixels>,
    inputs: Vec<String>,
    input_request: Option<Rc<()>>,
    selected: Option<String>,
    menu: Option<ui::MenuState>,
    signal: Option<Arc<capture::Signal>>,
    level: f32,
}

impl Drop for Voiceover {
    fn drop(&mut self) {
        if let Some(signal) = &self.signal {
            signal.stop.store(true, Ordering::Release);
        }
    }
}

impl Voiceover {
    fn saving(&self) -> bool {
        self.signal
            .as_ref()
            .is_some_and(|signal| signal.stop.load(Ordering::Acquire))
    }

    fn request_discard(&self) -> bool {
        if self.saving() {
            return false;
        }
        if let Some(signal) = &self.signal {
            signal.discard.store(true, Ordering::Release);
        }
        true
    }

    fn begin_capture(&mut self, at: f64) -> bool {
        let Some(signal) = &self.signal else {
            return false;
        };
        if self.capture_start.is_some()
            || !signal.ready.load(Ordering::Acquire)
            || signal.stop.load(Ordering::Acquire)
        {
            return false;
        }
        self.capture_start = Some(at.max(self.start));
        signal.writing.store(true, Ordering::Release);
        true
    }

    fn recorded_position(&self) -> Option<(f64, u32)> {
        Some((self.capture_start?, self.lane))
    }

    fn elapsed(&self) -> Option<f64> {
        self.capture_start?;
        let signal = self.signal.as_ref()?;
        Some(f64::from(signal.elapsed_ms.load(Ordering::Relaxed)) / 1000.)
    }

    fn range(&self) -> Option<(f64, f64, u32, f32)> {
        let (start, lane) = self.recorded_position()?;
        Some((start, start + self.elapsed()?, lane, self.level))
    }

    fn inputs(&self) -> Vec<ui::MenuItem> {
        std::iter::once(ui::MenuItem::new(
            tr::editor::voiceover::system_default(),
            self.selected.is_none(),
        ))
        .chain(
            self.inputs
                .iter()
                .map(|name| ui::MenuItem::new(name.clone(), self.selected.as_ref() == Some(name))),
        )
        .collect()
    }

    fn select(&mut self, index: usize) {
        self.selected = index
            .checked_sub(1)
            .and_then(|i| self.inputs.get(i))
            .cloned();
        self.menu = None;
    }
}

fn voiceover_needs_transport(start: f64, duration: f64) -> bool {
    let fps = f64::from(EDITOR_PREVIEW_FPS);
    (start * fps).floor() + 1. < (duration * fps).ceil()
}

fn microphone_busy(cx: &gpui::App) -> bool {
    crate::session::RecordingSession::recording_in_flight(cx)
        || crate::meetings::Meetings::holds_microphone(cx)
}

impl EditorWindow {
    pub(crate) fn voiceover_open(&self) -> bool {
        self.voiceover.is_some()
    }

    pub(crate) fn voiceover_capture_active(&self) -> bool {
        self.voiceover
            .as_ref()
            .is_some_and(|panel| panel.signal.is_some())
    }

    pub(crate) fn any_voiceover_recording() -> bool {
        capture::Signal::in_use()
    }

    pub(super) fn voiceover_playback_audio(&self) -> bool {
        self.voiceover.as_ref().is_none_or(|panel| panel.play_audio)
    }

    pub(crate) fn voiceover_range(&self) -> Option<(f64, f64, u32, f32)> {
        self.voiceover.as_ref()?.range()
    }

    pub(super) fn voiceover_busy_reason(&self) -> Option<&'static str> {
        let panel = self.voiceover.as_ref()?;
        panel.signal.as_ref()?;
        Some(if panel.saving() {
            tr::controls::stop::saving()
        } else {
            tr::editor::voiceover::finish_before_closing()
        })
    }

    pub(crate) fn open_voiceover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voiceover_open() || !self.visual_ready() || self.transport.is_none() {
            return;
        }
        if self.clips.is_importing()
            || self.audio_import_pending.is_some()
            || microphone_busy(cx)
            || capture::Signal::in_use()
        {
            self.show_notice(tr::editor::voiceover::busy(), window, cx);
            return;
        }
        if self.project.timeline.is_none() && self.clip_display_durations.is_empty() {
            self.show_notice(tr::editor::voiceover::failed(), window, cx);
            return;
        }
        self.cancel_quick_tool(cx);
        self.stop_playback(cx);
        self.timeline_hover_leave(window, cx);
        self.focus_root(window, cx);
        let request = Rc::new(());
        self.voiceover = Some(Voiceover {
            start: self.playhead,
            capture_start: None,
            lane: self.project.timeline.as_ref().map_or(0, |timeline| {
                edits::free_lane(&timeline.audio_segments, self.playhead, f64::INFINITY)
            }),
            play_audio: false,
            previous_speed: self.preview_speed,
            previous_view: self.view.transform,
            previous_scroll: self.timeline_scroll.offset(),
            inputs: Vec::new(),
            input_request: Some(request.clone()),
            selected: None,
            menu: None,
            signal: None,
            level: 0.,
        });
        cx.spawn(async move |this, cx| {
            let (inputs, preferred) = cx
                .background_executor()
                .spawn(async {
                    (
                        MicrophoneFeed::list_names(),
                        crate::store::RecordingInputSettings::load().microphone_name,
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(panel) = &mut this.voiceover
                    && panel
                        .input_request
                        .as_ref()
                        .is_some_and(|pending| Rc::ptr_eq(pending, &request))
                {
                    panel.input_request = None;
                    panel.selected = preferred.filter(|name| inputs.contains(name));
                    panel.inputs = inputs;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn record_voiceover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.voiceover else {
            return;
        };
        if panel.signal.is_some() || panel.input_request.is_some() {
            return;
        }
        if microphone_busy(cx) {
            self.show_notice(tr::editor::voiceover::busy(), window, cx);
            return;
        }
        let Some(signal) = capture::Signal::try_claim() else {
            self.show_notice(tr::editor::voiceover::busy(), window, cx);
            return;
        };
        panel.signal = Some(signal.clone());
        panel.menu = None;
        let mic = panel.selected.clone();
        let start = panel.start;
        let project = self.project_path.clone();
        self.focus_root(window, cx);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            #[cfg(target_os = "macos")]
            if crate::permissions::ensure_capture_media_permission(
                crate::permissions::OSPermission::Microphone,
            )
            .await
            .is_err()
            {
                this.update_in(cx, |this, window, cx| {
                    if this.current_voiceover(&signal) {
                        this.cancel_voiceover(cx);
                        this.show_notice(tr::editor::voiceover::permission(), window, cx);
                    }
                })
                .ok();
                return;
            }
            if signal.stop.load(Ordering::Acquire) {
                return;
            }
            let (send, result) = flume::bounded(1);
            let worker = signal.clone();
            let spawned = std::thread::Builder::new()
                .name("cap-voiceover".into())
                .spawn(move || {
                    let take = capture::record(&project, mic.as_deref(), &worker);
                    let _ = send.send(take);
                });
            if let Err(error) = spawned {
                tracing::error!(%error, "Could not start voiceover worker");
            }
            let mut started = false;
            loop {
                let keep = this
                    .update_in(cx, |this, window, cx| {
                        if !this.current_voiceover(&signal) {
                            return false;
                        }
                        if !this.project_ready() || this.export.is_some() {
                            this.cancel_voiceover(cx);
                            return false;
                        }
                        if microphone_busy(cx) && !signal.stop.load(Ordering::Acquire) {
                            if !signal.writing.load(Ordering::Acquire) {
                                this.cancel_voiceover(cx);
                                this.show_notice(tr::editor::voiceover::busy(), window, cx);
                                return false;
                            }
                            this.stop_voiceover(cx);
                        }
                        match result.try_recv() {
                            Ok(Ok(take)) => {
                                this.finish_voiceover(take, window, cx);
                                return false;
                            }
                            Ok(Err(error)) => {
                                tracing::warn!(%error, "Could not record voiceover");
                                this.cancel_voiceover(cx);
                                if let Ok(storage) = error.downcast::<capture::StorageError>() {
                                    if let Some(file) = storage.recovery {
                                        this.show_voiceover_recovery(file, window, cx);
                                    } else {
                                        this.show_notice(
                                            tr::editor::voiceover::storage_failed(),
                                            window,
                                            cx,
                                        );
                                    }
                                } else {
                                    this.show_notice(tr::editor::voiceover::failed(), window, cx);
                                }
                                return false;
                            }
                            Err(flume::TryRecvError::Disconnected) => {
                                this.cancel_voiceover(cx);
                                this.show_notice(tr::editor::voiceover::failed(), window, cx);
                                return false;
                            }
                            Err(flume::TryRecvError::Empty) => {}
                        }
                        if !started
                            && signal.ready.load(Ordering::Acquire)
                            && !signal.stop.load(Ordering::Acquire)
                        {
                            started = true;
                            this.preview_speed = cap_editor::PreviewSpeed::NORMAL;
                            if let Some(instance) = &this.instance {
                                instance.set_preview_speed(this.preview_speed);
                            }
                            if voiceover_needs_transport(start, this.total_duration()) {
                                this.start_playback(start, cx);
                            } else {
                                this.voiceover_frame(start, cx);
                            }
                            cx.notify();
                        }
                        if let Some(panel) = &mut this.voiceover {
                            let peak = signal.peak.swap(0, Ordering::Relaxed) as f32 / 32768.;
                            panel.level = peak.sqrt().max(panel.level * 0.75);
                        }
                        if let Some((_, end, lane, _)) = this.voiceover_range() {
                            this.update_voiceover_timeline(end, lane, cx);
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    signal.stop.store(true, Ordering::Release);
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
        })
        .detach();
    }

    fn current_voiceover(&self, signal: &Arc<capture::Signal>) -> bool {
        self.voiceover
            .as_ref()
            .and_then(|panel| panel.signal.as_ref())
            .is_some_and(|current| Arc::ptr_eq(signal, current))
    }

    pub(super) fn voiceover_frame(&mut self, at: f64, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.voiceover
            && panel.begin_capture(at)
        {
            cx.notify();
        }
    }

    pub(super) fn voiceover_transport_ended(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.voiceover_capture_active() {
            return false;
        }
        let captured = self.voiceover_range().map(|(_, end, _, _)| end);
        if !is_at_end(self.total, self.playhead.max(captured.unwrap_or(0.))) {
            if captured.is_some() {
                self.stop_voiceover(cx);
            } else {
                self.cancel_voiceover(cx);
            }
            self.show_notice(tr::editor::voiceover::playback_stopped(), window, cx);
            return true;
        }
        self.voiceover_frame(self.total, cx);
        self.play_until = None;
        self.playback_follow.reset();
        if let Some(transport) = &self.transport {
            transport.pause();
        }
        self.playing = false;
        self.view.playing = false;
        self.report_playback();
        cx.notify();
        true
    }

    fn stop_voiceover(&mut self, cx: &mut Context<Self>) {
        if self.playing {
            self.stop_playback(cx);
        } else {
            self.stop_voiceover_capture();
            cx.notify();
        }
    }

    pub(super) fn stop_voiceover_capture(&self) {
        if let Some(signal) = self
            .voiceover
            .as_ref()
            .and_then(|panel| panel.signal.as_ref())
        {
            signal.stop.store(true, Ordering::Release);
        }
    }

    pub(super) fn reset_voiceover(&mut self) {
        if let Some(panel) = self.voiceover.take() {
            self.view.transform = panel.previous_view;
            self.timeline_scroll.set_offset(panel.previous_scroll);
            self.preview_speed = panel.previous_speed;
            if let Some(instance) = &self.instance {
                instance.set_preview_speed(self.preview_speed);
            }
        }
    }

    fn close_voiceover(&mut self, cx: &mut Context<Self>) -> Option<(f64, u32)> {
        let panel = self.voiceover.as_ref()?;
        let rewind = panel.start;
        let position = panel.recorded_position();
        if self.playing {
            self.stop_playback(cx);
        }
        self.reset_voiceover();
        self.seek_to_time(rewind, cx);
        cx.notify();
        position
    }

    fn cancel_voiceover(&mut self, cx: &mut Context<Self>) {
        let _ = self.close_voiceover(cx);
    }

    fn discard_voiceover(&mut self, cx: &mut Context<Self>) {
        if self
            .voiceover
            .as_ref()
            .is_some_and(Voiceover::request_discard)
        {
            self.cancel_voiceover(cx);
        }
    }

    fn show_voiceover_recovery(
        &mut self,
        file: take_file::TakeFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !capture::recovery_file_exists(&file, &self.project_path) {
            self.show_notice(tr::editor::voiceover::storage_failed(), window, cx);
            return;
        }
        let path = file.path();
        let location = path.strip_prefix(&self.project_path).unwrap_or(path);
        let message = format!(
            "{}\n\n{}",
            tr::editor::voiceover::recovery(),
            location.display()
        );
        let title = tr::editor::voiceover::title();
        let show_file = tr::settings::feedback::diagnostic::show_file();
        let close = tr::common::close();
        #[cfg(target_os = "linux")]
        let response =
            crate::editor_modal::confirm_action(title, &message, show_file, close, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            #[cfg(target_os = "linux")]
            let confirmed = response.await;
            #[cfg(not(target_os = "linux"))]
            let confirmed =
                crate::platform::confirm_dialog(title, &message, show_file, close, false);
            if confirmed {
                this.update_in(cx, |this, window, cx| {
                    if capture::recovery_file_exists(&file, &this.project_path) {
                        crate::library::reveal_path(file.path(), cx);
                    } else {
                        this.show_notice(tr::editor::voiceover::storage_failed(), window, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn finish_voiceover(
        &mut self,
        take: capture::Take,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position = self.close_voiceover(cx);
        let mut saved = take.file;
        saved.retain();
        if !saved.belongs_to(&self.project_path) {
            self.show_notice(tr::editor::voiceover::storage_failed(), window, cx);
            return;
        }
        let Some((start, lane)) = position else {
            self.show_voiceover_recovery(saved, window, cx);
            return;
        };
        let Some(filename) = saved.path().file_name().and_then(|name| name.to_str()) else {
            self.show_voiceover_recovery(saved, window, cx);
            return;
        };
        if !edits::ensure_timeline(&mut self.project, &self.clip_display_durations) {
            self.show_voiceover_recovery(saved, window, cx);
            return;
        }
        let path = format!("assets/audio/{filename}");
        drop(saved);
        self.commit_audio_import(
            lane,
            start,
            ImportedAudio {
                path,
                name: tr::editor::voiceover::title().to_owned(),
                duration: take.duration,
            },
            window,
            cx,
        );
        match take.end {
            capture::TakeEnd::Storage => {
                self.show_notice(tr::editor::voiceover::storage_stopped(), window, cx)
            }
            capture::TakeEnd::Interrupted => {
                self.show_notice(tr::editor::voiceover::interrupted(), window, cx)
            }
            capture::TakeEnd::Stopped => {}
        }
    }

    pub(super) fn voiceover_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        if (key.key == "w" && (key.modifiers.platform || key.modifiers.control))
            || (key.key == "f4" && key.modifiers.alt)
        {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
        if event.is_held {
            return;
        }
        let Some(panel) = &mut self.voiceover else {
            return;
        };
        if let Some(menu) = &mut panel.menu {
            match menu.on_key(&key.key) {
                ui::MenuKey::Commit(index) => panel.select(index),
                ui::MenuKey::Dismiss => panel.menu = None,
                _ => {}
            }
            cx.notify();
            return;
        }
        match key.key.as_str() {
            "escape" => self.discard_voiceover(cx),
            "space" | "enter" if panel.elapsed().is_some() => self.stop_voiceover(cx),
            "enter" if panel.signal.is_none() => self.record_voiceover(window, cx),
            _ => {}
        }
    }

    pub(super) fn render_voiceover(
        &self,
        timeline_height: f32,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let panel = self.voiceover.as_ref()?;
        let theme = self.theme;
        let palette = theme.editor;
        let busy = panel.signal.is_some();
        let saving = panel.saving();
        let elapsed = panel.elapsed();
        let recording = elapsed.is_some();
        let title = if let Some(seconds) = elapsed {
            timeline::format_time(seconds)
        } else if busy {
            tr::editor::voiceover::starting().to_owned()
        } else {
            format!(
                "{}  ·  {}",
                tr::editor::voiceover::title(),
                timeline::format_time(panel.start)
            )
        };
        let card = div()
            .id("voiceover-card")
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(14.))
            .border_1()
            .border_color(palette.pop_line())
            .bg(palette.pop_bg())
            .shadow(palette.pop_shadow())
            .text_size(px(12.))
            .text_color(Hsla::from(palette.text_1))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        svg()
                            .path("icons/microphone.svg")
                            .size(px(16.))
                            .text_color(Hsla::from(if busy {
                                theme.red_11
                            } else {
                                palette.text_2
                            })),
                    )
                    .child(div().font_weight(FontWeight::MEDIUM).child(title))
                    .when(!busy, |row| {
                        row.child(
                            ui::EditorButton::plain(&theme, "voiceover-input")
                                .label(panel.selected.clone().unwrap_or_else(|| {
                                    tr::editor::voiceover::system_default().to_owned()
                                }))
                                .right_icon("icons/chevron-down.svg")
                                .right_icon_end(true)
                                .disabled(panel.input_request.is_some())
                                .pressed(panel.menu.is_some())
                                .width(px(174.))
                                .on_open(cx.listener(|this, bounds: &Bounds<Pixels>, _, cx| {
                                    if let Some(panel) = &mut this.voiceover {
                                        panel.menu =
                                            Some(ui::MenuState::anchored(*bounds, &panel.inputs()));
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .when(recording, |row| {
                        row.child(
                            div()
                                .w(px(82.))
                                .h(px(5.))
                                .rounded_full()
                                .bg(Hsla::from(palette.ctl_active))
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative(panel.level))
                                        .rounded_full()
                                        .bg(Hsla::from(theme.red_9)),
                                ),
                        )
                    })
                    .child(
                        ui::EditorButton::plain(&theme, "voiceover-cancel")
                            .label(if recording {
                                tr::editor::voiceover::discard()
                            } else {
                                tr::common::cancel()
                            })
                            .disabled(saving)
                            .on_click(cx.listener(|this, _, _, cx| this.discard_voiceover(cx))),
                    )
                    .child(
                        ui::Button::editor(
                            &theme,
                            "voiceover-action",
                            ui::ButtonVariant::Destructive,
                            ui::ButtonSize::Sm,
                        )
                        .icon(if busy {
                            "icons/stop-circle.svg"
                        } else {
                            "icons/record-fill.svg"
                        })
                        .label(if saving {
                            tr::controls::stop::saving()
                        } else if busy {
                            tr::editor::voiceover::stop()
                        } else {
                            tr::editor::clips::record()
                        })
                        .exposed()
                        .disabled(saving || panel.input_request.is_some() || (busy && !recording))
                        .radius(px(8.))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.voiceover_capture_active() {
                                this.stop_voiceover(cx);
                            } else {
                                this.record_voiceover(window, cx);
                            }
                        })),
                    ),
            )
            .when(!busy, |card| {
                card.child(
                    div()
                        .px(px(2.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(tr::editor::voiceover::play_audio())
                        .child(
                            ui::Toggle::plain(&theme, "voiceover-play-audio", panel.play_audio)
                                .label(tr::editor::voiceover::play_audio())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(panel) = &mut this.voiceover
                                        && panel.signal.is_none()
                                    {
                                        panel.play_audio = !panel.play_audio;
                                        cx.notify();
                                    }
                                })),
                        ),
                )
                .child(
                    div()
                        .px(px(2.))
                        .text_color(Hsla::from(palette.text_2))
                        .child(tr::editor::voiceover::hint()),
                )
            });
        let center = self
            .player_panel_bounds
            .get()
            .map(|bounds| bounds.origin.x + bounds.size.width * 0.5);
        let overlay = div()
            .id("voiceover-overlay")
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if !busy
                        && this
                            .voiceover
                            .as_ref()
                            .is_some_and(|panel| panel.menu.is_none())
                    {
                        this.discard_voiceover(cx);
                    }
                }),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(timeline_height + PLAYER_BAR_HEIGHT + 24.))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .when_some(center, |row, center| row.w((center * 2.).max(px(600.))))
                    .child(card),
            )
            .when_some(panel.menu.as_ref(), |overlay, menu| {
                overlay.child(
                    ui::Menu::editor(&theme, "voiceover-mic-menu", panel.inputs(), menu)
                        .min_width(px(200.))
                        .on_select(cx.listener(|this, index: &usize, _, cx| {
                            if let Some(panel) = &mut this.voiceover {
                                panel.select(*index);
                                cx.notify();
                            }
                        }))
                        .on_dismiss(cx.listener(|this, _, _, cx| {
                            if let Some(panel) = &mut this.voiceover {
                                panel.menu = None;
                                cx.notify();
                            }
                        })),
                )
            });
        Some(overlay.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voiceover_reuses_a_free_lane_and_never_overlaps_existing_audio() {
        let segments = [
            edits::default_audio_segment(0., 4., 0, "music.wav".into(), "Music".into(), None),
            edits::default_audio_segment(3., 8., 1, "first.wav".into(), "First".into(), None),
        ];
        assert_eq!(edits::free_lane(&segments, 1., 3.), 1);
        assert_eq!(edits::free_lane(&segments, 3., 5.), 2);
        assert_eq!(edits::free_lane(&segments, 4., 6.), 0);
        assert_eq!(edits::free_lane(&segments, 1., f64::INFINITY), 2);
        assert_eq!(edits::free_lane(&segments, 4., f64::INFINITY), 0);
    }

    #[test]
    fn recording_on_the_last_frame_or_after_video_needs_no_playback_tick() {
        assert!(voiceover_needs_transport(0., 1.));
        assert!(!voiceover_needs_transport(59. / 60., 1.));
        assert!(!voiceover_needs_transport(0.999, 1.));
        assert!(!voiceover_needs_transport(1., 1.));
        assert!(!voiceover_needs_transport(1.25, 1.));
    }

    fn pending_panel(signal: &Arc<capture::Signal>) -> Voiceover {
        Voiceover {
            start: 2.,
            capture_start: None,
            lane: 1,
            play_audio: false,
            previous_speed: cap_editor::PreviewSpeed::NORMAL,
            previous_view: Transform::default(),
            previous_scroll: Point::default(),
            inputs: vec!["Desk mic".into()],
            input_request: None,
            selected: None,
            menu: None,
            signal: Some(signal.clone()),
            level: 0.,
        }
    }

    #[test]
    fn live_range_uses_recorded_audio_time_and_preserves_the_reserved_lane() {
        let signal = Arc::new(capture::Signal::default());
        let mut panel = pending_panel(&signal);
        assert!(!panel.begin_capture(2.));
        assert!(panel.range().is_none());
        signal.ready.store(true, Ordering::Release);
        assert!(panel.range().is_none());
        assert!(panel.begin_capture(2.));
        assert_eq!(panel.range(), Some((2., 2., 1, 0.)));
        signal.elapsed_ms.store(3750, Ordering::Relaxed);
        assert_eq!(panel.range(), Some((2., 5.75, 1, 0.)));
    }

    #[test]
    fn delayed_first_frame_anchors_the_take_and_the_live_segment_once() {
        let signal = Arc::new(capture::Signal::default());
        let mut panel = pending_panel(&signal);
        signal.ready.store(true, Ordering::Release);
        assert_eq!(panel.recorded_position(), None);
        assert!(panel.begin_capture(frame_seconds(147)));
        assert!(signal.writing.load(Ordering::Acquire));
        signal.elapsed_ms.store(750, Ordering::Relaxed);
        assert!(!panel.begin_capture(3.2));
        assert_eq!(panel.range(), Some((2.45, 3.2, 1, 0.)));
        assert_eq!(panel.recorded_position(), Some((2.45, 1)));
        assert_eq!(panel.start, 2.);
    }

    #[test]
    fn delayed_narration_keeps_its_offset_after_undo_redo_and_reopen() {
        let root = tempfile::tempdir().unwrap();
        let mut project = ProjectConfiguration::default();
        assert!(edits::ensure_timeline(&mut project, &[3.]));
        let mut history = edits::ProjectHistory::new(project.clone());
        let signal = Arc::new(capture::Signal::default());
        let mut panel = pending_panel(&signal);
        signal.ready.store(true, Ordering::Release);
        assert!(panel.begin_capture(frame_seconds(147)));
        let (start, lane) = panel.recorded_position().unwrap();
        edits::insert_audio_segment(
            project.timeline.as_mut().unwrap(),
            edits::default_audio_segment(
                start,
                start + 0.75,
                lane,
                "assets/audio/voice.wav".into(),
                "Voice".into(),
                Some(0.75),
            ),
        );
        history.record(&project);
        let undone = history.undo().unwrap().timeline.as_ref().unwrap();
        assert!(undone.audio_segments.is_empty());
        history.redo().unwrap().write(root.path()).unwrap();
        let reopened = ProjectConfiguration::load(root.path()).unwrap();
        let timeline = reopened.timeline.unwrap();
        let segment = &timeline.audio_segments[0];
        assert_eq!((segment.start, segment.end, segment.track), (2.45, 3.2, 1));
        assert_eq!(timeline.duration(), 3.2);
    }

    #[test]
    fn recording_at_the_end_keeps_the_requested_position_and_ignores_late_ticks() {
        let signal = Arc::new(capture::Signal::default());
        let mut panel = pending_panel(&signal);
        signal.ready.store(true, Ordering::Release);
        panel.start = 2.125;
        assert!(panel.begin_capture(panel.start));
        assert!(!panel.begin_capture(3.));
        assert_eq!(panel.recorded_position(), Some((2.125, 1)));

        let stopped = Arc::new(capture::Signal::default());
        let mut cancelled = pending_panel(&stopped);
        stopped.ready.store(true, Ordering::Release);
        stopped.stop.store(true, Ordering::Release);
        assert!(!cancelled.begin_capture(2.5));
        assert!(!stopped.writing.load(Ordering::Acquire));
        assert!(cancelled.recorded_position().is_none());
    }

    #[test]
    fn discard_is_only_available_before_the_take_starts_saving() {
        let signal = Arc::new(capture::Signal::default());
        let mut panel = pending_panel(&signal);
        signal.ready.store(true, Ordering::Release);
        assert!(panel.begin_capture(2.));
        signal.stop.store(true, Ordering::Release);
        assert!(!panel.request_discard());
        assert!(!signal.discard.load(Ordering::Acquire));
        assert_eq!(panel.recorded_position(), Some((2., 1)));

        let active = Arc::new(capture::Signal::default());
        assert!(pending_panel(&active).request_discard());
        assert!(active.discard.load(Ordering::Acquire));
    }

    #[test]
    fn closing_the_panel_cancels_a_pending_microphone_start() {
        let signal = Arc::new(capture::Signal::default());
        let panel = pending_panel(&signal);
        drop(panel);
        assert!(signal.stop.load(Ordering::Acquire));
        assert!(!signal.writing.load(Ordering::Acquire));
    }

    #[gpui::test]
    fn stopping_a_voiceover_keeps_the_take_even_if_escape_arrives_before_the_file(
        cx: &mut gpui::TestAppContext,
    ) {
        let (editor, cx) = crate::editor_window::tests::clip_transitions::split_clip(cx);
        editor.update_in(cx, |editor, window, cx| {
            let signal = Arc::new(capture::Signal::default());
            signal.ready.store(true, Ordering::Release);
            let mut panel = pending_panel(&signal);
            panel.previous_view = editor.view.transform;
            editor.voiceover = Some(panel);
            editor.playing = true;
            editor.playhead_epoch_start = 120;
            editor.playhead_epoch_live = false;
            editor.playhead_changed(119, window, cx);
            editor.playhead_changed(120, window, cx);
            assert!(!signal.writing.load(Ordering::Acquire));
            editor.playhead_changed(147, window, cx);
            assert!(signal.writing.load(Ordering::Acquire));
            for key in ["space", "escape"] {
                editor.voiceover_key(
                    &gpui::KeyDownEvent {
                        keystroke: gpui::Keystroke::parse(key).unwrap(),
                        is_held: false,
                        prefer_character_input: false,
                    },
                    window,
                    cx,
                );
            }
            editor.discard_voiceover(cx);
            assert!(signal.stop.load(Ordering::Acquire));
            assert!(editor.current_voiceover(&signal));
            assert_eq!(
                editor.voiceover_busy_reason(),
                Some(tr::controls::stop::saving())
            );

            editor.open_export(window, cx);
            assert!(editor.export.is_none());
            let (send, packets) = flume::bounded(1);
            send.send(vec![1500; 60_000]).unwrap();
            drop(send);
            let take =
                capture::write_fixture(&editor.project_path, 48_000, &signal, &packets).unwrap();
            let path = take.file.path().to_owned();
            editor.finish_voiceover(take, window, cx);
            assert!(!editor.voiceover_open());
            assert_eq!(hound::WavReader::open(&path).unwrap().duration(), 60_000);
            let track = &editor.project.timeline.as_ref().unwrap().audio_segments[0];
            assert_eq!((track.start, track.end, track.track), (2.45, 3.7, 1));
            assert_eq!(editor.project_path.join(&track.path), path);
            editor.undo(window, cx);
            assert!(
                editor
                    .project
                    .timeline
                    .as_ref()
                    .unwrap()
                    .audio_segments
                    .is_empty()
            );
            editor.redo(window, cx);
            editor.flush_pending_saves(cx).unwrap();
            let reopened = ProjectConfiguration::load(&editor.project_path).unwrap();
            let track = &reopened.timeline.as_ref().unwrap().audio_segments[0];
            assert_eq!((track.start, track.end, track.track), (2.45, 3.7, 1));
            assert_eq!(editor.project_path.join(&track.path), path);
        });
    }

    #[test]
    fn playback_audio_is_optional_and_muting_is_scoped_to_the_voiceover() {
        let (handle, driver, _) = transport();
        let mut panel = pending_panel(&Arc::new(capture::Signal::default()));
        for play_audio in [false, true] {
            panel.play_audio = play_audio;
            handle.play_from_with_audio(120, panel.play_audio);
            assert_eq!(driver.desired.lock().unwrap().audio_enabled, play_audio);
            handle.pause();
            handle.play_from(120);
            assert!(driver.desired.lock().unwrap().audio_enabled);
        }
    }
}
