use super::*;

pub(super) fn is_editor_shell_surface_key(key: &str) -> bool {
    [
        "editor.canvas.",
        "editor.clips.",
        "editor.export.",
        "editor.markers.",
        "editor.modal.",
        "editor.preparing.",
        "editor.quick_tools.",
        "editor.side_panel.",
        "editor.tabs.",
        "editor.timeline.",
        "editor.transcript.",
        "editor.voiceover.",
        "editor.window.",
        "ui.",
    ]
    .iter()
    .any(|prefix| key.starts_with(prefix))
}

const FORMATTED: &[&str] = &[
    "editor.window.frame_image.capture_name",
    "editor.window.frame_image.failed",
    "editor.window.frame_image.words_copied",
    "editor.tabs.keyboard.type_keys_summary",
    "editor.transcript.captions_save_failed",
    "editor.transcript.fillers.remove_all",
    "editor.transcript.pauses.summary",
    "editor.transcript.restore_hint",
    "editor.transcript.search_count",
    "editor.transcript.seconds",
    "editor.transcript.selection",
    "editor.transcript.selection_cut",
    "editor.transcript.skipped_hold",
    "editor.transcript.skipped_transition",
    "editor.transcript.words",
    "editor.window.clip_menu.transition_seconds",
    "editor.markers.default_name",
    "editor.markers.hidden",
    "editor.markers.stack",
    "editor.clips.append_error",
    "editor.clips.clip",
    "editor.clips.count",
    "editor.clips.error.cannot_decode",
    "editor.clips.error.in_use",
    "editor.clips.error.missing_video",
    "editor.clips.error.source_failed",
    "editor.clips.error.unsupported_video",
    "editor.clips.import_error",
    "editor.clips.prepare_controls_failed",
    "editor.clips.removed_media",
    "editor.clips.save_before_recording_failed",
    "editor.clips.split",
    "editor.export.estimate.gigabytes",
    "editor.export.estimate.gigabytes_range",
    "editor.export.estimate.hours",
    "editor.export.estimate.hours_range",
    "editor.export.estimate.megabytes",
    "editor.export.estimate.megabytes_range",
    "editor.export.estimate.minutes",
    "editor.export.estimate.minutes_range",
    "editor.export.estimate.seconds",
    "editor.export.estimate.seconds_range",
    "editor.export.fps",
    "editor.export.frames",
    "editor.export.stats.output_value",
    "editor.export.tracks.file_count",
    "editor.export.tracks.video_detail",
    "editor.tabs.captions.download",
    "editor.tabs.captions.downloading",
    "editor.tabs.captions.generate_failed",
    "editor.tabs.captions.model_downloaded",
    "editor.tabs.keyboard.load_failed",
    "editor.tabs.sync.clip",
    "editor.timeline.add_shot_with_look",
    "editor.timeline.saving",
    "editor.timeline.segment.numbered_clip",
    "editor.window.audio_import.copy_failed",
    "editor.window.audio_import.directory_failed",
    "editor.window.audio_import.not_found",
    "editor.window.audio_import.unsupported",
    "editor.window.busy.save_before_delete_failed",
    "editor.window.frame.style_only",
    "editor.window.frame.style_only_override",
    "editor.window.open.media_failed",
    "editor.window.open.meta_failed",
    "editor.window.open.not_found",
    "editor.window.presets.delete_confirm",
    "editor.window.save_failed",
    "editor.window.text_menu.segments",
    "editor.window.title.not_saved_message",
    "editor.window.title.read_failed",
    "editor.window.title.save_failed",
    "ui.selection.audio",
    "ui.selection.caption",
    "ui.selection.image",
    "ui.selection.keyboard",
    "ui.selection.mask",
    "ui.selection.shape",
    "ui.selection.scene",
    "ui.selection.segments",
    "ui.selection.style",
    "ui.selection.text_segments",
    "ui.selection.three_d",
    "ui.selection.zoom",
    "ui.selection.zoom_all",
    "ui.selection.zoom_some",
];

#[test]
fn editor_shell_surfaces_match_the_literals_they_replaced() {
    let pairs: &[(&str, &str)] = &[
        (
            tr::editor::voiceover::finish_before_closing(),
            "Stop or discard your voiceover before closing the editor.",
        ),
        (
            tr::editor::voiceover::interrupted(),
            "The microphone stopped. Your voiceover was saved up to that point.",
        ),
        (
            tr::editor::voiceover::storage_failed(),
            "Cap couldn’t write the voiceover. Check the project folder and free disk space.",
        ),
        (
            tr::editor::voiceover::storage_stopped(),
            "Recording stopped early. Your voiceover may be incomplete. Check the available disk space.",
        ),
        (
            tr::editor::voiceover::recovery(),
            "Cap couldn’t finish saving the voiceover. The recovery file may be incomplete.",
        ),
        (tr::editor::voiceover::title(), "Voiceover"),
        (
            tr::editor::voiceover::playback_stopped(),
            "Playback stopped before the end of the project.",
        ),
        (
            tr::editor::voiceover::busy(),
            "Finish recording or importing before you start a voiceover.",
        ),
        (
            tr::editor::voiceover::play_audio(),
            "Play project audio while recording",
        ),
        (tr::editor::voiceover::system_default(), "System default"),
        (
            tr::editor::voiceover::permission(),
            "Allow Cap to use your microphone in System Settings.",
        ),
        (
            tr::editor::voiceover::failed(),
            "Couldn’t save the voiceover. Check your microphone and free disk space.",
        ),
        (tr::editor::voiceover::starting(), "Starting…"),
        (tr::editor::voiceover::discard(), "Discard"),
        (tr::editor::voiceover::stop(), "Stop"),
        (
            tr::editor::voiceover::hint(),
            "Keep recording past the video. Press Space to stop or Esc to discard.",
        ),
        (tr::editor::quick_tools::zoom(), "Zoom to a point"),
        (
            tr::editor::quick_tools::sensitive(),
            "Hide sensitive information",
        ),
        (tr::editor::quick_tools::highlight(), "Highlight an area"),
        (tr::editor::quick_tools::add_text(), "Add text"),
        (
            tr::editor::quick_tools::place_zoom(),
            "Click where you want to zoom in",
        ),
        (
            tr::editor::quick_tools::move_zoom(),
            "Click to move this zoom’s focus",
        ),
        (
            tr::editor::quick_tools::draw_mask(),
            "Drag over the area you want to hide",
        ),
        (
            tr::editor::quick_tools::draw_highlight(),
            "Drag around the area you want to highlight",
        ),
        (tr::editor::quick_tools::place_text(), "Click to place text"),
        (tr::editor::quick_tools::follow(), "Follow cursor"),
        (
            tr::editor::quick_tools::no_room(),
            "Leave at least one second between zooms.",
        ),
        (
            tr::editor::quick_tools::screen_only(),
            "Click inside the recorded screen to set the zoom.",
        ),
        (tr::editor::canvas::camera(), "Camera"),
        (
            tr::editor::canvas::camera_follows_zoom(),
            "Camera size follows the zoom. Drag to move.",
        ),
        (tr::editor::canvas::captions(), "Captions"),
        (tr::editor::canvas::edit_zoom(), "Edit zoom"),
        (tr::editor::canvas::image(), "Image"),
        (tr::editor::canvas::mask(), "Mask"),
        (tr::editor::canvas::screen(), "Screen"),
        (
            tr::editor::canvas::screen_locked(),
            "Screen is locked while a zoom is active",
        ),
        (tr::editor::canvas::text_item(), "Text"),
        (tr::editor::clips::append_error_title(), "Recording error"),
        (
            tr::editor::clips::empty_description(),
            "Record or import a clip and it will show up here.",
        ),
        (tr::editor::clips::empty_title(), "No clips yet"),
        (tr::editor::clips::error::cancelled(), "Import cancelled"),
        (
            tr::editor::clips::error::instant_source(),
            "Instant recordings can't be imported into a project yet",
        ),
        (
            tr::editor::clips::error::instant_target(),
            "Instant mode recordings cannot be edited",
        ),
        (
            tr::editor::clips::error::into_itself(),
            "Cannot import a recording into itself",
        ),
        (
            tr::editor::clips::error::audio_only_mix(),
            "You can’t add video to an audio-only project",
        ),
        (
            tr::editor::clips::error::unreadable_audio(),
            "Cap couldn’t read the audio for this clip",
        ),
        (
            tr::editor::clips::error::blank_source(),
            "This project has no recording to add as a clip",
        ),
        (
            tr::editor::clips::error::no_duration(),
            "Imported video has no valid duration",
        ),
        (
            tr::editor::clips::error::not_a_project(),
            "Select a Cap project folder",
        ),
        (
            tr::editor::clips::error::source_empty(),
            "Source Cap project has no recording segments",
        ),
        (
            tr::editor::clips::error::source_recording(),
            "Source Cap project is still recording",
        ),
        (
            tr::editor::clips::error::source_unimportable(),
            "Source Cap project has no importable recording segments",
        ),
        (
            tr::editor::clips::error::unfinished_target(),
            "Finish or recover this recording before importing a clip",
        ),
        (tr::editor::clips::import(), "Import"),
        (tr::editor::clips::import_error_title(), "Import error"),
        (tr::editor::clips::import_existing(), "Existing recording"),
        (tr::editor::clips::import_mp4(), "MP4 video…"),
        (tr::editor::clips::importing(), "Importing…"),
        (tr::editor::clips::mp4_filter(), "MP4 video"),
        (tr::editor::clips::record(), "Record"),
        (tr::editor::clips::record_new(), "Record a new clip"),
        (tr::editor::side_panel::style(), "Style"),
        (tr::editor::clips::title(), "Clips"),
        (
            tr::editor::export::advanced::bits_per_pixel(),
            "Bits per pixel",
        ),
        (
            tr::editor::export::advanced::cursor_only(),
            "Export cursor only",
        ),
        (
            tr::editor::export::advanced::cursor_only_description(),
            "Keeps the same cursor motion and clicks on a transparent background",
        ),
        (
            tr::editor::export::advanced::custom_bitrate(),
            "Using a custom bitrate",
        ),
        (
            tr::editor::export::advanced::force_ffmpeg(),
            "Force FFmpeg decoder",
        ),
        (
            tr::editor::export::advanced::force_ffmpeg_description(),
            "Skip hardware decoder (auto-fallback enabled)",
        ),
        (
            tr::editor::export::advanced::force_ffmpeg_description_windows(),
            "Skip hardware decoder",
        ),
        (tr::editor::export::advanced::title(), "Advanced"),
        (
            tr::editor::export::advanced::transparent_mov(),
            "Exports as a transparent MOV. Files are large and best for compositing or editing.",
        ),
        (tr::editor::export::back(), "Back to editor"),
        (tr::editor::export::cta::cancel_sign_in(), "Cancel sign in"),
        (tr::editor::export::cta::clipboard(), "Export to clipboard"),
        (
            tr::editor::export::cta::create_link(),
            "Create shareable link",
        ),
        (tr::editor::export::cta::file(), "Export to file"),
        (tr::editor::export::cta::reupload(), "Reupload to same link"),
        (tr::editor::export::cta::sign_in(), "Sign in to share"),
        (tr::editor::export::destination::clipboard(), "Clipboard"),
        (tr::editor::export::destination::file(), "File"),
        (tr::editor::export::destination::link(), "Shareable link"),
        (tr::editor::export::done::copy_link(), "Copy link"),
        (
            tr::editor::export::done::instant_hint(),
            "Use Instant mode for your next recording if you want a link the moment you stop.",
        ),
        (tr::editor::export::done::link_copied(), "Link copied"),
        (tr::editor::export::done::open_file(), "Open file"),
        (tr::editor::export::done::copy_file(), "Copy to clipboard"),
        (tr::editor::window::looks::launch_day(), "Launch day"),
        (
            tr::editor::window::looks::launch_day_description(),
            "A vivid gradient, snappy zooms and bold captions.",
        ),
        (tr::editor::window::looks::mac_native(), "Mac native"),
        (
            tr::editor::window::looks::mac_native_description(),
            "A macOS window on Tahoe with white Mac keys.",
        ),
        (tr::editor::window::looks::midnight(), "Midnight"),
        (
            tr::editor::window::looks::midnight_description(),
            "A deep, dark backdrop with a crisp edge.",
        ),
        (tr::editor::window::looks::minimal(), "Minimal"),
        (
            tr::editor::window::looks::minimal_description(),
            "A quiet off-white canvas and nothing extra.",
        ),
        (tr::editor::window::looks::retro_desk(), "Retro desk"),
        (
            tr::editor::window::looks::retro_desk_description(),
            "Warm beige and chunky mechanical keys.",
        ),
        (tr::editor::window::looks::saved(), "Your presets"),
        (tr::editor::window::looks::smooth_demo(), "Smooth demo"),
        (
            tr::editor::window::looks::smooth_demo_description(),
            "A drifting color field, gentle zooms and a big, calm cursor.",
        ),
        (
            tr::editor::window::looks::preview_hint(),
            "Hover a look to see it on your video.",
        ),
        (tr::editor::window::looks::title(), "Looks"),
        (tr::editor::window::looks::tutorial(), "Tutorial"),
        (
            tr::editor::window::looks::tutorial_description(),
            "Slow, steady zooms and keys anyone can follow.",
        ),
        (tr::editor::window::looks::web_product(), "Web product"),
        (
            tr::editor::window::looks::web_product_description(),
            "A browser window for site and app demos.",
        ),
        (tr::editor::tabs::keyboard::key_style(), "Key style"),
        (tr::editor::tabs::keyboard::key_theme(), "Key theme"),
        (tr::editor::tabs::keyboard::style_classic(), "Classic"),
        (tr::editor::tabs::keyboard::style_macos(), "macOS"),
        (tr::editor::tabs::keyboard::style_windows(), "Windows"),
        (tr::editor::tabs::keyboard::style_linux(), "Linux"),
        (tr::editor::tabs::keyboard::style_mechanical(), "Mechanical"),
        (tr::editor::tabs::keyboard::type_keys(), "Add keystrokes"),
        (
            tr::editor::tabs::keyboard::type_keys_placeholder(),
            "A sentence, or a shortcut like cmd+k",
        ),
        (tr::editor::tabs::keyboard::show_as(), "Show as"),
        (
            tr::editor::tabs::keyboard::type_keys_button(),
            "Add keystrokes…",
        ),
        (
            tr::editor::tabs::keyboard::add_to_timeline(),
            "Add to timeline",
        ),
        (
            tr::editor::tabs::keyboard::type_keys_hint(),
            "Paste a sentence, a script or a transcript, or a shortcut like cmd+shift+p. It types out as key presses from where you opened this.",
        ),
        (tr::editor::tabs::keyboard::split_words(), "Words"),
        (tr::editor::tabs::keyboard::split_keys(), "Keys"),
        (tr::editor::tabs::keyboard::split_sentence(), "Sentence"),
        (tr::editor::tabs::keyboard::theme_light(), "Light"),
        (tr::editor::tabs::keyboard::theme_dark(), "Dark"),
        (tr::editor::tabs::keyboard::theme_retro(), "Retro"),
        (
            tr::editor::tabs::camera::empty_title(),
            "No camera in this recording",
        ),
        (
            tr::editor::tabs::camera::empty_description(),
            "Choose a camera before you record and you can shape and place it here.",
        ),
        (
            tr::editor::tabs::cursor::empty_title(),
            "No cursor in this recording",
        ),
        (
            tr::editor::tabs::cursor::empty_description(),
            "This recording didn't capture the cursor, so there's nothing to style yet.",
        ),
        (tr::editor::export::done::file_copied(), "Copied"),
        (tr::editor::export::more_formats(), "More"),
        (tr::editor::export::tracks::separate(), "Separate tracks"),
        (
            tr::editor::export::tracks::separate_description(),
            "Screen, camera and audio, each as its own file",
        ),
        (tr::editor::export::done::open_link(), "Open link"),
        (tr::editor::export::done::retry_copy(), "Retry copy"),
        (
            tr::editor::export::done::reuploaded(),
            "Your latest edit is ready at the same link",
        ),
        (
            tr::editor::export::done::uploaded(),
            "Your Cap has been uploaded successfully",
        ),
        (tr::editor::export::estimate::under_megabyte(), "< 1 MB"),
        (tr::editor::export::estimate::under_second(), "< 1s"),
        (
            tr::editor::export::existing_link_description(),
            "Reupload replaces the video at this link with your latest edit. Everyone with the link will see the updated version.",
        ),
        (
            tr::editor::export::existing_link_title(),
            "Update your existing link",
        ),
        (tr::editor::export::failed(), "Export failed"),
        (
            tr::editor::export::generating_preview(),
            "Generating preview…",
        ),
        (
            tr::editor::export::link_unavailable_cursor(),
            "Cursor-only exports can only be saved to a file or clipboard.",
        ),
        (
            tr::editor::export::link_unavailable_transparent(),
            "Transparent exports can only be saved to a file or clipboard.",
        ),
        (
            tr::editor::export::optimize::description(),
            "Re-encodes with software for much smaller files (slower)",
        ),
        (tr::editor::export::optimize::title(), "Optimize file size"),
        (
            tr::editor::export::enhance::description(),
            "Sharpens text and fine detail when your recording is zoomed in or scaled down. Exports can take longer.",
        ),
        (tr::editor::export::enhance::title(), "Enhance quality"),
        (tr::editor::export::organization(), "Organization"),
        (
            tr::editor::export::phase::clipboard_failed(),
            "Export complete; clipboard copy failed",
        ),
        (tr::editor::export::phase::complete(), "Export complete"),
        (tr::editor::export::phase::copied(), "Copied to clipboard"),
        (
            tr::editor::export::phase::copying_to_clipboard(),
            "Copying to clipboard",
        ),
        (
            tr::editor::export::phase::rendering_cursor(),
            "Rendering cursor track",
        ),
        (tr::editor::export::phase::rendering_gif(), "Rendering GIF"),
        (
            tr::editor::export::phase::rendering_video(),
            "Rendering video",
        ),
        (
            tr::editor::export::phase::reupload_complete(),
            "Reupload complete",
        ),
        (
            tr::editor::export::phase::reuploading(),
            "Reuploading to your link",
        ),
        (
            tr::editor::export::phase::saving_to_file(),
            "Saving to file",
        ),
        (tr::editor::export::phase::starting(), "Preparing export"),
        (
            tr::editor::export::phase::upload_complete(),
            "Upload complete",
        ),
        (
            tr::editor::export::phase::uploading(),
            "Creating shareable link",
        ),
        (tr::editor::export::preview(), "Preview"),
        (
            tr::editor::export::preview_info(),
            "This is a rendered frame from your video. Adjust the settings to see the quality of the final export.",
        ),
        (
            tr::editor::export::preview_unavailable(),
            "Preview unavailable",
        ),
        (tr::editor::export::quality::gif_high(), "High"),
        (tr::editor::export::quality::gif_low(), "Low"),
        (tr::editor::export::quality::gif_medium(), "Medium"),
        (tr::editor::export::quality::larger(), "Larger file"),
        (tr::editor::export::quality::maximum(), "Maximum"),
        (tr::editor::export::quality::potato(), "Potato"),
        (tr::editor::export::quality::smaller(), "Smaller file"),
        (tr::editor::export::quality::social(), "Social"),
        (tr::editor::export::quality::web(), "Web"),
        (tr::editor::export::resources::proceed(), "Proceed anyway"),
        (
            tr::editor::export::resources::title(),
            "Check export resources",
        ),
        (tr::editor::export::reupload(), "Reupload"),
        (
            tr::editor::export::reupload_tooltip(),
            "Upload your latest edit to the same link",
        ),
        (
            tr::editor::export::reupload_transparent(),
            "Share links require a background without transparency",
        ),
        (tr::editor::export::section::destination(), "Destination"),
        (tr::editor::export::section::format(), "Format"),
        (tr::editor::export::section::frame_rate(), "Frame rate"),
        (tr::editor::export::section::quality(), "Quality"),
        (tr::editor::export::section::resolution(), "Resolution"),
        (
            tr::editor::export::sign_in_required(),
            "You need to sign in to share recordings",
        ),
        (tr::editor::export::stats::calculating(), "Calculating…"),
        (tr::editor::export::stats::duration(), "Duration"),
        (
            tr::editor::export::stats::estimated_size(),
            "Estimated size",
        ),
        (tr::editor::export::stats::export_time(), "Export time"),
        (tr::editor::export::stats::output(), "Output"),
        (tr::editor::export::stats::refining_size(), "Refining size…"),
        (tr::editor::export::stats::refining_time(), "Refining time…"),
        (tr::editor::export::stats::unavailable(), "Unavailable"),
        (tr::editor::export::task_failed(), "Export task failed"),
        (tr::editor::export::title(), "Export"),
        (
            tr::editor::export::upgrade_message(),
            "This feature requires an upgraded plan",
        ),
        (tr::editor::export::upgrade_title(), "Upgrade required"),
        (
            tr::editor::export::upload_failed(),
            "Failed to upload recording",
        ),
        (tr::editor::modal::cancel_export(), "Cancel export"),
        (
            tr::editor::modal::cancel_export_message(),
            "Are you sure you want to cancel the export?",
        ),
        (tr::editor::modal::cancel_export_title(), "Cancel export?"),
        (tr::editor::modal::keep_exporting(), "Keep exporting"),
        (
            tr::editor::modal::recording_retained(),
            "Recording retained",
        ),
        (tr::editor::tabs::audio::isolation_balanced(), "Balanced"),
        (
            tr::editor::tabs::audio::isolation_balanced_description(),
            "Clearer isolation with natural voice detail.",
        ),
        (tr::editor::tabs::audio::isolation_light(), "Light"),
        (
            tr::editor::tabs::audio::isolation_light_description(),
            "Keep more of your original voice and room sound.",
        ),
        (tr::editor::tabs::audio::isolation_strong(), "Strong"),
        (
            tr::editor::tabs::audio::isolation_strong_description(),
            "More isolation for noisy spaces. May change voice texture.",
        ),
        (tr::editor::tabs::audio::mic_volume(), "Microphone volume"),
        (tr::editor::tabs::audio::mute(), "Mute audio"),
        (tr::editor::tabs::audio::stereo::mono_left(), "Mono L"),
        (tr::editor::tabs::audio::stereo::mono_right(), "Mono R"),
        (tr::editor::tabs::audio::stereo::stereo(), "Stereo"),
        (
            tr::editor::tabs::audio::stereo_mode(),
            "Microphone stereo mode",
        ),
        (
            tr::editor::tabs::audio::studio_sound_description(),
            "Reduces background noise and balances your voice level.",
        ),
        (
            tr::editor::tabs::audio::studio_sound_save_failed(),
            "Could not save the Studio Sound default",
        ),
        (
            tr::editor::tabs::audio::system_volume(),
            "System audio volume",
        ),
        (tr::editor::tabs::audio::title(), "Audio controls"),
        (
            tr::editor::tabs::audio::use_for_new(),
            "Use for new recordings",
        ),
        (
            tr::editor::tabs::camera::advanced_shadow(),
            "Advanced shadow settings",
        ),
        (tr::editor::tabs::camera::background(), "Background"),
        (tr::editor::tabs::camera::blur::heavy(), "Heavy blur"),
        (tr::editor::tabs::camera::blur::light(), "Light blur"),
        (tr::editor::tabs::camera::blur::off(), "Off"),
        (tr::editor::tabs::camera::picture::title(), "Picture"),
        (
            tr::editor::tabs::camera::picture::empty(),
            "Add a picture to show where your camera would be.",
        ),
        (
            tr::editor::tabs::camera::picture::shown(),
            "Shown where your camera would be.",
        ),
        (tr::editor::tabs::camera::picture::add(), "Add picture"),
        (tr::editor::tabs::camera::picture::replace(), "Replace"),
        (tr::editor::tabs::camera::picture::remove(), "Remove"),
        (
            tr::editor::tabs::camera::blur::remove(),
            "Remove background",
        ),
        (tr::editor::tabs::camera::green_screen::blue(), "Blue"),
        (
            tr::editor::tabs::camera::green_screen::description(),
            "Removes a solid green or blue backdrop from behind you.",
        ),
        (tr::editor::tabs::camera::green_screen::green(), "Green"),
        (
            tr::editor::tabs::camera::green_screen::key_color(),
            "Key Color",
        ),
        (
            tr::editor::tabs::camera::green_screen::no_backdrop(),
            "No solid backdrop color found at the edges of the camera.",
        ),
        (
            tr::editor::tabs::camera::green_screen::pick_from_camera(),
            "Pick from Camera",
        ),
        (
            tr::editor::tabs::camera::green_screen::softness(),
            "Softness",
        ),
        (
            tr::editor::tabs::camera::green_screen::spill(),
            "Spill Removal",
        ),
        (
            tr::editor::tabs::camera::green_screen::title(),
            "Green Screen",
        ),
        (
            tr::editor::tabs::camera::green_screen::tolerance(),
            "Tolerance",
        ),
        (tr::editor::tabs::camera::corner_style(), "Corner style"),
        (
            tr::editor::tabs::camera::custom_position(),
            "Custom position (dragged on canvas)",
        ),
        (tr::editor::tabs::camera::hide(), "Hide camera"),
        (
            tr::editor::tabs::camera::keep_size_during_zoom(),
            "Keep original size during zoom",
        ),
        (tr::editor::tabs::camera::mirror(), "Mirror camera"),
        (tr::editor::tabs::camera::position(), "Position"),
        (tr::editor::tabs::camera::reset(), "Reset"),
        (
            tr::editor::tabs::camera::rounded_corners(),
            "Rounded corners",
        ),
        (tr::editor::tabs::camera::shadow(), "Shadow"),
        (tr::editor::tabs::camera::shadow_blur(), "Blur"),
        (tr::editor::tabs::camera::shadow_opacity(), "Opacity"),
        (tr::editor::tabs::camera::shape::source(), "Source"),
        (tr::editor::tabs::camera::shape::square(), "Square"),
        (tr::editor::tabs::camera::shape_label(), "Shape"),
        (
            tr::editor::tabs::camera::size_during_zoom(),
            "Size during zoom",
        ),
        (tr::editor::tabs::camera::size_label(), "Size"),
        (tr::editor::tabs::camera::title(), "Camera"),
        (
            tr::editor::tabs::captions::active_word_highlight(),
            "Active word highlight",
        ),
        (tr::editor::tabs::captions::animation::bounce(), "Bounce"),
        (tr::editor::tabs::captions::animation::none(), "None"),
        (tr::editor::tabs::captions::animation::pop(), "Pop"),
        (tr::editor::tabs::captions::animation_section(), "Animation"),
        (
            tr::editor::tabs::captions::animation_style(),
            "Animation style",
        ),
        (
            tr::editor::tabs::captions::background_color(),
            "Background color",
        ),
        (
            tr::editor::tabs::captions::background_opacity(),
            "Background opacity",
        ),
        (
            tr::editor::tabs::captions::background_settings(),
            "Background settings",
        ),
        (tr::editor::tabs::captions::beta(), "Beta"),
        (tr::editor::tabs::captions::caption_style(), "Caption style"),
        (tr::editor::tabs::captions::delete(), "Delete"),
        (tr::editor::tabs::captions::deleting(), "Deleting..."),
        (
            tr::editor::tabs::captions::download_note(),
            "One time download to your system. All captions are stored locally.",
        ),
        (tr::editor::tabs::captions::fade_duration(), "Fade duration"),
        (tr::editor::tabs::captions::font_family(), "Font family"),
        (tr::editor::tabs::captions::font_settings(), "Font settings"),
        (tr::editor::tabs::captions::font_weight(), "Font weight"),
        (tr::editor::tabs::captions::generate(), "Generate captions"),
        (tr::editor::tabs::captions::generating(), "Generating..."),
        (tr::editor::tabs::captions::highlight::color(), "Color"),
        (tr::editor::tabs::captions::highlight::pill(), "Pill"),
        (
            tr::editor::tabs::captions::highlight_color(),
            "Highlight color",
        ),
        (
            tr::editor::tabs::captions::highlight_note(),
            "This is the first version of captions in Cap. Active word highlighting may be inaccurate in some situations. We're working on a fix for this and it will be released in upcoming versions.",
        ),
        (
            tr::editor::tabs::captions::highlight_style(),
            "Highlight style",
        ),
        (
            tr::editor::tabs::captions::horizontal_position(),
            "Horizontal position",
        ),
        (
            tr::editor::tabs::captions::intel_unavailable(),
            "Parakeet caption models are unavailable on Intel Macs. Whisper models remain available.",
        ),
        (
            tr::editor::tabs::captions::keep_open(),
            "Keep Cap open while the model downloads. Editor reloads will reconnect automatically.",
        ),
        (tr::editor::tabs::captions::language::ar(), "Arabic"),
        (tr::editor::tabs::captions::language::auto(), "Auto detect"),
        (tr::editor::tabs::captions::language::bn(), "Bengali"),
        (tr::editor::tabs::captions::language::de(), "German"),
        (tr::editor::tabs::captions::language::en(), "English"),
        (tr::editor::tabs::captions::language::es(), "Spanish"),
        (tr::editor::tabs::captions::language::fa(), "Persian"),
        (tr::editor::tabs::captions::language::fr(), "French"),
        (tr::editor::tabs::captions::language::gu(), "Gujarati"),
        (tr::editor::tabs::captions::language::he(), "Hebrew"),
        (tr::editor::tabs::captions::language::hi(), "Hindi"),
        (tr::editor::tabs::captions::language::it(), "Italian"),
        (tr::editor::tabs::captions::language::ja(), "Japanese"),
        (tr::editor::tabs::captions::language::ko(), "Korean"),
        (tr::editor::tabs::captions::language::mr(), "Marathi"),
        (tr::editor::tabs::captions::language::nl(), "Dutch"),
        (tr::editor::tabs::captions::language::pa(), "Punjabi"),
        (tr::editor::tabs::captions::language::pl(), "Polish"),
        (tr::editor::tabs::captions::language::pt(), "Portuguese"),
        (tr::editor::tabs::captions::language::ru(), "Russian"),
        (tr::editor::tabs::captions::language::sk(), "Slovak"),
        (tr::editor::tabs::captions::language::ta(), "Tamil"),
        (tr::editor::tabs::captions::language::te(), "Telugu"),
        (tr::editor::tabs::captions::language::tr(), "Turkish"),
        (tr::editor::tabs::captions::language::ur(), "Urdu"),
        (tr::editor::tabs::captions::language::zh(), "Chinese"),
        (tr::editor::tabs::captions::language_label(), "Language"),
        (
            tr::editor::tabs::captions::model::high_accuracy(),
            "High accuracy",
        ),
        (
            tr::editor::tabs::captions::model::high_accuracy_description(),
            "Larger download, higher accuracy",
        ),
        (tr::editor::tabs::captions::model::medium(), "Medium"),
        (
            tr::editor::tabs::captions::model::medium_description(),
            "Slower, more accurate",
        ),
        (
            tr::editor::tabs::captions::model::recommended(),
            "Recommended",
        ),
        (
            tr::editor::tabs::captions::model::nano_description(),
            "Fast captions on Apple silicon",
        ),
        (
            tr::editor::tabs::captions::model::parakeet_description(),
            "25 European languages",
        ),
        (tr::editor::tabs::captions::model::small(), "Small"),
        (
            tr::editor::tabs::captions::model::small_description(),
            "Smallest download",
        ),
        (tr::editor::tabs::captions::model_label(), "Model"),
        (tr::editor::tabs::captions::new_caption(), "New caption"),
        (
            tr::editor::tabs::captions::model_updated(),
            "Parakeet update available",
        ),
        (
            tr::editor::tabs::captions::model_updated_description(),
            "Update Parakeet to improve captions on short recordings.",
        ),
        (tr::editor::tabs::captions::position(), "Position"),
        (tr::editor::tabs::captions::preset::classic(), "Classic"),
        (
            tr::editor::tabs::captions::preset::classic_description(),
            "Clean text on a solid rounded background.",
        ),
        (tr::editor::tabs::captions::preset::highlight(), "Highlight"),
        (
            tr::editor::tabs::captions::preset::highlight_description(),
            "Bold caps with a pill behind the active word.",
        ),
        (tr::editor::tabs::captions::preset::karaoke(), "Karaoke"),
        (
            tr::editor::tabs::captions::preset::karaoke_description(),
            "Words light up in sync with speech.",
        ),
        (tr::editor::tabs::captions::preset::minimal(), "Minimal"),
        (
            tr::editor::tabs::captions::preset::minimal_description(),
            "Subtle outlined text with no background.",
        ),
        (tr::editor::tabs::captions::preset::pop(), "Pop"),
        (
            tr::editor::tabs::captions::preset::pop_description(),
            "Playful caps that pop in with a vibrant accent.",
        ),
        (tr::editor::tabs::captions::preset::soft(), "Soft"),
        (
            tr::editor::tabs::captions::preset::soft_description(),
            "Rounded charcoal card that matches the keys.",
        ),
        (
            tr::editor::tabs::captions::refining_word_timings(),
            "Refining word timings…",
        ),
        (
            tr::editor::tabs::captions::regenerate(),
            "Regenerate captions",
        ),
        (
            tr::editor::tabs::captions::reset_position(),
            "Reset position",
        ),
        (tr::editor::tabs::captions::show_existing(), "Show captions"),
        (
            tr::editor::tabs::captions::show_filler_words(),
            "Show filler words",
        ),
        (tr::editor::tabs::captions::size_label(), "Size"),
        (tr::editor::tabs::captions::style(), "Style"),
        (tr::editor::tabs::captions::text_color(), "Text color"),
        (tr::editor::tabs::captions::title(), "Captions"),
        (tr::editor::tabs::captions::uppercase(), "Uppercase"),
        (
            tr::editor::tabs::captions::vertical_position(),
            "Vertical position",
        ),
        (tr::editor::tabs::corner::rounded(), "Rounded"),
        (tr::editor::tabs::corner::squircle(), "Squircle"),
        (tr::editor::tabs::padding::even(), "Even"),
        (tr::editor::tabs::padding::proportional(), "Proportional"),
        (
            tr::editor::tabs::cursor::follow_hover(),
            "Follow hover highlights",
        ),
        (tr::editor::tabs::cursor::friction(), "Friction"),
        (tr::editor::tabs::cursor::hide_when_idle(), "Hide when idle"),
        (
            tr::editor::tabs::cursor::inactivity_delay(),
            "Inactivity delay",
        ),
        (tr::editor::tabs::cursor::mass(), "Mass"),
        (
            tr::editor::tabs::cursor::movement_style(),
            "Cursor movement style",
        ),
        (tr::editor::tabs::cursor::show(), "Show cursor"),
        (tr::editor::tabs::cursor::size_label(), "Size"),
        (
            tr::editor::tabs::cursor::smooth_movement(),
            "Smooth movement",
        ),
        (tr::editor::tabs::cursor::style::fast(), "Fast"),
        (
            tr::editor::tabs::cursor::style::fast_description(),
            "Snappy, close tracking",
        ),
        (tr::editor::tabs::cursor::style::mellow(), "Mellow"),
        (
            tr::editor::tabs::cursor::style::mellow_description(),
            "Balanced, natural movement",
        ),
        (tr::editor::tabs::cursor::style::slow(), "Slow"),
        (
            tr::editor::tabs::cursor::style::slow_description(),
            "Long, drifting movement",
        ),
        (tr::editor::tabs::cursor::style::smooth(), "Smooth"),
        (
            tr::editor::tabs::cursor::style::smooth_description(),
            "Soft, floaty movement",
        ),
        (tr::editor::tabs::cursor::style_label(), "Cursor style"),
        (
            tr::editor::tabs::cursor::svg_cursors(),
            "High quality SVG cursors",
        ),
        (tr::editor::tabs::cursor::tension(), "Tension"),
        (tr::editor::tabs::cursor::tilt(), "Tilt"),
        (tr::editor::tabs::keyboard::animation(), "Animation"),
        (
            tr::editor::tabs::keyboard::background_color(),
            "Background color",
        ),
        (
            tr::editor::tabs::keyboard::background_opacity(),
            "Background opacity",
        ),
        (
            tr::editor::tabs::keyboard::background_settings(),
            "Background settings",
        ),
        (tr::editor::tabs::keyboard::behavior(), "Behavior"),
        (tr::editor::tabs::keyboard::beta(), "Beta"),
        (
            tr::editor::tabs::keyboard::changed_during_generation(),
            "The timeline or keyboard settings changed during generation. Try again.",
        ),
        (
            tr::editor::tabs::keyboard::empty_description(),
            "Click \"Generate Keyboard Segments\" to create segments from recorded keyboard presses.",
        ),
        (
            tr::editor::tabs::keyboard::empty_title(),
            "No keyboard segments yet.",
        ),
        (tr::editor::tabs::keyboard::fade_duration(), "Fade duration"),
        (tr::editor::tabs::keyboard::font_family(), "Font family"),
        (tr::editor::tabs::keyboard::font_settings(), "Font settings"),
        (tr::editor::tabs::keyboard::font_weight(), "Font weight"),
        (
            tr::editor::tabs::keyboard::generate(),
            "Generate keyboard segments",
        ),
        (
            tr::editor::tabs::keyboard::generating(),
            "Generating Keyboard Segments...",
        ),
        (
            tr::editor::tabs::keyboard::grouping_threshold(),
            "Grouping threshold",
        ),
        (
            tr::editor::tabs::keyboard::linger_duration(),
            "Linger duration",
        ),
        (
            tr::editor::tabs::keyboard::no_presses(),
            "No recorded keyboard presses were found.",
        ),
        (
            tr::editor::tabs::keyboard::no_shortcuts(),
            "No shortcuts were pressed in this recording.",
        ),
        (
            tr::editor::tabs::keyboard::kept_edits(),
            "Your edits to the recorded keys are kept. Regenerate to apply this change to them.",
        ),
        (tr::editor::tabs::keyboard::show_shortcuts(), "Shortcuts"),
        (tr::editor::tabs::keyboard::show_all_keys(), "All keys"),
        (
            tr::editor::tabs::keyboard::show_shortcuts_hint(),
            "Shows key combos such as ⌘C. Typing stays hidden.",
        ),
        (
            tr::editor::tabs::keyboard::show_all_keys_hint(),
            "Shows shortcuts and everything you type.",
        ),
        (
            tr::editor::tabs::keyboard::permission_action(),
            "Show me how",
        ),
        (
            tr::editor::tabs::keyboard::permission_body(),
            "Give Cap your OK so your next recordings include the keys you press.",
        ),
        (
            tr::editor::tabs::keyboard::permission_title(),
            "Keystrokes aren't being recorded",
        ),
        (tr::editor::tabs::keyboard::position(), "Position"),
        (
            tr::editor::tabs::keyboard::regenerate(),
            "Regenerate keyboard segments",
        ),
        (
            tr::editor::tabs::keyboard::show_modifiers(),
            "Show modifiers",
        ),
        (
            tr::editor::tabs::keyboard::show_special_keys(),
            "Show special keys",
        ),
        (tr::editor::tabs::keyboard::size_label(), "Size"),
        (tr::editor::tabs::keyboard::text_color(), "Text color"),
        (
            tr::editor::tabs::keyboard::timeline_unavailable(),
            "The project timeline is unavailable.",
        ),
        (
            tr::editor::tabs::keyboard::timeline_unreadable(),
            "The project timeline could not be read.",
        ),
        (tr::editor::tabs::keyboard::title(), "Show keyboard"),
        (tr::editor::tabs::keyboard::uppercase(), "Uppercase"),
        (tr::editor::tabs::position::bottom_center(), "Bottom center"),
        (tr::editor::tabs::position::bottom_left(), "Bottom left"),
        (tr::editor::tabs::position::bottom_right(), "Bottom right"),
        (tr::editor::tabs::position::manual(), "Manual"),
        (tr::editor::tabs::position::top_center(), "Top center"),
        (tr::editor::tabs::position::top_left(), "Top left"),
        (tr::editor::tabs::position::middle_left(), "Middle left"),
        (tr::editor::tabs::position::center(), "Center"),
        (tr::editor::tabs::position::middle_right(), "Middle right"),
        (tr::editor::tabs::position::top_right(), "Top right"),
        (
            tr::editor::tabs::sync::auto_description(),
            "Cap calculated these offsets automatically to keep audio in sync with the video. Adjust them if anything still sounds off.",
        ),
        (tr::editor::tabs::sync::auto_synced(), "Auto-synced"),
        (tr::editor::tabs::sync::camera(), "Camera offset"),
        (
            tr::editor::tabs::sync::description(),
            "Fine-tune source offsets if audio or camera drifts out of sync with the screen recording.",
        ),
        (tr::editor::tabs::sync::microphone(), "Microphone offset"),
        (
            tr::editor::tabs::sync::system_audio(),
            "System audio offset",
        ),
        (tr::editor::tabs::sync::title(), "Sync"),
        (tr::editor::tabs::weight::bold(), "Bold"),
        (tr::editor::tabs::weight::medium(), "Medium"),
        (tr::editor::tabs::weight::normal(), "Normal"),
        (tr::editor::timeline::add_shot(), "Add shot"),
        (tr::editor::timeline::empty::add_audio(), "Add audio"),
        (tr::editor::timeline::empty::add_scene(), "Add scene"),
        (
            tr::editor::timeline::empty::audio(),
            "Add background music or import your own audio",
        ),
        (tr::editor::timeline::empty::captions(), "No captions"),
        (
            tr::editor::timeline::empty::keyboard(),
            "No keyboard events",
        ),
        (
            tr::editor::timeline::empty::scene(),
            "Switch layouts between your screen and camera",
        ),
        (tr::editor::timeline::paused(), "Paused"),
        (
            tr::editor::timeline::picker::audio(),
            "Add background music or import your own audio.",
        ),
        (
            tr::editor::timeline::picker::caption(),
            "Auto-transcribe your recording into on-screen subtitles.",
        ),
        (
            tr::editor::timeline::picker::clip(),
            "Your recorded screen footage.",
        ),
        (
            tr::editor::timeline::picker::image(),
            "Add an image to your recording.",
        ),
        (
            tr::editor::timeline::picker::keyboard(),
            "Display key presses on screen as you type.",
        ),
        (
            tr::editor::timeline::picker::mask(),
            "Blur or black out private areas of the screen.",
        ),
        (
            tr::editor::timeline::picker::scene(),
            "Switch layouts between your screen and camera.",
        ),
        (
            tr::editor::timeline::picker::scene_unavailable(),
            "Record with a camera to use scenes.",
        ),
        (
            tr::editor::timeline::picker::style(),
            "Change background, camera and cursor settings over time.",
        ),
        (
            tr::editor::timeline::picker::text_overlay(),
            "Add custom text overlays and titles to the canvas.",
        ),
        (
            tr::editor::timeline::picker::three_d(),
            "Tilt the scene in 3D perspective.",
        ),
        (
            tr::editor::timeline::picker::zoom(),
            "Smooth zoom-ins that follow the action.",
        ),
        (
            tr::editor::timeline::remove::audio(),
            "Remove the Audio track.",
        ),
        (
            tr::editor::timeline::remove::captions(),
            "Remove the Captions track.",
        ),
        (
            tr::editor::timeline::remove::clip(),
            "Remove the Clip track.",
        ),
        (
            tr::editor::timeline::remove::image(),
            "Remove the Image track.",
        ),
        (
            tr::editor::timeline::remove::keyboard(),
            "Remove the Keyboard track.",
        ),
        (
            tr::editor::timeline::remove::mask(),
            "Remove the Mask track.",
        ),
        (
            tr::editor::timeline::remove::scene(),
            "Remove the Scene track.",
        ),
        (
            tr::editor::timeline::remove::style(),
            "Remove the Style track.",
        ),
        (
            tr::editor::timeline::remove::text_track(),
            "Remove the Text track.",
        ),
        (
            tr::editor::timeline::remove::three_d(),
            "Remove the 3D track.",
        ),
        (
            tr::editor::timeline::remove::zoom(),
            "Remove the Zoom track.",
        ),
        (tr::editor::timeline::scene::camera_only(), "Camera only"),
        (tr::editor::timeline::scene::default(), "Default"),
        (tr::editor::timeline::scene::floating(), "Floating"),
        (tr::editor::timeline::scene::hide_camera(), "Hide camera"),
        (tr::editor::timeline::scene::split_screen(), "Split screen"),
        (tr::editor::timeline::segment::audio(), "Audio"),
        (
            tr::editor::timeline::segment::automatic_zoom(),
            "Automatic Zoom",
        ),
        (tr::editor::timeline::segment::caption(), "Caption"),
        (tr::editor::timeline::segment::clip(), "Clip"),
        (tr::editor::timeline::segment::canvas(), "Canvas"),
        (
            tr::editor::timeline::segment::cursor_hidden(),
            "Cursor hidden",
        ),
        (tr::editor::timeline::segment::highlight(), "Highlight"),
        (tr::editor::timeline::segment::label(), "Label"),
        (tr::editor::timeline::segment::manual_zoom(), "Manual Zoom"),
        (tr::editor::timeline::segment::muted(), "Muted"),
        (tr::editor::timeline::segment::sensitive(), "Sensitive"),
        (tr::editor::timeline::track::audio(), "Audio"),
        (tr::editor::timeline::track::captions(), "Captions"),
        (tr::editor::timeline::track::clip(), "Clip"),
        (tr::editor::timeline::track::image(), "Image"),
        (tr::editor::timeline::track::keyboard(), "Keyboard"),
        (tr::editor::timeline::track::mask(), "Mask"),
        (tr::editor::timeline::track::scene(), "Scene"),
        (tr::editor::timeline::track::style(), "Style"),
        (tr::editor::timeline::track::text_track(), "Text"),
        (tr::editor::timeline::track::video(), "Video"),
        (tr::editor::timeline::track::zoom(), "Zoom"),
        (tr::editor::window::add_track::button(), "Add track"),
        (
            tr::editor::window::add_track::hide_3d(),
            "Hide the 3D track.",
        ),
        (
            tr::editor::window::add_track::hint(),
            "Choose a track to add to your timeline.",
        ),
        (tr::editor::window::aspect::auto(), "Auto"),
        (tr::editor::window::aspect::classic(), "Classic"),
        (tr::editor::window::aspect::classic_ratio(), "Classic ⋅4:3"),
        (tr::editor::window::aspect::square(), "Square"),
        (tr::editor::window::aspect::square_ratio(), "Square ⋅1:1"),
        (tr::editor::window::aspect::tall(), "Tall"),
        (tr::editor::window::aspect::tall_ratio(), "Tall ⋅3:4"),
        (tr::editor::window::aspect::tooltip(), "Aspect ratio"),
        (tr::editor::window::aspect::vertical(), "Vertical"),
        (
            tr::editor::window::aspect::vertical_ratio(),
            "Vertical ⋅9:16",
        ),
        (tr::editor::window::aspect::wide(), "Wide"),
        (tr::editor::window::aspect::wide_ratio(), "Wide ⋅16:9"),
        (tr::editor::window::audio_filter(), "Audio"),
        (
            tr::editor::window::audio_import::no_extension(),
            "Audio file has no extension",
        ),
        (
            tr::editor::window::audio_segment_changed(),
            "This audio segment changed. Select it and choose a replacement again.",
        ),
        (
            tr::editor::window::blank_start::title(),
            "This project is empty",
        ),
        (
            tr::editor::window::blank_start::body(),
            "Drop a clip here, import one, or record something new.",
        ),
        (
            tr::editor::window::blank_start::drop_here(),
            "Drop to add it",
        ),
        (
            tr::editor::window::blank_start::drop_failed(),
            "That sound file could not be added",
        ),
        (
            tr::editor::window::blank_start::drop_unsupported(),
            "Drop a video, image or sound file to add it",
        ),
        (
            tr::editor::window::busy::clip_import(),
            "Wait for the clip import to finish before closing or deleting this recording.",
        ),
        (
            tr::editor::window::busy::export(),
            "Wait for the export or its cancellation to finish before closing or deleting this recording.",
        ),
        (
            tr::editor::window::busy::opening(),
            "Wait for the recording to finish opening before deleting it.",
        ),
        (tr::editor::window::camera3d_lane::add_shot(), "+ Add shot"),
        (
            tr::editor::window::camera3d_lane::auto_scene(),
            "Auto scene",
        ),
        (
            tr::editor::window::camera3d_lane::how_many(),
            "How many shots?",
        ),
        (
            tr::editor::window::camera3d_lane::prompt(),
            "Add cinematic 3D shots to your recording",
        ),
        (tr::editor::window::clip_menu::delete(), "Delete clip"),
        (
            tr::editor::window::clip_menu::delete_only_clip(),
            "Can't delete the only clip",
        ),
        (tr::editor::window::clip_menu::hide_cursor(), "Hide cursor"),
        (
            tr::editor::window::clip_menu::hide_cursor_description(),
            "Fades out while this clip plays",
        ),
        (tr::editor::window::clip_menu::keep_pitch(), "Keep pitch"),
        (tr::editor::window::clip_menu::match_speed(), "Match speed"),
        (
            tr::editor::window::clip_menu::merge_next(),
            "Merge with next clip",
        ),
        (
            tr::editor::window::clip_menu::merge_previous(),
            "Merge with previous clip",
        ),
        (tr::editor::window::clip_menu::mute(), "Mute"),
        (tr::editor::window::clip_menu::mute_clip(), "Mute clip"),
        (
            tr::editor::window::clip_menu::mute_clip_description(),
            "Silence this clip's audio",
        ),
        (tr::editor::window::clip_menu::rename(), "Rename clip"),
        (tr::editor::window::clip_menu::split(), "Split at playhead"),
        (
            tr::editor::window::clip_menu::split_hint(),
            "Move the playhead into this clip",
        ),
        (tr::editor::window::clip_menu::volume(), "Volume"),
        (tr::editor::window::crop(), "Crop"),
        (tr::editor::window::crop_tooltip(), "Crop video"),
        (tr::editor::window::frame::add_tooltip(), "Add a frame"),
        (tr::editor::window::frame::browser(), "Browser"),
        (
            tr::editor::window::frame::browser_description(),
            "Browser chrome with address bar",
        ),
        (tr::editor::window::frame::button(), "Frame"),
        (tr::editor::window::frame::dark(), "Dark"),
        (
            tr::editor::window::frame::global(),
            "Global frame · Applies wherever Style inherits background.",
        ),
        (tr::editor::window::frame::heading(), "Frame"),
        (tr::editor::window::frame::light(), "Light"),
        (
            tr::editor::window::frame::macbook_description(),
            "Laptop bezel around the recording",
        ),
        (
            tr::editor::window::frame::macos_description(),
            "Window chrome with traffic lights",
        ),
        (tr::editor::window::frame::none(), "None"),
        (
            tr::editor::window::frame::none_description(),
            "Show the recording as-is",
        ),
        (
            tr::editor::window::frame::style_changed(),
            "This Style changed. Close and reopen Frame.",
        ),
        (tr::editor::window::frame::theme(), "Theme"),
        (tr::editor::window::frame::title(), "Title"),
        (tr::editor::window::frame::url(), "URL"),
        (
            tr::editor::window::frame::window_title_placeholder(),
            "Window title",
        ),
        (
            tr::editor::window::frame::windows_description(),
            "Title bar with window controls",
        ),
        (
            tr::editor::window::header::delete_recording(),
            "Delete recording",
        ),
        (tr::editor::window::header::export(), "Export"),
        (
            tr::editor::window::header::open_bundle(),
            "Open recording bundle",
        ),
        (tr::editor::window::header::presets(), "Presets"),
        (
            tr::editor::transcript::add_caption(),
            "Add caption at playhead",
        ),
        (
            tr::editor::transcript::captions_offer(),
            "Add captions to your video?",
        ),
        (tr::editor::transcript::captions_offer_add(), "Add captions"),
        (tr::editor::transcript::captions_offer_dismiss(), "Not now"),
        (tr::editor::transcript::captions_saved(), "Captions saved"),
        (tr::editor::transcript::cleanup(), "Clean up"),
        (
            tr::editor::transcript::cleanup_tooltip(),
            "Remove filler words and shorten pauses",
        ),
        (tr::editor::transcript::delete_matches(), "Delete all"),
        (
            tr::editor::transcript::download_captions(),
            "Download captions",
        ),
        (tr::editor::transcript::download_srt(), "SubRip (.srt)"),
        (tr::editor::transcript::download_vtt(), "WebVTT (.vtt)"),
        (
            tr::editor::transcript::delete_matches_tooltip(),
            "Cut every match from the video",
        ),
        (
            tr::editor::transcript::empty_description(),
            "Transcribe this recording on this computer, then edit the video by editing its text.",
        ),
        (tr::editor::transcript::empty_title(), "No transcript yet"),
        (
            tr::editor::transcript::fillers::discourse(),
            "Filler phrases",
        ),
        (
            tr::editor::transcript::fillers::discourse_hint(),
            "like, you know, so",
        ),
        (
            tr::editor::transcript::fillers::false_start(),
            "False starts",
        ),
        (
            tr::editor::transcript::fillers::false_start_hint(),
            "we should, we need",
        ),
        (tr::editor::transcript::fillers::hesitation(), "Hesitations"),
        (
            tr::editor::transcript::fillers::hesitation_hint(),
            "um, uh, hmm",
        ),
        (tr::editor::transcript::fillers::keep(), "Keep this one"),
        (tr::editor::transcript::fillers::listen(), "Listen"),
        (
            tr::editor::transcript::fillers::none(),
            "No filler words left in these categories",
        ),
        (tr::editor::transcript::fillers::remove(), "Remove this one"),
        (
            tr::editor::transcript::fillers::repetition(),
            "Repeated words",
        ),
        (
            tr::editor::transcript::fillers::repetition_hint(),
            "the the, I I",
        ),
        (tr::editor::transcript::fillers::title(), "Filler words"),
        (
            tr::editor::transcript::edit_hint(),
            "Enter to save, Esc to cancel, Tab for the next word",
        ),
        (
            tr::editor::transcript::hint(),
            "Click a word to jump to it, double-click to fix it. Select words and press Delete to cut them from the video.",
        ),
        (tr::editor::transcript::next_match(), "Next match"),
        (
            tr::editor::transcript::no_audio(),
            "This recording has no audio to transcribe.",
        ),
        (
            tr::editor::transcript::no_speech(),
            "No speech found in this recording",
        ),
        (tr::editor::transcript::pauses::apply(), "Shorten"),
        (tr::editor::transcript::pauses::keep(), "Shorten to"),
        (
            tr::editor::transcript::pauses::longer_than(),
            "Pauses longer than",
        ),
        (
            tr::editor::transcript::pauses::none(),
            "No pauses that long",
        ),
        (tr::editor::transcript::pauses::title(), "Pauses"),
        (tr::editor::transcript::previous_match(), "Previous match"),
        (
            tr::editor::transcript::restore_blocked(),
            "This part was cut on the timeline. Use Undo or drag the clip edge to bring it back.",
        ),
        (
            tr::editor::transcript::restore_transition(),
            "Remove the transition next to this cut to restore it.",
        ),
        (tr::editor::transcript::search(), "Find"),
        (tr::editor::transcript::search_none(), "No matches"),
        (
            tr::editor::transcript::search_placeholder(),
            "Find in transcript",
        ),
        (
            tr::editor::transcript::skipped_last_clip(),
            "The last clip cannot be cut away.",
        ),
        (tr::editor::transcript::title(), "Transcript"),
        (tr::editor::transcript::transcribe(), "Transcribe"),
        (tr::editor::transcript::transcribing(), "Transcribing…"),
        (
            tr::editor::window::image::changed(),
            "This image changed while choosing a replacement. Select it and try again.",
        ),
        (tr::editor::window::image::filter(), "Images"),
        (
            tr::editor::window::image::recording_unavailable(),
            "The recording is no longer available for this image. Please reopen the project.",
        ),
        (
            tr::editor::window::no_room_for_3d_shot(),
            "No room for another 3D shot",
        ),
        (
            tr::editor::window::no_room_for_caption(),
            "No room for another caption here",
        ),
        (
            tr::editor::window::no_room_for_key(),
            "No room for another key press here",
        ),
        (tr::editor::timeline::empty::add_key(), "Add keystrokes"),
        (
            tr::editor::timeline::empty::keyboard_shortcuts(),
            "Showing shortcuts only",
        ),
        (
            tr::editor::timeline::empty::show_all_keys(),
            "Show all keys",
        ),
        (
            tr::editor::timeline::empty::keyboard_recorded(),
            "Recorded keys aren't shown",
        ),
        (tr::editor::timeline::empty::show_keys(), "Show keys"),
        (
            tr::editor::window::open::damaged(),
            "This recording's video tracks could not be opened. The bundle looks damaged.",
        ),
        (
            tr::editor::window::open::failed(),
            "This recording could not be opened",
        ),
        (
            tr::editor::window::open::no_segments(),
            "Recording has no segments. It may need to be recovered first.",
        ),
        (
            tr::editor::window::open::not_studio(),
            "Cannot edit non-studio recordings",
        ),
        (tr::editor::window::presets::apply(), "Apply"),
        (tr::editor::window::presets::create(), "Create"),
        (
            tr::editor::window::presets::create_new(),
            "Create new preset",
        ),
        (tr::editor::window::presets::create_title(), "Create preset"),
        (tr::editor::window::presets::default(), "Default"),
        (tr::editor::window::presets::default_badge(), "Default"),
        (tr::editor::window::presets::delete(), "Delete"),
        (tr::editor::window::presets::delete_title(), "Delete preset"),
        (
            tr::editor::window::presets::name_placeholder(),
            "Preset name",
        ),
        (
            tr::editor::window::presets::none_saved(),
            "No saved presets",
        ),
        (tr::editor::window::presets::rename(), "Rename"),
        (tr::editor::window::presets::rename_title(), "Rename preset"),
        (
            tr::editor::window::presets::save_settings(),
            "Save settings to preset",
        ),
        (tr::editor::window::presets::set_default(), "Set as default"),
        (tr::editor::window::preview::full(), "Full"),
        (tr::editor::window::preview::half(), "Half"),
        (tr::editor::window::preview::label(), "Preview quality"),
        (
            tr::editor::window::preview::tooltip(),
            "How sharp the preview draws while you edit. It never changes your export.",
        ),
        (tr::editor::window::preview::quarter(), "Quarter"),
        (tr::editor::window::redo(), "Redo"),
        (tr::editor::window::text_menu::copy_style(), "Copy style"),
        (
            tr::editor::window::text_menu::copy_style_first(),
            "Copy a style first",
        ),
        (
            tr::editor::window::text_menu::delete_segment(),
            "Delete text segment",
        ),
        (
            tr::editor::window::text_menu::delete_segments(),
            "Delete text segments",
        ),
        (tr::editor::window::text_menu::paste_style(), "Paste style"),
        (
            tr::editor::window::text_menu::paste_style_all(),
            "Paste style to all selected",
        ),
        (tr::editor::window::text_menu::untitled(), "Text"),
        (tr::editor::window::title::not_saved(), "Title not saved"),
        (tr::editor::window::track::clear_all(), "Clear all"),
        (tr::editor::window::track::delete(), "Delete"),
        (
            tr::editor::window::transport::play_pause(),
            "Play/pause video",
        ),
        (tr::editor::window::transport::pointer(), "Pointer"),
        (tr::editor::window::transport::speed(), "Preview speed"),
        (tr::editor::window::transport::split(), "Split"),
        (tr::editor::markers::title(), "Markers"),
        (tr::editor::markers::add(), "Add marker"),
        (tr::editor::markers::previous(), "Previous marker"),
        (tr::editor::markers::next(), "Next marker"),
        (tr::editor::markers::edit(), "Edit marker"),
        (tr::editor::markers::delete(), "Delete marker"),
        (tr::editor::markers::done(), "Done"),
        (tr::editor::markers::split(), "Split clips at markers"),
        (tr::editor::markers::list(), "Show all markers"),
        (
            tr::editor::markers::mode_tooltip(),
            "Click the timeline to add a marker. Esc to finish.",
        ),
        (
            tr::editor::markers::empty(),
            "No markers yet. Press M to mark the playhead, or add markers while you record.",
        ),
        (
            tr::editor::window::transport::split_tooltip(),
            "Click a segment to split. Esc to finish.",
        ),
        (tr::editor::window::transport::enhance(), "Enhance"),
        (tr::editor::window::transport::enhance_on(), "On"),
        (tr::editor::window::transport::enhance_off(), "Off"),
        (
            tr::editor::window::transport::enhance_card_body(),
            "Uses an AI model to sharpen small text and fine detail in every frame, so your video stays crisp when it is zoomed in or scaled down.",
        ),
        (
            tr::editor::window::transport::enhance_card_export(),
            "Applies to your export, which can take a little longer.",
        ),
        (
            tr::editor::window::transport::enhance_card_local(),
            "Runs on this computer, so nothing is uploaded.",
        ),
        (
            tr::editor::window::transport::enhance_card_preview(),
            "Pause the video to see it in the preview.",
        ),
        (
            tr::editor::window::timeline_menu::clear_range(),
            "Clear in and out",
        ),
        (
            tr::editor::window::timeline_menu::delete_range(),
            "Delete range",
        ),
        (
            tr::editor::window::timeline_menu::delete_selected(),
            "Delete selected",
        ),
        (tr::editor::window::timeline_menu::mark_in(), "Mark in"),
        (tr::editor::window::timeline_menu::mark_out(), "Mark out"),
        (
            tr::editor::window::timeline_menu::playhead_hint(),
            "Move the playhead into a clip",
        ),
        (
            tr::editor::window::timeline_menu::refused_everything(),
            "That would cut the whole video.",
        ),
        (
            tr::editor::window::timeline_menu::refused_hold(),
            "A fullscreen text card holds part of that range.",
        ),
        (
            tr::editor::window::timeline_menu::refused_transition(),
            "That range touches a transition. Remove the transition first.",
        ),
        (
            tr::editor::window::timeline_menu::trim_end(),
            "Trim end to playhead",
        ),
        (
            tr::editor::window::timeline_menu::trim_start(),
            "Trim start to playhead",
        ),
        (
            tr::editor::window::timeline_menu::zoom_to_fit(),
            "Zoom to fit",
        ),
        (
            tr::editor::window::timeline_menu::zoom_to_range(),
            "Zoom to range",
        ),
        (tr::editor::window::transport::select(), "Select"),
        (
            tr::editor::window::transport::select_tooltip(),
            "Drag to select. Esc to finish.",
        ),
        (tr::editor::window::transport::zoom_in(), "Zoom in"),
        (tr::editor::window::transport::zoom_out(), "Zoom out"),
        (tr::editor::window::undo(), "Undo"),
        (tr::editor::window::zoom_lane::generate(), "Generate"),
        (tr::editor::window::zoom_lane::generating(), "Generating…"),
        (
            tr::editor::window::zoom_lane::no_clicks(),
            "No clicks found to zoom into. Drag across the lane to add one.",
        ),
        (
            tr::editor::window::zoom_lane::prompt(),
            "Add zooms automatically",
        ),
        (tr::ui::coming_soon(), "Coming soon"),
        (tr::ui::caption::close(), "Close"),
        (tr::ui::caption::maximize(), "Maximize"),
        (tr::ui::caption::minimize(), "Minimize"),
        (tr::ui::caption::restore(), "Restore Down"),
        (tr::ui::selection::delete(), "Delete"),
        (tr::ui::selection::done(), "Done"),
        (tr::editor::export::turbo::title(), "Turbo export"),
        (
            tr::editor::export::turbo::description(),
            "Finishes exports much faster by using more of your computer's power",
        ),
        (
            tr::editor::export::turbo::warning(),
            "Other apps may feel a little slower until the export finishes.",
        ),
        (tr::editor::window::clip_menu::transition(), "Transition"),
        (tr::editor::window::clip_menu::transition_none(), "None"),
        (tr::editor::window::transition::title(), "Transition"),
        (tr::editor::window::transition::add(), "Add transition"),
        (tr::editor::window::transition::duration(), "Duration"),
        (tr::editor::window::transition::seconds_unit(), "s"),
        (
            tr::editor::window::transition::remove(),
            "Remove transition",
        ),
        (
            tr::editor::window::transition::cross_fade(),
            "Cross dissolve",
        ),
        (
            tr::editor::window::transition::fade_through_black(),
            "Dip to black",
        ),
        (
            tr::editor::window::transition::fade_through_white(),
            "Dip to white",
        ),
        (tr::editor::window::transition::push_left(), "Push left"),
        (tr::editor::window::transition::push_right(), "Push right"),
        (tr::editor::window::transition::push_up(), "Push up"),
        (tr::editor::window::transition::push_down(), "Push down"),
        (tr::editor::window::transition::wipe_left(), "Wipe left"),
        (tr::editor::window::transition::wipe_right(), "Wipe right"),
        (tr::editor::window::transition::wipe_up(), "Wipe up"),
        (tr::editor::window::transition::wipe_down(), "Wipe down"),
        (tr::editor::window::transition::zoom(), "Zoom"),
        (tr::editor::timeline::title(), "Timeline"),
        (
            tr::editor::window::clip_menu::merge_blocker::edge(),
            "No clip on that side",
        ),
        (
            tr::editor::window::clip_menu::merge_blocker::different_recording(),
            "Different recording",
        ),
        (
            tr::editor::window::clip_menu::merge_blocker::gap(),
            "Footage was cut between them",
        ),
        (
            tr::editor::window::clip_menu::merge_blocker::speed(),
            "Match the clip speeds first",
        ),
        (
            tr::editor::tabs::font::system_sans_serif(),
            "System Sans-Serif",
        ),
        (tr::editor::tabs::font::system_serif(), "System Serif"),
        (
            tr::editor::tabs::font::system_monospace(),
            "System Monospace",
        ),
        (tr::ui::selection::select_all(), "Select all"),
        (
            tr::editor::tabs::audio::voice_eq::apply_all(),
            "Apply to all clips",
        ),
        (tr::editor::tabs::audio::voice_eq::band_high(), "High"),
        (
            tr::editor::tabs::audio::voice_eq::band_high_mid(),
            "High-mid",
        ),
        (tr::editor::tabs::audio::voice_eq::band_low(), "Low"),
        (tr::editor::tabs::audio::voice_eq::band_low_cut(), "Low cut"),
        (tr::editor::tabs::audio::voice_eq::band_low_mid(), "Low-mid"),
        (tr::editor::tabs::audio::voice_eq::declick(), "De-click"),
        (
            tr::editor::tabs::audio::voice_eq::declick_description(),
            "Repairs mouth clicks and crackle and leaves the rest of your voice untouched.",
        ),
        (tr::editor::tabs::audio::voice_eq::declick_light(), "Light"),
        (tr::editor::tabs::audio::voice_eq::declick_off(), "Off"),
        (
            tr::editor::tabs::audio::voice_eq::declick_strong(),
            "Strong",
        ),
        (
            tr::editor::tabs::audio::voice_eq::description(),
            "Shape your microphone's tone. What you hear here is what exports.",
        ),
        (tr::editor::tabs::audio::voice_eq::frequency(), "Frequency"),
        (tr::editor::tabs::audio::voice_eq::gain(), "Gain"),
        (
            tr::editor::tabs::audio::voice_eq::graph_hint(),
            "Drag a point to shape the sound. Scroll over a point to widen or narrow it, and double-click to reset it.",
        ),
        (
            tr::editor::tabs::audio::voice_eq::low_cut_description(),
            "Removes rumble and handling noise below the cutoff.",
        ),
        (tr::editor::tabs::audio::voice_eq::off(), "Off"),
        (tr::editor::tabs::audio::voice_eq::preset_bright(), "Bright"),
        (
            tr::editor::tabs::audio::voice_eq::preset_broadcast(),
            "Broadcast",
        ),
        (tr::editor::tabs::audio::voice_eq::preset_clear(), "Clear"),
        (tr::editor::tabs::audio::voice_eq::preset_custom(), "Custom"),
        (
            tr::editor::tabs::audio::voice_eq::preset_natural(),
            "Natural",
        ),
        (tr::editor::tabs::audio::voice_eq::preset_warm(), "Warm"),
        (tr::editor::tabs::audio::voice_eq::q(), "Q"),
        (
            tr::editor::tabs::audio::voice_eq::scope_all(),
            "Editing all clips",
        ),
        (
            tr::editor::tabs::audio::voice_eq::scope_all_hint(),
            "Select a clip in the timeline to tune it on its own.",
        ),
        (
            tr::editor::tabs::audio::voice_eq::scope_mixed(),
            "Clips have different settings. A change here applies to all of them.",
        ),
        (
            tr::editor::tabs::audio::voice_eq::scope_selected(),
            "Editing the selected clip",
        ),
        (
            tr::editor::tabs::audio::voice_eq::scope_selected_many(),
            "Editing the selected clips",
        ),
        (tr::editor::tabs::audio::voice_eq::title(), "Voice EQ"),
        (tr::editor::timeline::segment::voice_eq(), "Voice EQ"),
        (tr::editor::window::clip_menu::voice_eq(), "Voice EQ"),
        (tr::editor::export::section::tracks(), "Tracks"),
        (
            tr::editor::export::tracks::aligned(),
            "Tracks follow your cuts and speed, so they line up in any video editor. Video comes out clean, without background or effects.",
        ),
        (tr::editor::export::tracks::audio_detail(), "WAV · 48 kHz"),
        (tr::editor::export::tracks::camera(), "Camera"),
        (
            tr::editor::export::tracks::choose_one(),
            "Choose at least one track to export.",
        ),
        (tr::editor::export::tracks::cta(), "Export tracks"),
        (tr::editor::export::audio::cta(), "Export audio"),
        (tr::editor::export::audio::exported(), "Audio exported"),
        (tr::editor::export::audio::exporting(), "Exporting audio"),
        (tr::editor::export::audio::file_type(), "File type"),
        (tr::editor::export::audio::format(), "Audio"),
        (
            tr::editor::export::audio::mp3_description(),
            "Small and plays everywhere. 192 kb/s stereo.",
        ),
        (
            tr::editor::export::audio::wav_description(),
            "Lossless 16-bit, 48 kHz. Best for further editing.",
        ),
        (tr::editor::export::tracks::exported(), "Tracks exported"),
        (tr::editor::export::tracks::exporting(), "Exporting tracks"),
        (
            tr::editor::export::tracks::file_only(),
            "Tracks are saved as separate files in a folder.",
        ),
        (tr::editor::export::tracks::files(), "Files"),
        (tr::editor::export::tracks::format(), "Tracks"),
        (tr::editor::export::tracks::microphone(), "Microphone"),
        (tr::editor::export::tracks::open_folder(), "Open folder"),
        (tr::editor::export::tracks::screen(), "Screen"),
        (
            tr::editor::export::tracks::studio_only(),
            "Separate tracks are only recorded in Studio mode.",
        ),
        (tr::editor::export::tracks::system_audio(), "System audio"),
        (tr::editor::canvas::shape(), "Shape"),
        (tr::editor::timeline::track::shape(), "Shape"),
        (
            tr::editor::timeline::remove::shape(),
            "Remove the Shape track.",
        ),
        (
            tr::editor::timeline::picker::shape(),
            "Draw arrows, boxes, circles and highlights over your recording.",
        ),
        (
            tr::editor::export::audio::failed_title(),
            "Couldn't save the audio",
        ),
        (
            tr::editor::export::audio::failed_message(),
            "Try again, or save it somewhere else.",
        ),
        (tr::editor::window::frame_image::button(), "Still"),
        (tr::editor::window::frame_image::copied(), "Frame copied"),
        (tr::editor::window::frame_image::copy(), "Copy frame"),
        (
            tr::editor::window::frame_image::copy_text(),
            "Copy text in frame",
        ),
        (tr::editor::window::frame_image::edit(), "Edit frame"),
        (
            tr::editor::window::frame_image::link_copied(),
            "Copied the link",
        ),
        (
            tr::editor::window::frame_image::no_text(),
            "No text in this frame",
        ),
        (tr::editor::window::frame_image::pin(), "Pin frame"),
        (tr::editor::window::frame_image::reading(), "Reading text"),
        (
            tr::editor::window::frame_image::tooltip(),
            "Use this frame as an image",
        ),
    ];
    for (translated, literal) in pairs {
        assert_eq!(translated, literal);
    }
    let plain_keys = KEYS
        .iter()
        .filter(|key| is_editor_shell_surface_key(key))
        .count()
        - FORMATTED.len();
    assert_eq!(
        pairs.len(),
        plain_keys,
        "every plain key has a literal above"
    );
    for key in FORMATTED {
        assert!(KEYS.contains(key), "{key}");
    }
    assert_eq!(tr::editor::timeline::saving(7), "Saving… 7%");
    assert_eq!(
        tr::editor::window::frame_image::capture_name("Demo", "1:05"),
        "Demo (1:05)"
    );
    assert_eq!(
        tr::editor::window::frame_image::failed("disk full"),
        "Could not get this frame: disk full"
    );
    assert_eq!(
        tr::editor::window::frame_image::words_copied(1),
        "Copied 1 word"
    );
    assert_eq!(
        tr::editor::window::frame_image::words_copied(12),
        "Copied 12 words"
    );
    assert_eq!(tr::editor::clips::count(1), "1 clip");
    assert_eq!(tr::editor::clips::count(3), "3 clips");
    assert_eq!(tr::editor::markers::default_name(3), "Marker 3");
    assert_eq!(
        tr::editor::markers::hidden(2),
        "2 markers are in parts you cut out."
    );
    assert_eq!(
        tr::editor::markers::stack(4),
        "4 markers close together. Click to see them."
    );
}

#[test]
fn derived_track_copy_matches_the_sentences_it_replaced() {
    use crate::editor_timeline::TrackKind;
    for kind in [
        TrackKind::Clip,
        TrackKind::Style,
        TrackKind::Image,
        TrackKind::Caption,
        TrackKind::Keyboard,
        TrackKind::Text,
        TrackKind::Mask,
        TrackKind::Audio,
        TrackKind::Zoom,
        TrackKind::ThreeD,
        TrackKind::Scene,
    ] {
        assert_eq!(
            kind.picker_remove(),
            format!("Remove the {} track.", kind.picker_label())
        );
    }
    assert_eq!(
        tr::editor::timeline::empty::audio(),
        TrackKind::Audio.picker_description().trim_end_matches('.')
    );
    assert_eq!(
        tr::editor::timeline::empty::scene(),
        TrackKind::Scene.picker_description().trim_end_matches('.')
    );
    assert_eq!(tr::editor::window::preview::quarter(), "Quarter");
    assert_eq!(tr::editor::window::preview::half(), "Half");
    assert_eq!(tr::editor::window::preview::full(), "Full");
}

#[test]
fn editor_shell_messages_format_like_the_code_they_replaced() {
    let error = "disk full".to_string();
    let path = std::path::Path::new("/tmp/Demo.cap");
    let message = "Source Cap project is still recording".to_string();

    for seconds in [0.25, 0.5, 1.0] {
        assert_eq!(
            tr::editor::window::clip_menu::transition_seconds(seconds),
            format!("{seconds}s")
        );
    }
    assert_eq!(
        tr::editor::clips::append_error(&message),
        format!("Failed to add clip: {message}")
    );
    assert_eq!(
        tr::editor::clips::import_error(&message),
        format!("Failed to import clip: {message}")
    );
    for index in [0_usize, 1, 2, 5] {
        assert_eq!(
            tr::editor::clips::clip(index + 1),
            format!("Clip {}", index + 1)
        );
        assert_eq!(tr::editor::clips::split(index), format!("Split {}", index));
        assert_eq!(tr::editor::tabs::sync::clip(index), format!("Clip {index}"));
        assert_eq!(
            tr::editor::timeline::segment::numbered_clip(index as u32),
            format!("Clip {}", index as u32)
        );
        assert_eq!(
            tr::editor::window::frame::style_only(index + 1),
            format!("Style {} only · Global settings stay unchanged.", index + 1)
        );
        assert_eq!(
            tr::editor::window::frame::style_only_override(index + 1),
            format!(
                "Style {} only · Editing enables its background override.",
                index + 1
            )
        );
    }
    assert_eq!(
        tr::editor::clips::error::cannot_decode(path.display(), &error),
        format!("Cannot decode video {}: {error}", path.display())
    );
    assert_eq!(
        tr::editor::clips::error::in_use(&error),
        format!("Cannot import while this recording is in use: {error}")
    );
    assert_eq!(
        tr::editor::clips::error::missing_video(path.display()),
        format!("Missing video file: {}", path.display())
    );
    assert_eq!(
        tr::editor::clips::error::source_failed(&error),
        format!("Source Cap project failed: {error}")
    );
    assert_eq!(
        tr::editor::clips::error::unsupported_video(path.display()),
        format!("Unsupported video file: {}", path.display())
    );
    assert_eq!(
        tr::editor::clips::prepare_controls_failed(&error),
        format!("Could not prepare the recording controls: {error}")
    );
    assert_eq!(
        tr::editor::clips::removed_media("Demo"),
        "Demo (removed clips)"
    );
    assert_eq!(
        tr::editor::clips::save_before_recording_failed(&error),
        format!("Could not save the current project before recording: {error}")
    );

    for (lower, upper) in [(1.5_f64, 2.0_f64), (12.0, 41.0), (0.1, 3.4)] {
        for (single, range, unit) in [
            (
                tr::editor::export::estimate::gigabytes(lower),
                tr::editor::export::estimate::gigabytes_range(lower, upper),
                "GB",
            ),
            (
                tr::editor::export::estimate::megabytes(lower),
                tr::editor::export::estimate::megabytes_range(lower, upper),
                "MB",
            ),
            (
                tr::editor::export::estimate::hours(lower),
                tr::editor::export::estimate::hours_range(lower, upper),
                "hr",
            ),
            (
                tr::editor::export::estimate::minutes(lower),
                tr::editor::export::estimate::minutes_range(lower, upper),
                "min",
            ),
            (
                tr::editor::export::estimate::seconds(lower),
                tr::editor::export::estimate::seconds_range(lower, upper),
                "s",
            ),
        ] {
            assert_eq!(single, format!("~{lower} {unit}"));
            assert_eq!(range, format!("~{lower}–{upper} {unit}"));
        }
    }
    for fps in [24_u32, 30, 60] {
        assert_eq!(tr::editor::export::fps(&fps), format!("{fps} FPS"));
        assert_eq!(
            tr::editor::export::stats::output_value(1920_u32, 1080_u32, fps),
            format!("{}×{} · {} fps", 1920, 1080, fps)
        );
    }
    assert_eq!(
        tr::editor::export::tracks::video_detail(2560_u32, 1440_u32),
        "MP4 · 2560×1440"
    );
    for count in [1_usize, 4] {
        assert_eq!(
            tr::editor::export::tracks::file_count(count),
            if count == 1 {
                "1 file".to_string()
            } else {
                format!("{count} files")
            }
        );
    }
    for total in [0_u32, 1, 2, 5] {
        let rendered = total / 2;
        let expected = if total == 1 {
            format!("{rendered} / {total} frame")
        } else {
            format!("{rendered} / {total} frames")
        };
        assert_eq!(
            tr::editor::export::frames(total as usize, rendered),
            expected
        );
    }

    let model = "Recommended";
    assert_eq!(
        tr::editor::tabs::captions::download(model),
        format!("Download {} model", model)
    );
    for percent in [0_u32, 1, 42, 100] {
        assert_eq!(
            tr::editor::tabs::captions::downloading(model, percent),
            format!("Downloading {model}... {percent}%")
        );
    }
    assert_eq!(
        tr::editor::tabs::captions::model_downloaded(model),
        format!("{} model downloaded", model)
    );
    let reason = "No audio found in the video file".to_string();
    assert_eq!(
        tr::editor::tabs::captions::generate_failed(&reason),
        format!("Failed to generate captions: {}", reason)
    );
    assert_eq!(
        tr::editor::tabs::keyboard::load_failed(&error),
        format!("Failed to load recording data: {error}")
    );

    let look = "Glide across";
    for duration in [0.5_f64, 2.0, 3.25] {
        assert_eq!(
            tr::editor::timeline::add_shot_with_look(look, format!("{duration:.1}")),
            format!("Add shot \u{b7} {} \u{b7} {duration:.1}s", look)
        );
    }

    assert_eq!(
        tr::editor::window::audio_import::copy_failed(&error),
        format!("Failed to copy audio file: {error}")
    );
    assert_eq!(
        tr::editor::window::audio_import::directory_failed(&error),
        format!("Failed to create audio directory: {error}")
    );
    assert_eq!(
        tr::editor::window::audio_import::not_found(path.display()),
        format!("Audio file not found: {}", path.display())
    );
    let extension = "ogg".to_string();
    assert_eq!(
        tr::editor::window::audio_import::unsupported(&extension),
        format!("Unsupported audio format: .{extension}")
    );
    assert_eq!(
        tr::editor::window::busy::save_before_delete_failed(&error),
        format!("Could not save the recording before deleting it: {error}")
    );
    assert_eq!(
        tr::editor::window::open::media_failed(&error),
        format!("Failed to read this recording's media: {error}")
    );
    assert_eq!(
        tr::editor::window::open::meta_failed(&error),
        format!("Failed to load recording meta: {error}")
    );
    assert_eq!(
        tr::editor::window::open::not_found(path.display()),
        format!("Video path {} not found!", path.display())
    );
    let name = "Webinar".to_string();
    assert_eq!(
        tr::editor::window::presets::delete_confirm(&name),
        format!("Are you sure you want to delete \"{}\"?", name)
    );
    assert_eq!(
        tr::editor::transcript::captions_save_failed(&error),
        format!("Could not save the captions: {error}")
    );
    assert_eq!(
        tr::editor::window::save_failed(path.display(), &error),
        format!(
            "Could not save {}. Keep the editor open and try again: {error}",
            path.display()
        )
    );
    for count in [2_usize, 3, 5] {
        assert_eq!(
            tr::editor::window::text_menu::segments(count),
            format!("{count} text segments")
        );
    }
    assert_eq!(
        tr::editor::window::title::not_saved_message(&error),
        format!("{error}\n\nYour title is still in the editor. Try saving it again.")
    );
    assert_eq!(
        tr::editor::window::title::read_failed(path.display(), &error),
        format!(
            "Could not read the recording title for {}: {error}",
            path.display()
        )
    );
    assert_eq!(
        tr::editor::window::title::save_failed(path.display(), &error),
        format!(
            "Could not save the recording title for {}: {error}",
            path.display()
        )
    );
}

#[test]
fn selection_headers_read_as_whole_sentences() {
    let old = |noun: &str, count: usize| {
        format!(
            "{count} {noun} segment{} selected",
            if count == 1 { "" } else { "s" }
        )
    };
    for count in [0, 1, 2, 5] {
        for noun in [
            "style", "image", "text", "caption", "audio", "mask", "keyboard", "3D", "scene",
        ] {
            assert_eq!(crate::ui::selection_label(noun, count), old(noun, count));
        }
        assert_eq!(
            tr::ui::selection::segments(count),
            if count == 1 {
                format!("{count} segment selected")
            } else {
                format!("{count} segments selected")
            }
        );
    }
    let old_zoom = |count: usize, total: usize| {
        if total > 1 && count == total {
            format!("All {total} selected")
        } else if total > 1 {
            format!("{count} of {total} selected")
        } else {
            format!("{count} selected")
        }
    };
    for (count, total) in [(0, 0), (1, 1), (1, 2), (2, 2), (2, 5), (5, 5)] {
        assert_eq!(
            crate::ui::zoom_selection_label(count, total),
            old_zoom(count, total)
        );
    }
}
