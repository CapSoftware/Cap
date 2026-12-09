use super::*;
use cap_recording::feeds::microphone::MicrophoneFeed;

mod capture;

pub(super) struct Voiceover {
    start: f64,
    previous_speed: cap_editor::PreviewSpeed,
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

fn microphone_busy(cx: &gpui::App) -> bool {
    crate::session::RecordingSession::recording_in_flight(cx)
        || crate::meetings::Meetings::holds_microphone(cx)
}

impl EditorWindow {
    pub(crate) fn voiceover_open(&self) -> bool {
        self.voiceover.is_some()
    }

    pub(super) fn voiceover_busy_reason(&self) -> Option<&'static str> {
        self.voiceover.as_ref()?.signal.as_ref()?;
        Some(tr::editor::voiceover::finish_before_closing())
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
        if self.total_duration() - self.playhead < edits::MIN_AUDIO_SEGMENT_DURATION
            || self.project.timeline.as_ref().map_or_else(
                || self.clip_display_durations.is_empty(),
                |timeline| timeline.segments.is_empty(),
            )
        {
            self.show_notice(tr::editor::voiceover::earlier(), window, cx);
            return;
        }
        self.cancel_quick_tool(cx);
        self.stop_playback(cx);
        self.timeline_hover_leave(window, cx);
        self.focus_root(window, cx);
        let request = Rc::new(());
        self.voiceover = Some(Voiceover {
            start: self.playhead,
            previous_speed: self.preview_speed,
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
        let remaining = self.total_duration() - start;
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
                    let take = capture::record(&project, mic.as_deref(), remaining, &worker);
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
                            if !started {
                                this.cancel_voiceover(cx);
                                this.show_notice(tr::editor::voiceover::busy(), window, cx);
                                return false;
                            }
                            this.stop_playback(cx);
                        }
                        match result.try_recv() {
                            Ok(Ok(take)) => {
                                this.finish_voiceover(take, window, cx);
                                return false;
                            }
                            Ok(Err(error)) => {
                                tracing::warn!(%error, "Could not record voiceover");
                                this.cancel_voiceover(cx);
                                this.show_notice(tr::editor::voiceover::failed(), window, cx);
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
                            this.start_playback(start, cx);
                            cx.notify();
                        }
                        if let Some(panel) = &mut this.voiceover {
                            let peak = signal.peak.swap(0, Ordering::Relaxed) as f32 / 32768.;
                            panel.level = peak.sqrt().max(panel.level * 0.75);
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

    pub(super) fn voiceover_frame(&self, cx: &mut Context<Self>) {
        if let Some(signal) = self
            .voiceover
            .as_ref()
            .and_then(|panel| panel.signal.as_ref())
            && signal.ready.load(Ordering::Acquire)
            && !signal.stop.load(Ordering::Acquire)
            && !signal.writing.swap(true, Ordering::AcqRel)
        {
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
            self.preview_speed = panel.previous_speed;
            if let Some(instance) = &self.instance {
                instance.set_preview_speed(self.preview_speed);
            }
        }
    }

    fn close_voiceover(&mut self, cx: &mut Context<Self>) -> Option<f64> {
        let start = self.voiceover.as_ref()?.start;
        if self.playing {
            self.stop_playback(cx);
        }
        self.reset_voiceover();
        cx.notify();
        Some(start)
    }

    fn cancel_voiceover(&mut self, cx: &mut Context<Self>) {
        if let Some(start) = self.close_voiceover(cx) {
            self.seek_to_time(start, cx);
        }
    }

    fn finish_voiceover(
        &mut self,
        take: capture::Take,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(start) = self.close_voiceover(cx) else {
            return;
        };
        if !edits::ensure_timeline(&mut self.project, &self.clip_display_durations) {
            self.show_notice(tr::editor::voiceover::failed(), window, cx);
            return;
        }
        let Some(timeline) = &self.project.timeline else {
            return;
        };
        let duration = take.duration.min(self.total_duration() - start);
        let end = start + duration.max(edits::MIN_AUDIO_SEGMENT_DURATION);
        if end > self.total_duration() + f64::EPSILON {
            self.show_notice(tr::editor::voiceover::earlier(), window, cx);
            return;
        }
        let lane = edits::free_lane(&timeline.audio_segments, start, end);
        let Some(filename) = take.file.path().file_name().and_then(|name| name.to_str()) else {
            self.show_notice(tr::editor::voiceover::failed(), window, cx);
            return;
        };
        let path = format!("assets/audio/{filename}");
        if let Err(error) = take.file.keep() {
            tracing::error!(%error, "Could not save voiceover");
            self.show_notice(tr::editor::voiceover::failed(), window, cx);
            return;
        }
        self.commit_audio_import(
            lane,
            start,
            ImportedAudio {
                path,
                name: tr::editor::voiceover::title().to_owned(),
                duration,
            },
            window,
            cx,
        );
        self.seek_to_time(start, cx);
        if take.interrupted {
            self.show_notice(tr::editor::voiceover::interrupted(), window, cx);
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
            "escape" => self.cancel_voiceover(cx),
            "space" | "enter" if self.playing => self.stop_playback(cx),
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
        let elapsed = panel
            .signal
            .as_ref()
            .filter(|signal| signal.writing.load(Ordering::Acquire))
            .map(|signal| signal.elapsed_ms.load(Ordering::Relaxed));
        let recording = elapsed.is_some();
        let title = if let Some(ms) = elapsed {
            timeline::format_time(f64::from(ms) / 1000.)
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
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_voiceover(cx))),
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
                        .label(if busy {
                            tr::editor::voiceover::stop()
                        } else {
                            tr::editor::clips::record()
                        })
                        .exposed()
                        .disabled(panel.input_request.is_some() || (busy && !recording))
                        .radius(px(8.))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.playing {
                                this.stop_playback(cx);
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
                        this.cancel_voiceover(cx);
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
    }

    #[test]
    fn closing_the_panel_cancels_a_pending_microphone_start() {
        let signal = Arc::new(capture::Signal::default());
        let panel = Voiceover {
            start: 2.,
            previous_speed: cap_editor::PreviewSpeed::NORMAL,
            inputs: vec!["Desk mic".into()],
            input_request: None,
            selected: None,
            menu: None,
            signal: Some(signal.clone()),
            level: 0.,
        };
        drop(panel);
        assert!(signal.stop.load(Ordering::Acquire));
        assert!(!signal.writing.load(Ordering::Acquire));
    }

    #[test]
    fn silent_playback_is_scoped_to_the_voiceover() {
        let (handle, driver, _) = transport();
        handle.play_from_with_audio(120, false);
        assert!(!driver.desired.lock().unwrap().audio_enabled);
        handle.pause();
        handle.play_from(120);
        assert!(driver.desired.lock().unwrap().audio_enabled);
    }
}
