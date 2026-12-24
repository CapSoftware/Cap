use super::*;

pub(super) const NEW_COMMON: &[&str] = &[
    "common.back",
    "common.choose_allow_prompt",
    "common.close",
    "common.copied",
    "common.dismiss",
    "common.go_back",
    "common.loading",
    "common.no",
    "common.search",
    "common.yes",
];

pub(super) fn is_main_surface_key(key: &str) -> bool {
    ["main.", "controls.", "camera.", "onboarding."]
        .iter()
        .any(|prefix| key.starts_with(prefix))
        || NEW_COMMON.contains(&key)
}

const FORMATTED: &[&str] = &[
    "main.after_capture.list",
    "main.after_capture.pair",
    "main.after_capture.summary",
    "main.device.format.available",
    "main.device.format.apply_failed",
    "main.device.format.channels",
    "main.device.format.current",
    "main.library.clips",
    "main.link_start.camera",
    "main.link_start.instant",
    "main.link_start.microphone",
    "main.link_start.studio",
    "main.recording.saving",
    "main.recording.starts_in",
    "main.recovery.duration_minutes",
    "main.recovery.duration_minutes_seconds",
    "main.recovery.duration_seconds",
    "main.recovery.error.nothing_saved",
    "main.recovery.error.rebuild_failed",
    "main.recovery.error.storage",
    "main.recovery.segments",
    "main.recovery.segments_with_duration",
    "main.slow_upload.keep_resolution",
    "main.slow_upload.use_resolution",
    "main.storage.blocked",
    "main.storage.can_start",
    "main.storage.check_failed",
    "controls.settings.switch_failed",
    "controls.stop.saving_percent",
];

#[test]
fn main_surfaces_match_the_literals_they_replaced() {
    let pairs: &[(&str, &str)] = &[
        (tr::main::device::fallback_camera(), "Camera"),
        (tr::main::mode::name::instant(), "Instant"),
        (tr::main::mode::name::studio(), "Studio"),
        (tr::main::mode::name::screenshot(), "Screenshot"),
        (
            tr::main::mode::hover::instant_description(),
            "No rendering required. It uploads on the fly so you can share the link the moment you stop.",
        ),
        (
            tr::main::mode::hover::studio_description(),
            "Records at your screen's full resolution, up to 4K, by default. Nothing to set up. Opens the editor when you stop.",
        ),
        (
            tr::main::mode::hover::screenshot_description(),
            "Capture and annotate stills.",
        ),
        (
            tr::main::mode::hover::quality_settings(),
            "Quality settings",
        ),
        (tr::main::mode::info::title(), "Recording modes"),
        (tr::main::mode::info::current(), "Current"),
        (tr::main::mode::info_tooltip(), "Recording mode info"),
        (tr::camera::blur::light(), "Light"),
        (tr::camera::blur::heavy(), "Heavy"),
        (tr::camera::blur::cutout(), "Cutout"),
        (tr::camera::toolbar::close(), "Close camera"),
        (tr::camera::toolbar::larger(), "Make larger"),
        (tr::camera::toolbar::smaller(), "Make smaller"),
        (
            tr::camera::toolbar::size_body(),
            "Or drag any corner to resize.",
        ),
        (tr::camera::toolbar::shape(), "Change shape"),
        (
            tr::camera::toolbar::shape_to_square(),
            "Switch to a square.",
        ),
        (
            tr::camera::toolbar::shape_to_full(),
            "Switch to a rectangle that shows your whole camera.",
        ),
        (
            tr::camera::toolbar::shape_to_round(),
            "Switch back to a circle.",
        ),
        (tr::camera::toolbar::mirror(), "Mirror preview"),
        (
            tr::camera::toolbar::mirror_off(),
            "Flip the preview like a mirror.",
        ),
        (
            tr::camera::toolbar::mirror_on(),
            "Mirrored now. Click to flip it back.",
        ),
        (tr::camera::toolbar::blur(), "Background blur"),
        (
            tr::camera::toolbar::blur_off(),
            "Off. Click for a light blur.",
        ),
        (
            tr::camera::toolbar::blur_light(),
            "Light. Click for a heavier blur.",
        ),
        (
            tr::camera::toolbar::blur_heavy_then_cutout(),
            "Heavy. Click to remove the background.",
        ),
        (
            tr::camera::toolbar::blur_heavy_then_off(),
            "Heavy. Click to turn it off.",
        ),
        (
            tr::camera::toolbar::blur_cutout(),
            "Background removed. Click to turn it off.",
        ),
        (tr::camera::toolbar::picture(), "Use a picture"),
        (
            tr::camera::toolbar::picture_body(),
            "Show a still picture instead of your camera.",
        ),
        (tr::camera::toolbar::change_picture(), "Change picture"),
        (
            tr::camera::toolbar::change_picture_body(),
            "Choose another picture to show.",
        ),
        (tr::camera::toolbar::use_camera(), "Use your camera"),
        (
            tr::camera::toolbar::use_camera_body(),
            "Show your camera again instead of the picture.",
        ),
        (tr::main::device::picture::label(), "Picture"),
        (tr::main::device::picture::choose(), "Use a picture"),
        (
            tr::main::device::picture::detail(),
            "Shows in place of a camera",
        ),
        (
            tr::main::device::picture::change(),
            "Choose another picture",
        ),
        (tr::main::device::picture::filter(), "Images"),
        (tr::main::target::display(), "Display"),
        (tr::main::target::window(), "Window"),
        (tr::main::target::area(), "Area"),
        (tr::main::target::camera_only(), "Camera only"),
        (tr::main::target::audio_only(), "Audio only"),
        (tr::main::target::camera(), "Camera"),
        (tr::main::target::audio(), "Audio"),
        (tr::main::target::start_note(), "Start note"),
        (tr::main::target::choose_camera(), "Choose a camera"),
        (tr::main::target::choose_display(), "Choose a display"),
        (tr::main::target::choose_microphone(), "Choose a microphone"),
        (tr::main::target::choose_window(), "Choose a window"),
        (tr::main::target::no_displays(), "No displays found"),
        (
            tr::main::target::no_matching_displays(),
            "No matching displays",
        ),
        (tr::main::target::no_windows(), "No windows found"),
        (
            tr::main::target::no_matching_windows(),
            "No matching windows",
        ),
        (tr::main::target::heading(), "Choose a capture source"),
        (tr::main::device::camera(), "Camera"),
        (tr::main::device::microphone(), "Microphone"),
        (tr::main::device::no_camera(), "No camera"),
        (tr::main::device::no_microphone(), "No microphone"),
        (tr::main::device::no_cameras(), "No cameras found"),
        (
            tr::main::device::no_matching_cameras(),
            "No matching cameras",
        ),
        (tr::main::device::no_microphones(), "No microphones found"),
        (
            tr::main::device::no_matching_microphones(),
            "No matching microphones",
        ),
        (
            tr::main::device::heading(),
            "Choose your recording settings",
        ),
        (tr::main::device::open_teleprompter(), "Open teleprompter"),
        (tr::main::device::pill::on(), "On"),
        (tr::main::device::pill::off(), "Off"),
        (tr::main::device::pill::not_connected(), "Not connected"),
        (tr::main::device::pill::asking(), "Asking…"),
        (
            tr::main::device::pill::allow_in_settings(),
            "Allow in Settings",
        ),
        (tr::main::device::pill::allow(), "Allow"),
        (
            tr::common::choose_allow_prompt(),
            "Choose Allow in the macOS prompt.",
        ),
        (
            tr::main::device::access::open_system_settings(),
            "Open System Settings",
        ),
        (tr::main::device::format::default(), "Default"),
        (tr::main::device::format::mono(), "Mono"),
        (tr::main::device::format::stereo(), "Stereo"),
        (
            tr::main::device::format::save_failed(),
            "Could not save the device format preference. Try again.",
        ),
        (
            tr::main::device::format::camera_changed(),
            "Camera changed or disconnected. Reopen its format settings.",
        ),
        (tr::main::device::format::preferred(), "Preferred format"),
        (tr::main::device::format::loading(), "Loading formats..."),
        (tr::main::device::format::applying(), "Applying format..."),
        (tr::main::library::import_recordings(), "Import"),
        (tr::main::library::new_project(), "New"),
        (tr::main::library::import_screenshots(), "Import image"),
        (tr::main::library::no_recordings(), "No recordings yet"),
        (tr::main::library::no_screenshots(), "No screenshots yet"),
        (tr::main::library::no_notes(), "No notes yet"),
        (tr::main::library::no_matching_notes(), "No matching notes"),
        (tr::main::library::open_notes(), "Open Notes"),
        (
            tr::main::library::notes_description(),
            "Your notes will appear here. Write one any time, or record a meeting into one.",
        ),
        (
            tr::main::library::view_all_recordings(),
            "View all recordings",
        ),
        (
            tr::main::library::view_all_screenshots(),
            "View all screenshots",
        ),
        (
            tr::main::library::no_matching_recordings(),
            "No matching recordings",
        ),
        (
            tr::main::library::no_matching_screenshots(),
            "No matching screenshots",
        ),
        (tr::main::library::importing(), "Importing"),
        (
            tr::main::library::recordings_description(),
            "Your screen recordings will appear here. Start recording to get started!",
        ),
        (
            tr::main::library::screenshots_description(),
            "Your screenshots will appear here. Take a screenshot to get started!",
        ),
        (
            tr::main::library::copy_screenshot_failed(),
            "Could not copy screenshot",
        ),
        (
            tr::main::delete_recording_confirm(),
            "Are you sure you want to delete this recording?",
        ),
        (
            tr::main::delete_screenshot_confirm(),
            "Are you sure you want to delete this screenshot?",
        ),
        (tr::common::yes(), "Yes"),
        (tr::common::no(), "No"),
        (tr::main::header::help(), "Help & tour"),
        (tr::main::header::settings(), "Settings"),
        (tr::main::header::screenshots(), "Screenshots"),
        (tr::main::header::recordings(), "Recordings"),
        (tr::main::header::notes(), "Notes"),
        (tr::main::header::editor(), "Editor"),
        (tr::main::after_shot::heading(), "After a screenshot"),
        (tr::main::after_shot::copy(), "Copy to clipboard"),
        (tr::main::after_shot::editor(), "Open in editor"),
        (tr::main::after_shot::shortcuts(), "Keyboard shortcuts"),
        (tr::main::after_shot::set_up(), "Set up"),
        (tr::main::after_shot::edit(), "Edit"),
        (tr::main::target::scrolling(), "Scrolling"),
        (tr::main::target::read_text(), "Copy text"),
        (tr::main::target::timer(), "Timer"),
        (tr::main::after_capture::show_card(), "show a card"),
        (tr::main::after_capture::copy(), "copy it"),
        (tr::main::after_capture::save(), "save it"),
        (tr::main::after_capture::upload(), "get a link"),
        (
            tr::main::after_capture::open_editor(),
            "open it in the editor",
        ),
        (tr::main::after_capture::pin(), "pin it"),
        (tr::main::after_capture::keep(), "keep it in Recent"),
        (tr::main::after_capture::change(), "Change"),
        (tr::main::after_capture::freeze(), "Freeze screen"),
        (tr::main::after_capture::recent(), "Recent captures"),
        (tr::main::after_capture::open(), "Open"),
        (tr::main::header::library(), "Library"),
        (tr::main::header::menu(), "Menu"),
        (tr::main::plan::personal(), "Personal"),
        (tr::main::plan::commercial(), "Commercial"),
        (tr::main::clip::record_new(), "Record a new clip"),
        (
            tr::main::clip::add_to_project(),
            "Add to your current project",
        ),
        (tr::main::recording::starting(), "Starting..."),
        (
            tr::main::recording::paused_notice(),
            "Recording paused. Cap will hide before resuming.",
        ),
        (tr::main::recording::resume(), "Resume"),
        (tr::main::recording::cancel(), "Cancel recording"),
        (tr::main::recording::stopping(), "Stopping..."),
        (tr::main::recording::stop(), "Stop recording"),
        (tr::common::back(), "Back"),
        (tr::common::search(), "Search"),
        (tr::common::loading(), "Loading..."),
        (tr::common::close(), "Close"),
        (tr::main::slow_upload::title(), "Upload fell behind"),
        (
            tr::main::slow_upload::body(),
            "Last time, Cap recorded faster than it could upload. Use a lower resolution for this recording only?",
        ),
        (tr::main::storage::title(), "Low storage"),
        (tr::main::storage::record_anyway(), "Record anyway"),
        (tr::common::go_back(), "Go back"),
        (
            tr::main::error::camera_only_needs_camera(),
            "Camera-only recording requires a selected camera.",
        ),
        (
            tr::main::error::audio_only_needs_audio(),
            "Audio only recording needs a microphone or system audio.",
        ),
        (
            tr::main::error::devices_not_ready(),
            "Recording devices are not ready. Open the recorder and try again.",
        ),
        (
            tr::main::sign_in::timed_out(),
            "Sign in timed out. Try again.",
        ),
        (tr::main::link_stop::title(), "Stop recording?"),
        (tr::main::link_stop::stop(), "Stop recording"),
        (
            tr::main::link_stop::message(),
            "An app or website wants to stop your current recording.",
        ),
        (tr::main::link_start::title(), "Start recording?"),
        (tr::main::link_start::start(), "Start recording"),
        (tr::main::link_start::none(), "None"),
        (
            tr::main::link_start::requested(),
            "A link wants to start a recording.",
        ),
        (tr::main::link_start::system_audio(), "System audio: on"),
        (tr::main::mic_warning::title(), "No microphone detected"),
        (
            tr::main::mic_warning::body(),
            "This recording will not include your voice. Select a microphone, or continue without one.",
        ),
        (tr::main::mic_warning::dont_show_again(), "Don't show again"),
        (
            tr::main::mic_warning::record_without(),
            "Record without microphone",
        ),
        (
            tr::main::mic_warning::save_failed(),
            "Could not save your preference. Try again or leave the box unchecked.",
        ),
        (
            tr::main::sign_in::pending_message(),
            "Finish signing in to Cap in your browser. Cap comes back here and opens the recorder when you're done.",
        ),
        (
            tr::main::sign_in::message(),
            "Instant mode uploads while you record, so your shareable link is ready the moment you stop.",
        ),
        (
            tr::main::sign_in::open_browser_again(),
            "Open browser again",
        ),
        (tr::main::sign_in::sign_in(), "Sign in"),
        (tr::main::sign_in::use_studio(), "Use Studio"),
        (tr::main::sign_in::not_now(), "Not now"),
        (tr::main::sign_in::waiting(), "Waiting for your browser"),
        (tr::main::sign_in::title(), "Sign in to use Instant mode"),
        (
            tr::main::clean_capture::visible_title(),
            "Record with the bar visible?",
        ),
        (
            tr::main::clean_capture::visible_body(),
            "No shortcut or tray icon is available to stop this recording. The controls will appear in your video.",
        ),
        (
            tr::main::clean_capture::visible_action(),
            "Record with the bar",
        ),
        (
            tr::main::clean_capture::controls(),
            "Floating recording controls",
        ),
        (
            tr::main::clean_capture::strip_title(),
            "Leave room for controls",
        ),
        (
            tr::main::clean_capture::strip_body(),
            "Crop the bottom of the screen to keep the bar out of the video.",
        ),
        (
            tr::main::clean_capture::checking(),
            "Checking recording controls…",
        ),
        (
            tr::main::clean_capture::kde(),
            "Use Cap’s KWin script to pause and stop on screen. KDE will keep the bar out of recordings.",
        ),
        (
            tr::main::clean_capture::gnome(),
            "Install and enable Cap’s GNOME Shell extension to pause and stop on screen without recording the bar. You may need to sign out once.",
        ),
        (
            tr::main::clean_capture::xfce(),
            "Pause and stop on screen without recording the bar. Cap will use Xfce’s built-in compositor.",
        ),
        (tr::main::clean_capture::enable(), "Enable controls"),
        (tr::main::clean_capture::fallback(), "Use other controls"),
        (
            tr::main::clean_capture::login_title(),
            "Finish setup after sign-in",
        ),
        (
            tr::main::clean_capture::login(),
            "Sign out of GNOME and back in to use the bar. You can still record now without it.",
        ),
        (
            tr::main::clean_capture::failed_title(),
            "Controls unavailable",
        ),
        (
            tr::main::clean_capture::failed(),
            "Cap couldn’t keep the bar out of the recording. You can continue with the usual controls.",
        ),
        (
            tr::main::clean_capture::lost(),
            "Cap lost the recording controls and stopped recording.",
        ),
        (
            tr::main::clean_capture::setting(),
            "Show the bar on supported desktops. Cap will ask before enabling an extension.",
        ),
        (tr::main::clean_capture::title(), "Keep your capture clean"),
        (tr::main::recovery::title(), "Incomplete recording"),
        (tr::main::recovery::recover(), "Recover"),
        (tr::main::recovery::discard(), "Discard"),
        (
            tr::main::recovery::unverified(),
            "The recording could not be verified. Recover saves a local copy only.",
        ),
        (
            tr::main::recovery::local_unverified_warning(),
            "Unverified recording · Saved locally",
        ),
        (
            tr::main::recovery::incomplete_audio(),
            "Audio is incomplete. Recover saves a local copy only.",
        ),
        (
            tr::main::recovery::local_audio_warning(),
            "Incomplete audio · Saved locally",
        ),
        (
            tr::main::recovery::incomplete_video(),
            "Video is incomplete. Recover saves a local copy only.",
        ),
        (
            tr::main::recovery::local_video_warning(),
            "Incomplete video · Saved locally",
        ),
        (
            tr::main::recovery::incomplete_both(),
            "Audio and video are incomplete. Recover saves a local copy only.",
        ),
        (
            tr::main::recovery::local_both_warning(),
            "Incomplete audio and video · Saved locally",
        ),
        (
            tr::main::recovery::not_finished(),
            "This recording isn't finished",
        ),
        (
            tr::main::recovery::not_read(),
            "Cap couldn't read one of the recording's files, maybe because another app was using it. Nothing was deleted.",
        ),
        (
            tr::main::recovery::not_finished_editor(),
            "Cap couldn't read one of the recording's files, maybe because another app was using it. Nothing was deleted. Close this window, then press Recover in the Cap window.",
        ),
        (
            tr::main::recovery::not_finished_restart(),
            "Cap couldn't read one of the recording's files, maybe because another app was using it. Nothing was deleted. Restart Cap, then press Recover.",
        ),
        (
            tr::main::recovery::error::still_recording(),
            "Another Cap process is still recording this. Try again when that recording stops.",
        ),
        (tr::main::error::copy(), "Copy error"),
        (tr::common::copied(), "Copied"),
        (tr::common::dismiss(), "Dismiss"),
        (tr::main::error::title(), "Something went wrong"),
        (
            tr::main::device::access::turn_on_in_settings(),
            "Turn on in Settings",
        ),
        (tr::main::device::access::allow_access(), "Allow access"),
        (tr::controls::stop::starting(), "Starting"),
        (tr::controls::stop::cancelling(), "Cancelling"),
        (tr::controls::stop::saving(), "Saving…"),
        (tr::controls::stop::resuming(), "Resuming…"),
        (tr::controls::stop::pausing(), "Pausing…"),
        (tr::controls::stop::paused(), "Paused"),
        (tr::controls::draw::start(), "Draw on screen"),
        (tr::controls::draw::stop(), "Stop drawing"),
        (
            tr::controls::draw::window_unavailable(),
            "Drawing works in display and area recordings",
        ),
        (
            tr::controls::draw::desktop_unavailable(),
            "Drawing isn't available on this desktop",
        ),
        (tr::controls::draw::pen(), "Pen, ⇧ for a straight line"),
        (
            tr::controls::draw::highlighter(),
            "Highlighter, ⇧ for a straight line",
        ),
        (tr::controls::draw::arrow(), "Arrow, ⇧ snaps to 45°"),
        (tr::controls::draw::rectangle(), "Rectangle, ⇧ for a square"),
        (tr::controls::draw::undo(), "Undo"),
        (tr::controls::draw::clear(), "Clear all"),
        (tr::controls::stop::error(), "Error"),
        (tr::controls::confirm::restart_title(), "Confirm restart"),
        (
            tr::controls::confirm::restart_message(),
            "This will discard the current recording.",
        ),
        (tr::controls::confirm::restart(), "Restart"),
        (tr::controls::confirm::delete_title(), "Confirm delete"),
        (
            tr::controls::confirm::delete_message(),
            "Delete this recording?",
        ),
        (tr::controls::confirm::delete(), "Delete"),
        (
            tr::controls::pause::unconfirmed(),
            "Capture state is unconfirmed. Use Stop.",
        ),
        (tr::controls::pause::resuming(), "Resuming recording…"),
        (tr::controls::pause::pausing(), "Pausing recording…"),
        (tr::controls::pause::resume(), "Resume recording"),
        (tr::controls::marker::add(), "Add marker"),
        (tr::controls::settings::open(), "Recording settings"),
        (
            tr::controls::settings::show_camera_preview(),
            "Show camera preview",
        ),
        (tr::controls::settings::switching(), "Switching…"),
        (
            tr::controls::settings::locked(),
            "Can't change in this recording",
        ),
        (
            tr::controls::settings::not_in_recording(),
            "Not in this recording",
        ),
        (tr::controls::pause::pause(), "Pause recording"),
        (
            tr::controls::low_storage(),
            "Low storage. Cap will stop soon to save your recording.",
        ),
        (
            tr::controls::paused_for_sleep(),
            "Recording paused because your Mac went to sleep. Resume when you're ready, or press Stop to save it.",
        ),
        (
            tr::controls::disk_full_resume(),
            "Not enough disk space to resume. Free up space and try again, or press Stop to save.",
        ),
        (tr::camera::issue::access_title(), "Camera access needed"),
        (
            tr::camera::issue::access_message(),
            "Click to allow Cap to use your camera in System Settings.",
        ),
        (tr::camera::issue::unavailable_title(), "Camera unavailable"),
        (
            tr::camera::issue::disconnected_title(),
            "Camera disconnected",
        ),
        (
            tr::camera::issue::disconnected_message(),
            "The selected camera stopped sending video.",
        ),
        (
            tr::controls::disconnected::microphone(),
            "Microphone disconnected. Silence will be used until it reconnects.",
        ),
        (
            tr::controls::disconnected::camera(),
            "Camera disconnected. Recording continues without camera overlay.",
        ),
        (
            tr::camera::issue::not_found(),
            "This camera is no longer available. Check that it is connected and allowed by system permissions.",
        ),
        (
            tr::camera::issue::timeout(),
            "No frames were received from this camera. It may be closed, disconnected, covered, or in use by another app.",
        ),
        (
            tr::camera::issue::start_failed(),
            "The system could not start this camera. It may be unavailable or in use by another app.",
        ),
        (
            tr::camera::issue::invalid_format(),
            "This camera did not report a usable capture format.",
        ),
        (
            tr::camera::issue::generic(),
            "The selected camera could not be started. Choose another camera or reconnect this one.",
        ),
        (tr::camera::effects::mirror_title(), "Mirror unavailable"),
        (
            tr::camera::effects::mirror_message(),
            "Your camera preview is not mirrored.",
        ),
        (
            tr::camera::effects::blur_title(),
            "Background blur unavailable",
        ),
        (
            tr::camera::effects::blur_message(),
            "Your camera is unblurred.",
        ),
        (
            tr::camera::effects::both_title(),
            "Camera effects unavailable",
        ),
        (
            tr::camera::effects::both_message(),
            "Your camera is unblurred and not mirrored.",
        ),
        (tr::camera::waiting_title(), "Waiting for camera access"),
        (tr::onboarding::modes::instant::title(), "Instant mode"),
        (
            tr::onboarding::modes::instant::tagline(),
            "Record & share in seconds",
        ),
        (
            tr::onboarding::modes::instant::description(),
            "Your recording uploads as you capture. Stop recording and instantly get a shareable link, no waiting.",
        ),
        (
            tr::onboarding::modes::instant::feature_1(),
            "Instant shareable link",
        ),
        (
            tr::onboarding::modes::instant::feature_2(),
            "Background uploading",
        ),
        (
            tr::onboarding::modes::instant::feature_3(),
            "AI transcription & summary",
        ),
        (
            tr::onboarding::modes::instant::feature_4(),
            "Browser-based playback",
        ),
        (tr::onboarding::modes::studio::title(), "Studio mode"),
        (
            tr::onboarding::modes::studio::tagline(),
            "Professional editing tools",
        ),
        (
            tr::onboarding::modes::studio::description(),
            "Record in full quality locally, then use the built-in editor to add backgrounds, padding, cursor effects, and more.",
        ),
        (
            tr::onboarding::modes::studio::feature_1(),
            "Full quality local recording",
        ),
        (
            tr::onboarding::modes::studio::feature_2(),
            "Built-in editor & effects",
        ),
        (
            tr::onboarding::modes::studio::feature_3(),
            "Custom backgrounds & padding",
        ),
        (
            tr::onboarding::modes::studio::feature_4(),
            "Export or share when ready",
        ),
        (
            tr::onboarding::modes::screenshot::title(),
            "Screenshot mode",
        ),
        (
            tr::onboarding::modes::screenshot::tagline(),
            "Capture & beautify instantly",
        ),
        (
            tr::onboarding::modes::screenshot::description(),
            "Take screenshots with a single hotkey, add annotations and beautiful backgrounds, then share or copy instantly.",
        ),
        (
            tr::onboarding::modes::screenshot::feature_1(),
            "Instant hotkey capture",
        ),
        (
            tr::onboarding::modes::screenshot::feature_2(),
            "Annotation & drawing tools",
        ),
        (
            tr::onboarding::modes::screenshot::feature_3(),
            "Beautiful backgrounds",
        ),
        (
            tr::onboarding::modes::screenshot::feature_4(),
            "Copy, save, or share",
        ),
        (tr::onboarding::faq::free::question(), "Is Cap free to use?"),
        (
            tr::onboarding::faq::free::answer(),
            "Cap is free for personal use. For teams and commercial use, check out our pricing plans.",
        ),
        (
            tr::onboarding::faq::instant_vs_studio::question(),
            "What's the difference between Instant and Studio?",
        ),
        (
            tr::onboarding::faq::instant_vs_studio::answer(),
            "Instant mode uploads as you record. Stop recording and you'll have a shareable link immediately. Studio mode records locally in full quality, letting you edit with backgrounds, effects, and more before sharing.",
        ),
        (
            tr::onboarding::faq::storage::question(),
            "Where are my recordings stored?",
        ),
        (
            tr::onboarding::faq::storage::answer(),
            "All recordings are stored locally on your computer. In Instant mode, they're also uploaded to Cap's cloud for easy sharing. You can manage storage in Settings.",
        ),
        (
            tr::onboarding::faq::shortcuts::question(),
            "Can I change my shortcuts later?",
        ),
        (
            tr::onboarding::faq::shortcuts::answer(),
            "Head to Settings → Shortcuts at any time to customize all your keyboard shortcuts.",
        ),
        (
            tr::onboarding::faq::sharing::question(),
            "How does sharing work?",
        ),
        (
            tr::onboarding::faq::sharing::answer(),
            "In Instant mode, you get a shareable link automatically when you stop recording. In Studio mode, export your edited video and share via Cap's cloud or save locally.",
        ),
        (
            tr::onboarding::error::save_progress(),
            "Could not save onboarding progress. Please try again.",
        ),
        (
            tr::onboarding::error::save_sound(),
            "Could not save the sound preference.",
        ),
        (tr::onboarding::welcome::get_started(), "Get started"),
        (
            tr::onboarding::welcome::click_or_press(),
            "Click here, or press",
        ),
        (tr::onboarding::welcome::enter_key(), "Enter"),
        (tr::onboarding::welcome::title(), "Welcome"),
        (
            tr::onboarding::welcome::tagline(),
            "The open source screen sharing app for everyone.",
        ),
        (tr::onboarding::overview::title(), "One app, every workflow"),
        (
            tr::onboarding::overview::subtitle(),
            "Whether you need speed, studio quality, or a quick screenshot, Cap has a mode for it.",
        ),
        (tr::onboarding::customize::title(), "Make Cap yours"),
        (
            tr::onboarding::customize::subtitle(),
            "Customize everything from keyboard shortcuts to storage. Cap adapts to your workflow.",
        ),
        (tr::onboarding::toggle::title(), "Switch modes anytime"),
        (
            tr::onboarding::toggle::subtitle(),
            "Toggle between modes with a single click from the main Cap window.",
        ),
        (tr::onboarding::faq::title(), "Frequently asked questions"),
        (
            tr::onboarding::faq::subtitle(),
            "Everything you need to know to get started.",
        ),
        (
            tr::onboarding::customize::shortcuts::title(),
            "Keyboard shortcuts",
        ),
        (
            tr::onboarding::customize::shortcuts::description(),
            "Global hotkeys for recording, screenshots, and switching modes",
        ),
        (tr::onboarding::customize::s3::title(), "Custom S3 storage"),
        (
            tr::onboarding::customize::s3::description(),
            "Connect your own S3-compatible bucket for full control over your recordings",
        ),
        (tr::onboarding::customize::domain::title(), "Custom domain"),
        (
            tr::onboarding::customize::domain::description(),
            "Use your own domain for shareable links instead of cap.so",
        ),
        (
            tr::onboarding::customize::preferences::title(),
            "Recording preferences",
        ),
        (
            tr::onboarding::customize::preferences::description(),
            "FPS, quality, countdown timer, cursor effects, and more",
        ),
        (
            tr::onboarding::customize::footer(),
            "Change any of these at any time in Settings",
        ),
        (tr::onboarding::faq::pricing(), "View pricing plans"),
        (tr::onboarding::faq::pricing_link(), "View pricing plans ↗"),
        (tr::onboarding::nav::relaunch(), "Relaunch Cap"),
        (tr::onboarding::nav::continue_to_cap(), "Continue to Cap"),
        (tr::onboarding::nav::start(), "Start using Cap"),
        (tr::onboarding::nav::next(), "Continue"),
        (tr::onboarding::nav::back(), "←  Back"),
        (
            tr::onboarding::nav::permissions_needed(),
            "Allow the required permissions to continue",
        ),
        (
            tr::onboarding::nav::keyboard_hint(),
            "Press Enter ↵ or use ← → arrow keys",
        ),
        (tr::onboarding::nav::skip(), "Skip the tour"),
        (tr::onboarding::demo::start_recording(), "Start recording"),
        (tr::onboarding::demo::stopped(), "Stopped"),
        (tr::onboarding::demo::link_ready(), "Link ready to share!"),
        (tr::onboarding::demo::copied(), "Copied!"),
        (tr::onboarding::demo::copy(), "Copy"),
        (tr::onboarding::demo::editor(), "Cap editor"),
        (tr::onboarding::demo::export(), "Export"),
        (tr::onboarding::demo::style(), "Style"),
        (tr::onboarding::demo::background(), "Background"),
        (tr::onboarding::demo::export_complete(), "Export complete!"),
        (tr::onboarding::demo::exporting(), "Exporting..."),
        (tr::onboarding::demo::save(), "Save"),
        (
            tr::onboarding::demo::copied_to_clipboard(),
            "Copied to clipboard",
        ),
        (tr::onboarding::demo::steps::record(), "Record"),
        (tr::onboarding::demo::steps::stop(), "Stop"),
        (tr::onboarding::demo::steps::share_link(), "Share link"),
        (tr::onboarding::demo::steps::edit(), "Edit"),
        (tr::onboarding::demo::steps::select_area(), "Select area"),
        (tr::onboarding::demo::steps::beautify(), "Beautify"),
    ];
    for (translated, literal) in pairs {
        assert_eq!(translated, literal);
    }
    use crate::main_window::Mode;
    let assembled: &[(&str, String)] = &[
        (
            tr::main::mode::hover::instant(),
            format!("{} mode", Mode::Instant.panel_title()),
        ),
        (
            tr::main::mode::hover::studio(),
            format!("{} mode", Mode::Studio.panel_title()),
        ),
        (
            tr::main::mode::hover::screenshot(),
            format!("{} mode", Mode::Screenshot.panel_title()),
        ),
        (
            tr::main::mode::header::instant(),
            format!("{} mode", Mode::Instant.panel_title()),
        ),
        (
            tr::main::mode::header::studio(),
            format!("{} mode", Mode::Studio.panel_title()),
        ),
        (
            tr::main::mode::header::screenshot(),
            format!("{} mode", Mode::Screenshot.panel_title()),
        ),
    ];
    for (translated, literal) in assembled {
        assert_eq!(*translated, literal.as_str());
    }
    let mut access = Vec::new();
    for noun in ["camera", "microphone"] {
        access.push(format!(
            "Cap can't use your {noun}. Turn it on in System Settings."
        ));
        access.push(format!("Cap needs your OK to use your {noun}."));
    }
    assert_eq!(
        [
            tr::main::device::access::camera_denied(),
            tr::main::device::access::camera_needed(),
            tr::main::device::access::microphone_denied(),
            tr::main::device::access::microphone_needed(),
        ],
        [
            access[0].as_str(),
            access[1].as_str(),
            access[2].as_str(),
            access[3].as_str(),
        ]
    );
    let plain_keys = KEYS.iter().filter(|key| is_main_surface_key(key)).count() - FORMATTED.len();
    assert_eq!(
        pairs.len() + assembled.len() + access.len(),
        plain_keys,
        "every plain key has a literal above"
    );
    for key in FORMATTED {
        assert!(KEYS.contains(key), "{key}");
    }
}

#[test]
fn a_failed_input_switch_names_the_device_and_says_recording_continues() {
    assert_eq!(
        tr::controls::settings::switch_failed("USB Mic"),
        "Couldn't switch to USB Mic. The recording continues."
    );
}

#[test]
fn recovery_errors_name_the_folder_and_say_nothing_was_deleted() {
    let path = "/Users/me/Cap/recording.cap";
    assert_eq!(
        tr::main::recovery::error::nothing_saved(path),
        format!(
            "No video was saved before this recording stopped, so there is nothing to recover. Its files are still in {path}."
        )
    );
    assert_eq!(
        tr::main::recovery::error::rebuild_failed("concat failed", path),
        format!(
            "Cap could not rebuild this recording (concat failed). Nothing was deleted, and the original files are in {path}."
        )
    );
    assert_eq!(
        tr::main::recovery::error::storage("No space left on device", path),
        format!(
            "There is not enough free space to recover this recording (No space left on device). Free up some space and press Recover again. Nothing was deleted, and the files are in {path}."
        )
    );
}

#[test]
fn main_surface_messages_format_like_the_code_they_replaced() {
    assert_eq!(tr::main::slow_upload::use_resolution("480p"), "Use 480p");
    assert_eq!(tr::main::slow_upload::keep_resolution("4K"), "Keep 4K");
    for count in [0, 3, 4, 8] {
        assert_eq!(
            tr::main::device::format::channels(count),
            format!("{count} channels")
        );
    }
    let format = "1920×1080 @ 30fps".to_string();
    assert_eq!(
        tr::main::device::format::available(&format),
        format!("Available: {}", format)
    );
    let description = "48kHz Stereo".to_string();
    assert_eq!(
        Some(description.clone()).map(tr::main::device::format::available),
        Some(description).map(|description| format!("Available: {description}"))
    );
    let error = "input disconnected".to_string();
    assert_eq!(
        tr::main::device::format::apply_failed(&error),
        format!("Could not apply device format: {error}")
    );
    assert_eq!(
        tr::main::device::format::current("Default"),
        format!("Current: {}", "Default")
    );
    for clip_count in [2_u32, 3, 12] {
        assert_eq!(
            tr::main::library::clips(clip_count as usize),
            format!("{clip_count} clips")
        );
    }
    for remaining in [1_u32, 3, 10] {
        assert_eq!(
            tr::main::recording::starts_in(remaining),
            format!("Recording starts in {remaining}")
        );
    }
    assert_eq!(tr::main::recording::saving(42), "Saving... 42%");
    assert_eq!(tr::controls::stop::saving_percent(42), "42%");
    for bytes in [0_u64, 549_755_813, 3_373_259_571, 1_073_741_824_000] {
        let available = bytes as f64 / 1_073_741_824.0;
        let shown = format!("{:.2}", available);
        assert_eq!(
            tr::main::storage::can_start(&shown),
            format!(
                "Only {available:.2} GB is available on your recording drive. Cap will stop automatically if storage gets too low, preserving your recording."
            )
        );
        assert_eq!(
            tr::main::storage::blocked(&shown),
            format!(
                "Only {available:.2} GB is available on your recording drive. Free up space so at least 512 MB is available before recording."
            )
        );
    }
    let error = "permission denied".to_string();
    assert_eq!(
        tr::main::storage::check_failed(&error),
        format!("Could not check recording storage: {error}")
    );
}
