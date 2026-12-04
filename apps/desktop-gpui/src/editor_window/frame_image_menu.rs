//! Frame to image in the video editor: the Still button in the player
//! toolbar, the same menu on a right-click on the preview, and ⇧⌘C / ⇧⌘E /
//! ⇧⌘T / ⇧⌘P (Ctrl+Shift elsewhere).

use gpui::{Bounds, Context, IntoElement, Pixels, Point, Window, prelude::FluentBuilder};

use super::{EditorWindow, OpenToolbarMenu, ToolbarMenu};
use crate::frame_image::{self, Action};
use crate::{i18n::tr, ui};

impl EditorWindow {
    /// There is a picture to take: the project is open and shows video.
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

    /// The right-click on the preview: the same menu, at the pointer.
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

    /// Renders the frame under the playhead the way the export does, then
    /// copies it, opens it in the image editor, reads its text or pins it.
    /// One at a time; a second request while one runs is dropped.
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
        if action == Action::CopyText {
            self.show_notice(tr::editor::window::frame_image::reading(), window, cx);
        }
        cx.spawn_in(window, async move |this, cx| {
            let _running = running;
            let notice = |message: String, cx: &mut gpui::AsyncWindowContext| {
                this.update_in(cx, |this, window, cx| this.show_notice(message, window, cx))
                    .ok();
            };
            let image = match render.await {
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
                    let copied = match cx.update(|_, cx| frame_image::copy(image, cx)) {
                        Ok(task) => task.await,
                        Err(_) => return,
                    };
                    match copied {
                        Ok(()) => notice(tr::editor::window::frame_image::copied().into(), cx),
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
                    let found = cx
                        .background_executor()
                        .spawn(async move { frame_image::recognize(&image) })
                        .await;
                    match found {
                        Ok(Some(clip)) => {
                            let written = cx
                                .update(|_, cx| crate::text_capture::write_clip(&clip, cx))
                                .unwrap_or_else(|_| Err("The editor closed".into()));
                            match written {
                                Ok(()) => notice(frame_image::text_result(&clip), cx),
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
