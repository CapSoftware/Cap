use cap_project::{
    KeyboardData, ProjectConfiguration, RecordingMeta, StudioRecordingMeta,
    generate_project_keyboard_segments,
};

pub(crate) fn initialize(
    meta: &RecordingMeta,
    project: &mut ProjectConfiguration,
) -> Result<bool, String> {
    let Some(timeline) = project.timeline.as_mut() else {
        return Ok(false);
    };
    if !timeline.keyboard_segments.is_empty() {
        return Ok(false);
    }
    let Some(StudioRecordingMeta::MultipleSegments { inner }) = meta.studio_meta() else {
        return Ok(false);
    };
    if !inner
        .segments
        .iter()
        .any(|segment| segment.keyboard.is_some())
    {
        return Ok(false);
    }

    let settings = project
        .keyboard
        .as_ref()
        .map(|keyboard| keyboard.settings.clone())
        .unwrap_or_default();
    let segments = generate_project_keyboard_segments(meta, timeline, &settings)?;
    if segments.is_empty() {
        return Ok(false);
    }

    project.keyboard.get_or_insert_with(KeyboardData::default);
    timeline.keyboard_segments = segments;
    Ok(true)
}
