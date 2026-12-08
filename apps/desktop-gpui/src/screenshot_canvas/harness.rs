//! `CAP_GPUI_AUTO_SCREENSHOT_CANVAS=step,step,...`: drive the canvas layer
//! for probes that cannot click (posted clicks do not reach the window on
//! the test machines). Steps run in order, a second apart:
//!
//! - `background`: open the background panel and pick the first gradient
//! - `crop`: open Crop & Resize
//! - `expand`: grow the crop 20% to the right and 10% down, white fill
//! - `rotate` / `flip`: turn left / mirror, inside Crop & Resize
//! - `commit`: press Crop
//! - `add=<path>`: add an image file below the screenshot
//! - `move=<top|bottom|left|right>`: move the added image
//! - `align=<col><row>`: pick an alignment cell (for example `00`)
//! - `ratio=<index>`: pick a background ratio row
//! - `save=<png|jpeg|webp|heic>:<dir>`: save without a dialog into `dir`
//! - `panel`: toggle the background panel
//! - `cancel`: leave Crop & Resize without cropping
//! - `copy`, `done`, `escape`: the bottom bar's Copy, Done, and Esc
//! - `wait=<ms>`: an extra pause before the next step
//!
//! With `EVLOG` set, each step appends `<host seconds> <step>` on the mach
//! host clock, the clock the motion tools' recorder stamps frames with.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{Context, Window};

use super::model::{CanvasFill, IRect, Side};
use crate::screenshot_editor::ScreenshotEditorWindow;

pub const ENV: &str = "CAP_GPUI_AUTO_SCREENSHOT_CANVAS";
const STEP_GAP: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Background,
    Crop,
    Expand,
    Rotate,
    Flip,
    Commit,
    Add(PathBuf),
    Move(Side),
    Align(u8, u8),
    Ratio(usize),
    Save(super::output::SaveFormat, PathBuf),
    Panel,
    Cancel,
    Copy,
    Done,
    Escape,
    /// Opens a header popover, for Esc-with-a-popover runs.
    Popover,
    /// Probe: picks a background and, in the same step, copies the capture
    /// the way the Library window's Copy does.
    BackgroundListCopy(u64),
    /// Probe: picks a background and presses the editor's own Copy in the
    /// same step.
    BackgroundCopy,
    /// Probe: picks a background and presses Done in the same step.
    BackgroundDone,
    /// Probe: picks a background and presses the editor's Save in the same
    /// step.
    BackgroundSave,
    /// Probe: applies a preset aligned at (col, row) as the panel does: a
    /// proportional padding of 100 gives the alignment room on a landscape
    /// capture; (1, 1) is a centred preset with an even padding of 10.
    Preset(u8, u8),
    /// Probe: the same preset and the editor's Copy in one step.
    PresetCopy(u8, u8),
    Wait(u64),
}

pub fn parse(spec: &str) -> Vec<Step> {
    spec.split(',')
        .filter_map(|raw| {
            let raw = raw.trim();
            let (name, value) = raw.split_once('=').unwrap_or((raw, ""));
            Some(match name {
                "background" => Step::Background,
                "crop" => Step::Crop,
                "expand" => Step::Expand,
                "rotate" => Step::Rotate,
                "flip" => Step::Flip,
                "commit" => Step::Commit,
                "panel" => Step::Panel,
                "cancel" => Step::Cancel,
                "copy" => Step::Copy,
                "done" => Step::Done,
                "escape" => Step::Escape,
                "popover" => Step::Popover,
                "bglistcopy" => Step::BackgroundListCopy(value.parse().unwrap_or(0)),
                "bgcopy" => Step::BackgroundCopy,
                "bgdone" => Step::BackgroundDone,
                "bgsave" => Step::BackgroundSave,
                "preset" | "presetcopy" if value.len() == 2 => {
                    let mut digits = value.chars().filter_map(|c| c.to_digit(10));
                    let (col, row) = (digits.next()? as u8, digits.next()? as u8);
                    if name == "preset" {
                        Step::Preset(col, row)
                    } else {
                        Step::PresetCopy(col, row)
                    }
                }
                "wait" => Step::Wait(value.parse().ok()?),
                "add" if !value.is_empty() => Step::Add(PathBuf::from(value)),
                "move" => Step::Move(match value {
                    "top" => Side::Top,
                    "left" => Side::Left,
                    "right" => Side::Right,
                    _ => Side::Bottom,
                }),
                "align" if value.len() == 2 => {
                    let mut digits = value.chars().filter_map(|c| c.to_digit(10));
                    Step::Align(digits.next()? as u8, digits.next()? as u8)
                }
                "ratio" => Step::Ratio(value.parse().ok()?),
                "save" => {
                    let (format, dir) = value.split_once(':')?;
                    let format = match format {
                        "jpeg" | "jpg" => super::output::SaveFormat::Jpeg,
                        "webp" => super::output::SaveFormat::WebP,
                        "heic" => super::output::SaveFormat::Heic,
                        _ => super::output::SaveFormat::Png,
                    };
                    Step::Save(format, PathBuf::from(dir))
                }
                _ => return None,
            })
        })
        .collect()
}

fn mark(step: &Step) {
    let Ok(path) = std::env::var("EVLOG") else {
        return;
    };
    let Some(seconds) = host_seconds() else {
        return;
    };
    let label = format!("{step:?}").to_ascii_lowercase();
    let label: String = label.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    use std::io::Write as _;
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{seconds:.6} {label}");
    }
}

#[cfg(target_os = "macos")]
#[allow(deprecated)]
fn host_seconds() -> Option<f64> {
    let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
    let ticks = unsafe {
        libc::mach_timebase_info(&mut info);
        libc::mach_absolute_time()
    };
    (info.denom != 0)
        .then(|| ticks as f64 * f64::from(info.numer) / f64::from(info.denom) / 1e9)
}

#[cfg(not(target_os = "macos"))]
fn host_seconds() -> Option<f64> {
    None
}

impl ScreenshotEditorWindow {
    pub(crate) fn start_canvas_harness(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(spec) = std::env::var(ENV) else {
            return;
        };
        let steps = parse(&spec);
        if steps.is_empty() {
            return;
        }

        cx.spawn_in(window, async move |this, cx| {
            for step in steps {
                if let Step::Wait(ms) = step {
                    cx.background_executor().timer(Duration::from_millis(ms)).await;
                    continue;
                }
                cx.background_executor().timer(STEP_GAP).await;
                for _ in 0..40 {
                    let busy = this
                        .update(cx, |this, _| this.canvas.reloading || this.canvas.output.busy)
                        .unwrap_or(false);
                    if !busy {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_millis(250)).await;
                }
                tracing::info!(?step, "canvas harness step");
                mark(&step);
                if this
                    .update_in(cx, |this, window, cx| this.run_harness_step(step, window, cx))
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }

    /// `apply_preset` without an inset change, through its public pieces.
    fn probe_preset(&mut self, col: u8, row: u8, window: &mut Window, cx: &mut Context<Self>) {
        let alignment = super::background::Alignment { col, row };
        let centred = alignment == super::background::Alignment::CENTER;
        let preset = super::background::BackgroundPreset {
            name: "Probe".into(),
            source: cap_project::BackgroundSource::Color {
                value: [40, 90, 200],
                alpha: 255,
            },
            blur: 0.,
            padding: if centred { 10. } else { 100. },
            rounding: 0.,
            shadow: 0.,
            inset: self.canvas.info.as_ref().map_or(0, |info| info.inset),
            alignment,
            aspect_ratio: None,
            padding_mode: if centred {
                cap_project::PaddingMode::Even
            } else {
                cap_project::PaddingMode::Proportional
            },
        };
        tracing::info!(col, row, "probe preset");
        self.canvas.panel.alignment = alignment;
        self.canvas.panel.align_state = None;
        self.edit_project(
            move |project| {
                preset.apply(project);
                true
            },
            window,
            cx,
        );
    }

    fn run_harness_step(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        match step {
            Step::Background => {
                if !self.canvas.background_open {
                    self.toggle_background_panel(window, cx);
                }
                if let Some((from, to)) = super::background::GRADIENTS.first().copied() {
                    self.pick_source(
                        cap_project::BackgroundSource::Gradient {
                            from,
                            to,
                            angle: 90,
                            noise_intensity: None,
                            noise_scale: None,
                            animated: None,
                            animation_speed: None,
                        },
                        None,
                        window,
                        cx,
                    );
                }
            }
            Step::Crop => self.enter_crop_mode(window, cx),
            Step::Expand => self.harness_expand(cx),
            Step::Rotate => self.harness_crop_action(true, window, cx),
            Step::Flip => self.harness_crop_action(false, window, cx),
            Step::Commit => self.commit_crop_mode(window, cx),
            Step::Add(path) => self.add_image_layer(path, None, super::model::Side::Bottom, window, cx),
            Step::Move(side) => {
                if let Some(index) = Side::ALL.iter().position(|s| *s == side) {
                    self.commit_move_menu(index, window, cx);
                }
            }
            Step::Align(col, row) => {
                self.canvas.panel.alignment = super::background::Alignment { col, row };
                self.realign_background(window, cx);
            }
            Step::Ratio(index) => self.commit_background_ratio(index, window, cx),
            Step::Save(format, dir) => self.harness_save(format, dir, window, cx),
            Step::Panel => self.toggle_background_panel(window, cx),
            Step::Cancel => self.cancel_crop_mode(window, cx),
            Step::Copy => self.copy_output(window, cx),
            Step::Done => self.save_and_close(window, cx),
            Step::Escape => {
                self.escape_to_close(window, cx);
            }
            Step::Popover => {
                self.toggle_popover(crate::screenshot_editor::Popover::Border, window, cx);
            }
            Step::BackgroundListCopy(delay) => {
                self.run_harness_step(Step::Background, window, cx);
                let bundle = self.bundle.clone();
                cx.spawn(async move |_, cx| {
                    if delay > 0 {
                        cx.background_executor().timer(Duration::from_millis(delay)).await;
                    }
                    let copied = cx.update(|cx| {
                        tracing::info!(delay, "probe list copy start");
                        crate::screenshot_output::copy_bundle(bundle, cx)
                    });
                    let result = copied.await;
                    tracing::info!(?result, "probe list copy done");
                })
                .detach();
            }
            Step::BackgroundCopy => {
                self.run_harness_step(Step::Background, window, cx);
                tracing::info!("probe editor copy start");
                self.copy_output(window, cx);
            }
            Step::BackgroundDone => {
                self.run_harness_step(Step::Background, window, cx);
                tracing::info!("probe editor done start");
                self.save_and_close(window, cx);
            }
            Step::BackgroundSave => {
                self.run_harness_step(Step::Background, window, cx);
                tracing::info!("probe editor save start");
                self.export_image(crate::screenshot_editor::ExportDestination::File, window, cx);
            }
            Step::Preset(col, row) => self.probe_preset(col, row, window, cx),
            Step::PresetCopy(col, row) => {
                self.probe_preset(col, row, window, cx);
                tracing::info!("probe preset copy start");
                self.copy_output(window, cx);
            }
            Step::Wait(_) => {}
        }
        cx.notify();
    }

    fn harness_expand(&mut self, cx: &mut Context<Self>) {
        if let Some(mode) = self.canvas.crop.as_mut() {
            mode.harness_expand();
            cx.notify();
        }
    }

    fn harness_save(
        &mut self,
        format: super::output::SaveFormat,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self
            .bundle
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("Screenshot")
            .to_string();
        self.with_output_image(window, cx, move |_this, image, _window, cx| {
            cx.background_executor()
                .spawn(async move {
                    let _ = std::fs::create_dir_all(&dir);
                    let path = super::output::unique_path(&dir, &name, format.extension());
                    match super::output::write_image(&image, format, &path, &Default::default()) {
                        Ok(()) => tracing::info!(path = %path.display(), "canvas harness saved"),
                        Err(error) => tracing::error!("canvas harness save failed: {error}"),
                    }
                })
                .detach();
        });
    }
}

impl super::crop_mode::CropMode {
    pub(crate) fn harness_expand(&mut self) {
        let rect = self.rect();
        let grown = IRect::new(
            rect.x,
            rect.y,
            rect.width + rect.width / 5,
            rect.height + rect.height / 10,
        );
        self.set_rect(grown);
        self.set_fill(CanvasFill::White);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_parse_in_order_and_skip_unknown_ones() {
        let steps = parse("background,crop,expand,nope,commit,add=/tmp/a.png,move=right,align=02,ratio=3,save=jpeg:/tmp/out,wait=250,done");
        assert_eq!(steps.len(), 11);
        assert_eq!(steps[9], Step::Wait(250));
        assert_eq!(steps[10], Step::Done);
        assert_eq!(steps[0], Step::Background);
        assert_eq!(steps[4], Step::Add(PathBuf::from("/tmp/a.png")));
        assert_eq!(steps[5], Step::Move(Side::Right));
        assert_eq!(steps[6], Step::Align(0, 2));
        assert_eq!(steps[7], Step::Ratio(3));
        assert_eq!(
            steps[8],
            Step::Save(super::super::output::SaveFormat::Jpeg, PathBuf::from("/tmp/out"))
        );
    }
}
