mod audio;
mod audio_levels;
mod audio_output;
pub mod audio_stems;
mod completed_audio;
mod editor;
mod editor_instance;
mod export_audio;
pub mod hover_analysis;
mod input_sounds;
mod join_fade;
mod playback;
mod preparing_audio;
mod preparing_editor;
mod preparing_handoff;
mod preparing_playback;
mod preparing_preview;
mod preview_speed;
mod preview_stretch;
mod segments;
mod telemetry;
mod thumbnail;

#[cfg(feature = "test-hooks")]
pub use audio::set_progressive_audio_allocation_limit;
pub use audio::{
    AudioRenderer, AudioSegment, MusicTracks, release_playback_audio_caches, voice_eq_filters,
};
pub use audio_levels::compute_audio_levels;
#[cfg(feature = "test-hooks")]
pub use audio_output::OfflineAudioSink;
#[cfg(target_os = "linux")]
pub use audio_output::set_linux_output;
pub use audio_output::{
    AudioOutput, HEADLESS_BLOCK_FRAMES, HEADLESS_CHANNELS, HEADLESS_SAMPLE_RATE, HeadlessAudioTap,
    PlaySpec,
};
pub use audio_stems::{
    PartialStem, SourceFingerprint, StemAudio, StemError, StemFile, StemRecipe, StemStatsSnapshot,
    StemStore, StemStream, build_stem_from_path, stem_stats,
};
pub use cap_audio::{
    TranscriptionAudioSource, TranscriptionAudioTake, append_transcription_audio,
    assemble_transcription_audio, waveform_peaks,
};
pub use cap_rendering::FrameLayout;
pub use completed_audio::CompletedAudioHandoff;
pub use editor::{
    EditorFrameCallback, EditorFrameFormat, EditorFrameOutput, Renderer, RendererHandle,
    finish_renderer_layers_creation, start_renderer_layers_creation,
};
pub use editor_instance::{
    AudioLoader, CursorTimelineMemo, EditorInstance, EditorStartupInputs, EditorState,
    SegmentAudioTimingRepair, SegmentMedia, create_segments, create_segments_without_audio,
    initial_clip_configuration, segment_audio_timing_repairs,
};
pub use export_audio::{
    ExportAudioError, ExportAudioPreparation, ExportAudioRenderer, ExportAudioValidation,
};
pub use input_sounds::{InputSoundPreview, InputSounds, render_input_sound_preview};
pub use playback::{Playback, PlaybackEvent, PlaybackHandle, PlaybackStartError};
pub use preparing_editor::{PreparingEditorPhase, PreparingEditorProgress, PreparingPlaybackState};
pub use preparing_handoff::{
    PreparingPlaybackAdoption, PreparingPlaybackHandoff, PreparingPlaybackIntent,
};
pub use preparing_playback::{
    PreparingAudioSegmentInput, PreparingPlaybackController, PreparingPlaybackExit,
    PreparingPlaybackOptions, PreparingPlaybackSession, PreparingPlaybackSnapshot,
    PreparingPlaybackStopHandle,
};
pub use preparing_preview::{
    PreparingFrameRequest, PreparingPreview, PreparingPreviewCallback, PreparingPreviewError,
    PreparingPreviewExit, PreparingPreviewInput, PreparingPreviewOptions, PreparingPreviewReady,
    PreparingPreviewSegment, PreparingPreviewStopHandle,
};
pub use preview_speed::{PreviewSpeed, PreviewSpeedHandle};
pub use segments::{
    audio_segment_from_decoded, audio_segment_from_decoded_with_paths, get_audio_segments,
    load_music_tracks, load_music_tracks_uncached, music_track_ranges,
};
pub use telemetry::{
    PlaybackFrameSource, PlaybackRenderOutputFormat, PlaybackSkipReason, PlaybackTelemetry,
    PlaybackTelemetryEvent,
};
