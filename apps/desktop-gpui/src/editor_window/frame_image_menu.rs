use gpui::{Bounds, Context, IntoElement, Pixels, Point, Window, prelude::FluentBuilder};

use super::{EditorWindow, OpenToolbarMenu, ToolbarMenu};
use crate::frame_image::{self, Action};
use crate::{i18n::tr, ui};

impl EditorWindow {
    pub(super) fn frame_image_available(&self) -> bool {
        self.project_ready()
            && !self.blank_start_shown()
            && !(self.is_audio_only() && !self.audio_visuals_enabled())
    }

    pub(super) fn frame_image_menu_items(&self) -> Vec<ui::MenuItem> {
        Action::available()
            .into_iter()
            .map(|action| ui::MenuItem::new(action.label(), false).keys(action.keys_hint()))
            .collect()
    }

    pub(super) fn render_frame_image_button(
        &self,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        ui::EditorButton::plain(&theme, "frame-image")
            .text(&theme)
            .left_icon("icons/image.svg")
            .when(!narrow, |button| {
                button.label(tr::editor::window::frame_image::button())
            })
            .tooltip(&theme, tr::editor::window::frame_image::tooltip())
            .disabled(!self.frame_image_available())
            .pressed(self.toolbar_menu.as_ref().is_some_and(|menu| {
                menu.kind == ToolbarMenu::FrameImage && menu.state.trigger_bounds.is_some()
            }))
            .on_open(cx.listener(|this, bounds: &Bounds<Pixels>, window, cx| {
                this.open_toolbar_menu(ToolbarMenu::FrameImage, *bounds, window, cx);
            }))
    }

    pub(super) fn open_frame_image_menu_at(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.frame_image_available() || self.crop.is_some() {
            return;
        }
        window.focus(&self.focus_handle_for_menu(), cx);
        self.add_track = None;
        let items = self.frame_image_menu_items();
        self.toolbar_menu = Some(OpenToolbarMenu {
            kind: ToolbarMenu::FrameImage,
            state: ui::MenuState::new(position, &items),
        });
        cx.notify();
    }

    pub(super) fn choose_frame_image_item(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(action) = Action::available().get(index).copied() {
            self.run_frame_image_action(action, window, cx);
        }
    }

    pub(super) fn run_frame_image_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.frame_image_available() {
            return;
        }
        let Some(running) = frame_image::Running::start() else {
            tracing::info!(?action, "frame to image already running");
            return;
        };
        if self.playing {
            self.stop_playback(cx);
        }
        self.close_presets_menu(cx);
        let time = self.playhead.max(0.0);
        let recording = self
            .summary()
            .map(|summary| summary.pretty_name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Cap Recording".into());
        let name = frame_image::capture_name(&recording, time);
        tracing::info!(?action, time, "frame to image");
        let render = frame_image::render(
            self.project_path.clone(),
            self.still_export_settings(),
            time,
            cx,
        );
        let copy = matches!(action, Action::Copy | Action::CopyText).then(frame_image::begin_copy);
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let text_guard = copy
            .filter(|_| action == Action::CopyText)
            .map(crate::text_capture::guard_frame_copy);
        if action == Action::CopyText {
            self.show_notice(tr::editor::window::frame_image::reading(), window, cx);
        }
        cx.spawn_in(window, async move |this, cx| {
            let notice = |message: String, cx: &mut gpui::AsyncWindowContext| {
                this.update_in(cx, |this, window, cx| this.show_notice(message, window, cx))
                    .ok();
            };
            let rendered = render.await;
            drop(running);
            let image = match rendered {
                Ok(image) => image,
                Err(error) => {
                    tracing::error!("frame to image failed to render: {error:#}");
                    notice(
                        tr::editor::window::frame_image::failed(format!("{error:#}")),
                        cx,
                    );
                    return;
                }
            };
            match action {
                Action::Copy => {
                    let Some(copy) = copy else { return };
                    let copied = match cx.update(|_, cx| frame_image::copy(image, copy, cx)) {
                        Ok(task) => task.await,
                        Err(_) => return,
                    };
                    match copied {
                        Ok(true) => notice(tr::editor::window::frame_image::copied().into(), cx),
                        Ok(false) => {}
                        Err(error) => {
                            tracing::error!("copying the frame failed: {error}");
                            notice(tr::editor::window::frame_image::failed(error), cx);
                        }
                    }
                }
                Action::Edit | Action::Pin => {
                    let saved = cx
                        .background_executor()
                        .spawn(async move {
                            frame_image::write_capture(
                                &crate::library::screenshots_dir(),
                                &name,
                                &image,
                            )
                        })
                        .await;
                    match saved {
                        Ok(png) => {
                            tracing::info!(path = %png.display(), ?action, "frame saved as a capture");
                            this.update_in(cx, |_, _, cx| {
                                cx.defer(move |cx| {
                                    frame_image::capture_added(cx);
                                    if action == Action::Edit {
                                        crate::app_windows::open_screenshot_editor_without_done(
                                            png, cx,
                                        );
                                    } else {
                                        crate::pinned_screenshots::pin_screenshot(png, cx);
                                    }
                                });
                            })
                            .ok();
                        }
                        Err(error) => {
                            tracing::error!("saving the frame failed: {error}");
                            notice(tr::editor::window::frame_image::failed(error), cx);
                        }
                    }
                }
                Action::CopyText => {
                    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                    let Some(current) = text_guard else { return };
                    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                    {
                        if !current() { return; }
                        let Ok(wait) = cx.update(|_, cx| crate::text_capture::frame_reader(cx)) else { return };
                        if let Some(wait) = wait && (wait.await.is_err() || !current() || this.upgrade().is_none()) {
                            return;
                        }
                    }
                    let found = cx
                        .background_executor()
                        .spawn(async move { frame_image::recognize(&image) })
                        .await;
                    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                    if !current() { return; }
                    match found {
                        Ok(Some(_)) if !copy.is_some_and(frame_image::is_latest_copy) => {}
                        Ok(Some(clip)) => {
                            let written = cx
                                .update(|_, cx| clip.write(cx))
                                .unwrap_or_else(|_| Err("The editor closed".into()));
                            match written {
                                Ok(()) => notice(frame_image::text_result(&clip.clip), cx),
                                Err(error) => {
                                    tracing::error!("copying the frame's text failed: {error}");
                                    notice(tr::editor::window::frame_image::failed(error), cx);
                                }
                            }
                        }
                        Ok(None) => {
                            notice(tr::editor::window::frame_image::no_text().into(), cx)
                        }
                        Err(error) => {
                            tracing::error!("reading the frame's text failed: {error}");
                            notice(tr::editor::window::frame_image::failed(error), cx);
                        }
                    }
                }
            }
        })
        .detach();
    }
}
