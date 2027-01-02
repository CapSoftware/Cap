use crate::{
    DecodedSegmentFrames, ProjectConfiguration, ProjectUniforms, RenderVideoConstants,
    RenderingError, XY,
    layers::{CaptionsLayer, ImageLayer, KeyboardLayer, ShapeLayer, TextLayer},
    readiness,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayPlan {
    None,
    All,
    DeferKeyboard,
    DeferAll,
}

impl OverlayPlan {
    pub fn for_editor(project: &ProjectConfiguration) -> Self {
        if OverlayLayers::validate_omission(project, false).is_ok() {
            Self::DeferAll
        } else {
            Self::All
        }
    }

    pub(super) fn for_export(project: &ProjectConfiguration) -> Self {
        if OverlayLayers::validate_omission(project, false).is_ok() {
            return Self::DeferAll;
        }
        if project
            .keyboard
            .as_ref()
            .is_some_and(|data| data.settings.enabled)
            && project
                .timeline
                .as_ref()
                .is_some_and(|timeline| !timeline.keyboard_segments.is_empty())
        {
            Self::All
        } else {
            Self::DeferKeyboard
        }
    }
}

pub(super) struct OverlayLayers {
    pub(super) text: TextLayer,
    pub(super) images: ImageLayer,
    pub(super) shapes: ShapeLayer,
    pub(super) captions: CaptionsLayer,
    pub(super) keyboard: Option<KeyboardLayer>,
}

impl OverlayLayers {
    pub(super) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        plan: OverlayPlan,
    ) -> Option<Self> {
        if matches!(plan, OverlayPlan::None | OverlayPlan::DeferAll) {
            return None;
        }
        Some(Self {
            text: readiness::measure("layers.text", || TextLayer::new(device, queue)),
            images: readiness::measure("layers.images", || ImageLayer::new(device)),
            shapes: readiness::measure("layers.shapes", || ShapeLayer::new(device)),
            captions: readiness::measure("layers.captions", || CaptionsLayer::new(device, queue)),
            keyboard: (plan == OverlayPlan::All).then(|| Self::new_keyboard(device, queue)),
        })
    }

    fn new_keyboard(device: &wgpu::Device, queue: &wgpu::Queue) -> KeyboardLayer {
        readiness::measure("layers.keyboard", || KeyboardLayer::new(device, queue))
    }

    pub(super) fn prepare_keyboard(
        &mut self,
        uniforms: &ProjectUniforms,
        segment_frames: &DecodedSegmentFrames,
        constants: &RenderVideoConstants,
    ) {
        // An export can reuse layers built before the user added or enabled keys.
        if self.keyboard.is_none() && OverlayPlan::for_export(&uniforms.project) == OverlayPlan::All
        {
            self.keyboard = Some(Self::new_keyboard(&constants.device, &constants.queue));
        }
        if let Some(keyboard) = &mut self.keyboard {
            keyboard.prepare(
                uniforms,
                segment_frames,
                XY::new(uniforms.output_size.0, uniforms.output_size.1),
                constants,
                self.captions.active_layout(),
            );
        }
    }

    pub(super) fn validate_omission(
        project: &ProjectConfiguration,
        has_prepared_text: bool,
    ) -> Result<(), RenderingError> {
        if has_prepared_text
            || project.captions.is_some()
            || project.keyboard.is_some()
            || !project.annotations.is_empty()
            || !project.hidden_text_segments.is_empty()
            || project.has_overlay_order()
            || project.timeline.as_ref().is_some_and(|timeline| {
                !timeline.text_segments.is_empty()
                    || !timeline.image_segments.is_empty()
                    || !timeline.shape_segments.is_empty()
                    || !timeline.caption_segments.is_empty()
                    || !timeline.keyboard_segments.is_empty()
            })
        {
            Err(RenderingError::PreparingOverlayContent)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod native_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> ProjectConfiguration {
        ProjectConfiguration {
            timeline: Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [],
                    "zoomSegments": []
                }))
                .unwrap(),
            ),
            ..Default::default()
        }
    }

    #[test]
    fn omitted_layers_accept_an_overlay_free_project() {
        assert!(OverlayLayers::validate_omission(&project(), false).is_ok());
        assert!(OverlayLayers::validate_omission(&ProjectConfiguration::default(), false).is_ok());
    }

    #[test]
    fn prepared_text_cannot_bypass_project_admission() {
        assert!(matches!(
            OverlayLayers::validate_omission(&project(), true),
            Err(RenderingError::PreparingOverlayContent)
        ));
    }

    #[test]
    fn every_declared_overlay_source_requires_the_bundle() {
        let mutations: [fn(&mut ProjectConfiguration); 11] =
            [
                |project| project.captions = Some(Default::default()),
                |project| project.keyboard = Some(Default::default()),
                |project| project.hidden_text_segments.push(0),
                |project| {
                    project.overlay_order.push(cap_project::OverlayTrack {
                        kind: cap_project::OverlayTrackKind::Mask,
                        track: 0,
                    });
                },
                |project| {
                    project.set_overlay_order(vec![cap_project::OverlayTrack {
                        kind: cap_project::OverlayTrackKind::Shape,
                        track: 0,
                    }]);
                },
                |project| {
                    project.timeline.as_mut().unwrap().shape_segments.push(
                        cap_project::ShapeSegment {
                            enabled: false,
                            ..Default::default()
                        },
                    );
                },
                |project| {
                    project.annotations.push(
                        serde_json::from_value(serde_json::json!({
                            "id": "text", "type": "text", "x": 0.0, "y": 0.0,
                            "width": 1.0, "height": 1.0, "strokeColor": "#000000",
                            "strokeWidth": 1.0, "fillColor": "#ffffff", "opacity": 0.0,
                            "rotation": 0.0, "text": "hidden annotation"
                        }))
                        .unwrap(),
                    );
                },
                |project| {
                    project.timeline.as_mut().unwrap().text_segments.push(
                        serde_json::from_value(serde_json::json!({
                            "start": 0.0, "end": 1.0, "enabled": false
                        }))
                        .unwrap(),
                    );
                },
                |project| {
                    project.timeline.as_mut().unwrap().image_segments.push(
                        cap_project::ImageSegment {
                            enabled: false,
                            path: "unopened-overlay.png".into(),
                            ..Default::default()
                        },
                    );
                },
                |project| {
                    project.timeline.as_mut().unwrap().caption_segments.push(
                        serde_json::from_value(serde_json::json!({
                            "id": "caption", "start": 0.0, "end": 1.0, "text": "caption"
                        }))
                        .unwrap(),
                    );
                },
                |project| {
                    project.timeline.as_mut().unwrap().keyboard_segments.push(
                        serde_json::from_value(serde_json::json!({
                            "id": "keys", "start": 0.0, "end": 1.0, "displayText": "A"
                        }))
                        .unwrap(),
                    );
                },
            ];
        for (index, mutate) in mutations.iter().enumerate() {
            let mut project = project();
            mutate(&mut project);
            assert!(
                matches!(
                    OverlayLayers::validate_omission(&project, false),
                    Err(RenderingError::PreparingOverlayContent)
                ),
                "overlay source {index} bypassed the missing bundle guard"
            );
        }
    }
}
