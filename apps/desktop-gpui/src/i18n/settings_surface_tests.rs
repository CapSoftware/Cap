use super::*;

/// Every key the settings surfaces own. The shortcut effects are pinned
/// separately, against every combination of settings that builds them, in
/// `settings_pages`'s `shortcut_effects_match_the_sentences_they_replaced`.
const PREFIXES: &[&str] = &[
    "settings.automations.",
    "settings.changelog.",
    "settings.cli.",
    "settings.experimental.",
    "settings.feedback.",
    "settings.integrations.",
    "settings.license.",
    "settings.mcp.",
    "settings.options.",
    "settings.prompt.",
    "settings.quality.",
    "settings.recordings.",
    "settings.screenshots.",
    "settings.shortcuts.",
    "settings.sidebar.",
    "settings.sign_in_required.",
    "settings.dictionary.",
];

const EFFECT_PREFIXES: &[&str] = &["settings.shortcuts.effect.", "settings.shortcuts.sentence."];

pub(super) fn is_settings_surface_key(key: &str) -> bool {
    PREFIXES.iter().any(|prefix| key.starts_with(prefix))
}

const FORMATTED: &[&str] = &[
    "settings.quality.studio.bitrate_value",
    "settings.quality.studio.frame_rate.description_match",
    "settings.quality.studio.resolution_up_to",
    "settings.sidebar.downloading",
    "settings.sidebar.downloading_progress",
    "settings.sidebar.installing",
    "settings.sidebar.restart_to_update",
    "settings.shortcuts.saved",
    "settings.shortcuts.saved_moved",
    "settings.shortcuts.conflict",
    "settings.shortcuts.shared",
    "settings.cli.load_failed",
    "settings.cli.installs_command",
    "settings.cli.path_missing",
    "settings.mcp.failed",
    "settings.dictionary.count",
    "settings.feedback.diagnostic.confirm_body",
    "settings.feedback.diagnostic.duration_option",
    "settings.changelog.version",
    "settings.integrations.managed_by",
    "settings.integrations.s3.guide_intro",
    "settings.integrations.gdrive.working_for",
    "settings.integrations.gdrive.used_of",
    "settings.integrations.gdrive.used",
    "settings.integrations.gdrive.cached",
    "settings.integrations.gdrive.updated",
    "settings.automations.summary_empty",
    "settings.automations.auto_name_empty",
];

#[test]
fn settings_surfaces_match_the_literals_they_replaced() {
    let pairs: &[(&str, &str)] = &[
        (tr::settings::prompt::ok(), "Ok"),
        (tr::settings::sidebar::account(), "Account"),
        (
            tr::settings::sidebar::click_to_sign_in(),
            "Click to sign in",
        ),
        (tr::settings::sidebar::signed_in(), "Signed in"),
        (tr::settings::sidebar::sign_in(), "Sign in"),
        (tr::settings::sidebar::sign_out(), "Sign out"),
        (tr::settings::sidebar::cancel_sign_in(), "Cancel sign in"),
        (
            tr::settings::sidebar::check_for_updates(),
            "Check for updates",
        ),
        (
            tr::settings::sidebar::checking_for_updates(),
            "Checking for updates…",
        ),
        (
            tr::settings::sidebar::previous_versions(),
            "View previous versions",
        ),
        (tr::settings::recordings::title(), "Recordings"),
        (
            tr::settings::recordings::description(),
            "Manage your recordings and perform actions.",
        ),
        (tr::settings::recordings::import(), "Import"),
        (
            tr::settings::recordings::empty_library(),
            "No recordings found",
        ),
        (tr::settings::recordings::show_all(), "Show all"),
        (tr::settings::recordings::empty::all(), "No recordings"),
        (
            tr::settings::recordings::empty::all_matching(),
            "No matching recordings",
        ),
        (
            tr::settings::recordings::empty::instant(),
            "No instant recordings",
        ),
        (
            tr::settings::recordings::empty::instant_matching(),
            "No matching instant recordings",
        ),
        (
            tr::settings::recordings::empty::studio(),
            "No studio recordings",
        ),
        (tr::settings::recordings::load_more(), "Load more"),
        (
            tr::settings::recordings::in_progress(),
            "Recording in progress",
        ),
        (tr::settings::recordings::failed(), "Recording failed"),
        (tr::settings::recordings::open_link(), "Open link"),
        (tr::settings::recordings::save_audio(), "Save audio"),
        (tr::settings::recordings::edit(), "Edit"),
        (tr::settings::recordings::retry_upload(), "Retry upload"),
        (
            tr::settings::recordings::open_bundle(),
            "Open recording bundle",
        ),
        (tr::settings::recordings::delete(), "Delete"),
        (
            tr::settings::recordings::corrupted_title(),
            "Recording is potentially corrupted",
        ),
        (
            tr::settings::recordings::corrupted_body(),
            "The recording failed so this file may have issues in the editor! If your having issues recovering the file please reach out to support!",
        ),
        (tr::settings::screenshots::title(), "Screenshots"),
        (
            tr::settings::screenshots::description(),
            "Manage your screenshots and perform actions.",
        ),
        (tr::settings::screenshots::import(), "Import image"),
        (
            tr::settings::screenshots::empty_library(),
            "No screenshots found",
        ),
        (tr::settings::screenshots::empty(), "No screenshots"),
        (
            tr::settings::screenshots::empty_matching(),
            "No matching screenshots",
        ),
        (tr::settings::screenshots::load_more(), "Load more"),
        (tr::settings::screenshots::copy(), "Copy to clipboard"),
        (tr::settings::screenshots::save_as(), "Export…"),
        (
            tr::settings::screenshots::screenshot_settings(),
            "Screenshot settings",
        ),
        (
            tr::settings::screenshots::save_hdr_original(),
            "Save HDR original (unedited)",
        ),
        (tr::settings::screenshots::open_folder(), "Open folder"),
        (tr::settings::screenshots::delete(), "Delete"),
        (
            tr::settings::quality::save_failed(),
            "Couldn't save your recording settings. Please try again.",
        ),
        (tr::settings::quality::studio::title(), "Studio mode"),
        (
            tr::settings::quality::studio::description(),
            "Records automatically at your screen's full resolution, up to 4K, and saves it to your computer for editing. You don't need to change anything here.",
        ),
        (tr::settings::quality::studio::resolution(), "Resolution"),
        (tr::settings::quality::studio::automatic(), "Automatic"),
        (
            tr::settings::quality::studio::resolution_description(),
            "Set automatically to your screen's full resolution, up to 4K. Windows and areas record at their own size.",
        ),
        (
            tr::settings::quality::studio::resolution_description_several(),
            "Set automatically to each screen's full resolution, up to 4K. Windows and areas record at their own size.",
        ),
        (
            tr::settings::quality::studio::resolution_description_compatibility(),
            "Set automatically to each screen's full resolution, up to 4K. With a camera on, the Smaller files setting records at up to 1600 × 1000.",
        ),
        (tr::settings::quality::studio::recommended(), "Recommended"),
        (tr::settings::quality::studio::balanced(), "Balanced"),
        (
            tr::settings::quality::studio::balanced_description(),
            "Sharp detail at a sensible file size. Right for most recordings.",
        ),
        (
            tr::settings::quality::studio::compatibility(),
            "Smaller files",
        ),
        (
            tr::settings::quality::studio::compatibility_description(),
            "Saves disk space. Fine detail can soften, most of all on camera.",
        ),
        (tr::settings::quality::studio::ultra(), "Maximum detail"),
        (
            tr::settings::quality::studio::ultra_description(),
            "Keeps the most detail for heavy editing. Uses the most disk space.",
        ),
        (
            tr::settings::quality::studio::frame_rate::label(),
            "Frame rate",
        ),
        (
            tr::settings::quality::studio::frame_rate::description(),
            "Studio mode records up to this rate and never faster than your display refreshes. With a camera on, it records at 30 FPS or less.",
        ),
        (
            tr::settings::quality::studio::frame_rate::description_high(),
            "Recording above 60 FPS uses more CPU and disk space, and some computers encode it in software. Studio mode never records faster than your display refreshes. With a camera on, it records at 30 FPS or less.",
        ),
        (
            tr::settings::quality::studio::frame_rate::fps_24(),
            "24 FPS",
        ),
        (
            tr::settings::quality::studio::frame_rate::fps_25(),
            "25 FPS",
        ),
        (
            tr::settings::quality::studio::frame_rate::fps_30(),
            "30 FPS",
        ),
        (
            tr::settings::quality::studio::frame_rate::fps_60(),
            "60 FPS (recommended)",
        ),
        (
            tr::settings::quality::studio::frame_rate::fps_120(),
            "120 FPS",
        ),
        (
            tr::settings::quality::studio::frame_rate::fps_144(),
            "144 FPS",
        ),
        (
            tr::settings::quality::studio::frame_rate::fps_165(),
            "165 FPS",
        ),
        (
            tr::settings::quality::studio::frame_rate::fps_240(),
            "240 FPS",
        ),
        (
            tr::settings::quality::studio::frame_rate::match_display(),
            "Match display",
        ),
        (tr::settings::quality::studio::custom(), "Custom"),
        (
            tr::settings::quality::studio::custom_description(),
            "Set the screen recording bitrate yourself.",
        ),
        (tr::settings::quality::studio::bitrate(), "Bitrate"),
        (
            tr::settings::quality::studio::bitrate_description(),
            "Higher keeps more detail and makes larger files. Very high values can be more than your computer's encoder delivers.",
        ),
        (tr::settings::quality::instant::title(), "Instant mode"),
        (
            tr::settings::quality::instant::description(),
            "Cap uploads as you record. For more detail, record in Studio mode and export up to 4K.",
        ),
        (
            tr::settings::quality::instant::auto_resolution(),
            "Auto resolution",
        ),
        (
            tr::settings::quality::instant::auto_resolution_description(),
            "When you start recording, Cap uses recent upload speeds to choose a resolution between 480p and your maximum.",
        ),
        (
            tr::settings::quality::instant::max_resolution(),
            "Maximum resolution",
        ),
        (
            tr::settings::quality::instant::free_plan(),
            "Record up to 720p on the free plan or up to 4K with Cap Pro.",
        ),
        (
            tr::settings::quality::instant::res_480p(),
            "Smallest files for very slow connections.",
        ),
        (
            tr::settings::quality::instant::res_720p(),
            "Smaller files for slower connections.",
        ),
        (
            tr::settings::quality::instant::res_1080p(),
            "Sharp text at a practical upload size.",
        ),
        (
            tr::settings::quality::instant::res_1440p(),
            "Extra detail for large, high-resolution screens.",
        ),
        (
            tr::settings::quality::instant::res_4k(),
            "The most detail. Best on a fast connection.",
        ),
        (tr::settings::quality::sharing::title(), "Sharing"),
        (
            tr::settings::quality::sharing::auto_open(),
            "Open share links automatically",
        ),
        (
            tr::settings::quality::sharing::auto_open_description(),
            "Open the link in your browser when an upload finishes.",
        ),
        (
            tr::settings::options::studio_quality::compatibility(),
            "Compatibility",
        ),
        (
            tr::settings::options::studio_quality::balanced(),
            "Balanced",
        ),
        (tr::settings::options::studio_quality::ultra(), "Ultra"),
        (tr::settings::options::main_window_start::close(), "Close"),
        (
            tr::settings::options::main_window_start::minimise(),
            "Minimise",
        ),
        (
            tr::settings::options::window_capture::screen_region(),
            "Screen region",
        ),
        (
            tr::settings::options::window_capture::focused_window(),
            "Focused window",
        ),
        (
            tr::settings::options::post_studio::open_editor(),
            "Open editor",
        ),
        (
            tr::settings::options::post_studio::show_overlay(),
            "Show in overlay",
        ),
        (
            tr::settings::options::post_studio::do_nothing(),
            "Do nothing",
        ),
        (
            tr::settings::options::post_screenshot::open_editor(),
            "Open editor",
        ),
        (
            tr::settings::options::post_screenshot::copy(),
            "Copy to clipboard",
        ),
        (
            tr::settings::options::post_screenshot::copy_and_open_editor(),
            "Copy and open editor",
        ),
        (
            tr::settings::options::post_screenshot::do_nothing(),
            "Do nothing",
        ),
        (
            tr::settings::options::post_deletion::do_nothing(),
            "Do nothing",
        ),
        (
            tr::settings::options::post_deletion::reopen(),
            "Reopen recording window",
        ),
        (tr::settings::options::preview_quality::quarter(), "Quarter"),
        (tr::settings::options::preview_quality::half(), "Half"),
        (tr::settings::options::preview_quality::full(), "Full"),
        (tr::settings::shortcuts::screenshots_title(), "Screenshots"),
        (
            tr::settings::shortcuts::screenshots_description(),
            "Shortcuts work from any app. Click one to change it.",
        ),
        (tr::settings::shortcuts::recording_title(), "Recording"),
        (
            tr::settings::shortcuts::recording_description(),
            "Start a recording without opening Cap first.",
        ),
        (tr::settings::shortcuts::cancelling_title(), "Cancelling"),
        (
            tr::settings::shortcuts::cancelling_description(),
            "For screenshots and recordings started from a shortcut or the tray.",
        ),
        (
            tr::settings::shortcuts::closing_editor_title(),
            "Closing the editor",
        ),
        (
            tr::settings::shortcuts::closing_editor_description(),
            "For the screenshot editor and the video editor.",
        ),
        (
            tr::settings::shortcuts::while_recording_title(),
            "While recording",
        ),
        (
            tr::settings::shortcuts::after_screenshot::title(),
            "After a screenshot",
        ),
        (
            tr::settings::shortcuts::after_screenshot::hint(),
            "For every screenshot, from a shortcut or from Cap",
        ),
        (tr::settings::screenshots::hdr::label(), "HDR screenshots"),
        (
            tr::settings::screenshots::hdr::description(),
            "Keep the HDR original alongside the PNG when available. Cap uses the SDR version for editing, copying and sharing.",
        ),
        (
            tr::settings::shortcuts::after_studio::title(),
            "After a Studio recording",
        ),
        (
            tr::settings::shortcuts::after_studio::hint(),
            "When you stop",
        ),
        (
            tr::settings::shortcuts::after_instant::title(),
            "After an Instant recording",
        ),
        (
            tr::settings::shortcuts::after_instant::hint(),
            "The share link is always copied",
        ),
        (
            tr::settings::shortcuts::outcome::saved_to_library(),
            "Saved to library",
        ),
        (
            tr::settings::shortcuts::outcome::studio_open_editor(),
            "Open editor",
        ),
        (
            tr::settings::shortcuts::outcome::studio_open_editor_hint(),
            "Edit right away",
        ),
        (
            tr::settings::shortcuts::outcome::studio_show_overlay(),
            "Show overlay",
        ),
        (
            tr::settings::shortcuts::outcome::studio_show_overlay_hint(),
            "Copy, share or export",
        ),
        (
            tr::settings::shortcuts::outcome::studio_do_nothing(),
            "Do nothing",
        ),
        (
            tr::settings::shortcuts::outcome::instant_open_link(),
            "Open link",
        ),
        (
            tr::settings::shortcuts::outcome::instant_open_link_hint(),
            "In your browser",
        ),
        (
            tr::settings::shortcuts::outcome::instant_show_cap(),
            "Show Cap",
        ),
        (
            tr::settings::shortcuts::outcome::instant_show_cap_hint(),
            "Back to the recorder",
        ),
        (
            tr::settings::shortcuts::outcome::instant_copy_link(),
            "Copy link only",
        ),
        (
            tr::settings::shortcuts::outcome::instant_copy_link_hint(),
            "Nothing opens",
        ),
        (
            tr::settings::shortcuts::on_cancel::title(),
            "When you cancel",
        ),
        (
            tr::settings::shortcuts::on_cancel::hint(),
            "Esc or closing the picker",
        ),
        (
            tr::settings::shortcuts::outcome::cancel_show_cap(),
            "Show Cap",
        ),
        (
            tr::settings::shortcuts::outcome::cancel_show_cap_hint(),
            "Back to the recorder",
        ),
        (
            tr::settings::shortcuts::outcome::cancel_stay_hidden(),
            "Stay hidden",
        ),
        (
            tr::settings::shortcuts::outcome::cancel_stay_hidden_hint(),
            "Unless Cap was open",
        ),
        (
            tr::settings::shortcuts::on_editor_close::title(),
            "When you close the editor",
        ),
        (
            tr::settings::shortcuts::on_editor_close::hint(),
            "After the last one closes",
        ),
        (
            tr::settings::shortcuts::outcome::editor_close_show_cap(),
            "Show Cap",
        ),
        (
            tr::settings::shortcuts::outcome::editor_close_show_cap_hint(),
            "Back to the recorder",
        ),
        (
            tr::settings::shortcuts::outcome::editor_close_stay_hidden(),
            "Stay hidden",
        ),
        (
            tr::settings::shortcuts::outcome::editor_close_stay_hidden_hint(),
            "Until you open Cap",
        ),
        (
            tr::settings::shortcuts::label::screenshot_area(),
            "Screenshot area",
        ),
        (
            tr::settings::shortcuts::label::screenshot_window(),
            "Screenshot window",
        ),
        (
            tr::settings::shortcuts::label::screenshot_display(),
            "Screenshot display",
        ),
        (
            tr::settings::shortcuts::label::start_studio(),
            "Start Studio recording",
        ),
        (
            tr::settings::shortcuts::label::start_instant(),
            "Start Instant recording",
        ),
        (
            tr::settings::shortcuts::label::record_area(),
            "Record an area",
        ),
        (
            tr::settings::shortcuts::label::record_window(),
            "Record a window",
        ),
        (
            tr::settings::shortcuts::label::record_display(),
            "Record a display",
        ),
        (
            tr::settings::shortcuts::label::open_picker(),
            "Open recording picker",
        ),
        (
            tr::settings::shortcuts::label::cycle_mode(),
            "Cycle recording mode",
        ),
        (tr::settings::shortcuts::label::stop(), "Stop recording"),
        (tr::settings::shortcuts::label::add_marker(), "Add marker"),
        (
            tr::settings::shortcuts::label::toggle_drawing(),
            "Draw on screen",
        ),
        (tr::settings::shortcuts::label::pause(), "Pause or resume"),
        (
            tr::settings::shortcuts::label::restart(),
            "Restart recording",
        ),
        (tr::settings::shortcuts::label::fallback(), "Shortcut"),
        (
            tr::settings::shortcuts::needs_modifier_macos(),
            "Include ⌘, ⌃ or ⌥ so the shortcut doesn't get in the way of typing.",
        ),
        (
            tr::settings::shortcuts::needs_modifier_other(),
            "Include Ctrl, Alt or Win so the shortcut doesn't get in the way of typing.",
        ),
        (
            tr::settings::shortcuts::unsupported_key(),
            "That key can't be used in a shortcut. Try a letter, number or F-key.",
        ),
        (
            tr::settings::shortcuts::recording_hint(),
            "Press the keys you want to use. Esc cancels, Delete removes it.",
        ),
        (
            tr::settings::shortcuts::blocked_while_recording(),
            "Shortcuts can't be changed while this recording holds its stop key. Stop recording first.",
        ),
        (
            tr::settings::shortcuts::unavailable(),
            "Another app or the system already uses this shortcut. Click to choose a different one.",
        ),
        (tr::settings::shortcuts::type_shortcut(), "Type shortcut…"),
        (tr::settings::shortcuts::not_set(), "Not set"),
        (tr::settings::shortcuts::replace(), "Replace"),
        (
            tr::settings::shortcuts::label::start_selected(),
            "Start in selected mode",
        ),
        (tr::settings::mcp::arguments(), "Arguments"),
        (tr::settings::mcp::both(), "Record & edit"),
        (tr::settings::mcp::capture(), "Record"),
        (tr::settings::mcp::checking(), "Checking…"),
        (tr::settings::mcp::cloud(), "Cloud only"),
        (
            tr::settings::mcp::conflict(),
            "This agent's existing MCP configuration for 'cap' is incompatible. Check its settings and retry.",
        ),
        (tr::settings::mcp::copy_config(), "Copy config"),
        (tr::settings::mcp::custom(), "Use any MCP client over stdio"),
        (
            tr::settings::mcp::description(),
            "Choose what each agent can do in Cap. Only allow recording for agents you trust with your screen, camera and microphone.",
        ),
        (tr::settings::mcp::disable(), "Disable"),
        (tr::settings::mcp::disabling(), "Disabling…"),
        (tr::settings::mcp::edit(), "Edit"),
        (tr::settings::mcp::enable(), "Enable"),
        (tr::settings::mcp::enabled(), "Local access enabled"),
        (tr::settings::mcp::enabling(), "Enabling…"),
        (tr::settings::mcp::fields(), "Fields"),
        (tr::settings::mcp::hide(), "Hide"),
        (
            tr::settings::mcp::instructions(),
            "Add Cap to your client’s MCP settings, then restart it. Merge this entry with any existing servers.",
        ),
        (tr::settings::mcp::other_agent(), "Other agent"),
        (
            tr::settings::mcp::passed(),
            "Cap’s MCP server responded with the selected tools.",
        ),
        (
            tr::settings::mcp::restart(),
            "Restart your agent after changes. Cloud tools stay available when local access is off. No CLI install needed.",
        ),
        (tr::settings::mcp::setup(), "Set up"),
        (tr::settings::mcp::test(), "Test server"),
        (tr::settings::mcp::testing(), "Testing…"),
        (tr::settings::mcp::title(), "Connect your agent"),
        (tr::settings::cli::title(), "Command line"),
        (
            tr::settings::cli::description(),
            "Install the Cap command for terminals, agents, scripts, and local automation.",
        ),
        (tr::settings::cli::retry(), "Retry"),
        (tr::settings::cli::repairing(), "Repairing..."),
        (tr::settings::cli::installing(), "Installing..."),
        (tr::settings::cli::repair(), "Repair"),
        (tr::settings::cli::install(), "Install CLI"),
        (tr::settings::cli::installed(), "Installed"),
        (tr::settings::cli::not_installed(), "Not installed"),
        (tr::settings::cli::removing(), "Removing..."),
        (tr::settings::cli::remove(), "Remove"),
        (tr::settings::cli::command(), "Command"),
        (tr::settings::cli::target(), "Target"),
        (
            tr::settings::cli::path_configured(),
            "Added cap to your PATH. Restart your terminal to use it, or run this now:",
        ),
        (tr::settings::cli::copy(), "Copy"),
        (tr::settings::dictionary::title(), "Dictionary"),
        (
            tr::settings::dictionary::description(),
            "How names and terms are spelled in meeting notes, transcripts, captions and Ask.",
        ),
        (
            tr::settings::dictionary::placeholder(),
            "Add a name or term, like Cap",
        ),
        (tr::settings::dictionary::sounds_like(), "+ Sounds like"),
        (
            tr::settings::dictionary::row_description(),
            "Names and terms Cap spells right everywhere.",
        ),
        (
            tr::settings::dictionary::sounds_placeholder(),
            "Heard as, like Kap",
        ),
        (
            tr::settings::dictionary::how(),
            "Type the right spelling. If a transcript keeps getting a word wrong, add what it writes under Sounds like, or right-click the word in a transcript.",
        ),
        (tr::settings::dictionary::words(), "Words"),
        (tr::settings::dictionary::edit(), "Edit"),
        (tr::settings::experimental::reliability(), "Reliability"),
        (tr::settings::experimental::muxer(), "Out-of-process muxer"),
        (
            tr::settings::experimental::muxer_description(),
            "Run the fragmented-MP4 muxer in an isolated subprocess so muxer crashes can't take down your recording. Requires the bundled cap-muxer binary.",
        ),
        (
            tr::settings::experimental::protected(),
            "Protected recording",
        ),
        (
            tr::settings::experimental::protected_description(),
            "Keeps recording if part of Cap's recorder stops. Uses a little more CPU and memory.",
        ),
        (tr::settings::feedback::title(), "Feedback"),
        (
            tr::settings::feedback::description(),
            "Report a problem or suggest an improvement.",
        ),
        (
            tr::settings::feedback::placeholder(),
            "What happened? Include the steps to reproduce it and what you expected.",
        ),
        (
            tr::settings::feedback::submit_failed(),
            "Failed to submit feedback",
        ),
        (
            tr::settings::feedback::thanks(),
            "Thank you for your feedback!",
        ),
        (tr::settings::feedback::submitting(), "Submitting..."),
        (tr::settings::feedback::submit(), "Send feedback"),
        (tr::settings::feedback::join_discord(), "Join Discord"),
        (tr::settings::feedback::performance(), "Performance"),
        (tr::settings::feedback::frame_time(), "UI draw time"),
        (tr::settings::feedback::cpu(), "Cap CPU"),
        (tr::settings::feedback::logs_title(), "App logs"),
        (tr::settings::feedback::memory(), "Cap memory"),
        (tr::settings::feedback::disk_free(), "Free space"),
        (tr::settings::feedback::peak(), "Peak"),
        (tr::settings::feedback::live(), "Live"),
        (tr::settings::feedback::paused(), "Paused"),
        (tr::settings::feedback::pause(), "Pause"),
        (tr::settings::feedback::resume(), "Resume"),
        (tr::settings::feedback::report(), "View report"),
        (tr::settings::feedback::hide_report(), "Hide report"),
        (tr::settings::feedback::copy_metrics(), "Copy metrics"),
        (tr::settings::feedback::copy_agent(), "Copy for agent"),
        (tr::settings::feedback::attach(), "Attach diagnostics"),
        (
            tr::settings::feedback::privacy(),
            "Diagnostics stay on this device until you share them. They exclude logs, file paths and recordings.",
        ),
        (
            tr::settings::feedback::agent_hint(),
            "Copy for agent includes your message, metrics and instructions for a Cap pull request.",
        ),
        (tr::settings::feedback::recent(), "Recent activity"),
        (
            tr::settings::feedback::no_activity(),
            "No recent operations",
        ),
        (
            tr::settings::feedback::email_notice(),
            "Cap will email you a copy of your message and diagnostics. The report excludes logs, paths and recordings.",
        ),
        (tr::settings::feedback::failed(), "Failed"),
        (tr::settings::feedback::interrupted(), "Interrupted"),
        (tr::settings::feedback::running(), "In progress"),
        (tr::settings::feedback::completed(), "Completed"),
        (tr::settings::feedback::observed(), "Observed"),
        (
            tr::settings::feedback::unclean_exit(),
            "Cap didn’t quit cleanly last time.",
        ),
        (
            tr::settings::feedback::frozen(),
            "The report is paused for review. Resume to refresh it.",
        ),
        (tr::settings::feedback::debug_title(), "Troubleshooting"),
        (
            tr::settings::feedback::debug_description(),
            "Share redacted logs and device details with support. Logs can still contain personal information.",
        ),
        (tr::settings::feedback::uploading(), "Uploading..."),
        (tr::settings::feedback::upload_logs(), "Upload logs"),
        (
            tr::settings::feedback::upload_sent(),
            "Sent. Thank you -- this helps us find the problem.",
        ),
        (
            tr::settings::feedback::upload_interrupted(),
            "The upload was interrupted",
        ),
        (
            tr::settings::feedback::confirm_logs(),
            "Upload logs and device details?",
        ),
        (
            tr::settings::feedback::confirm_report(),
            "Upload the full report and logs?",
        ),
        (
            tr::settings::feedback::full_report_notice(),
            "This includes redacted logs, device names, recording metadata and settings. Some personal details may remain. No media files are sent.",
        ),
        (
            tr::settings::feedback::system_loading(),
            "Loading system information...",
        ),
        (
            tr::settings::feedback::sync_details(),
            "Check audio timing, permissions and recording devices.",
        ),
        (tr::settings::feedback::configure(), "Set up"),
        (tr::settings::feedback::less(), "Show less"),
        (
            tr::settings::feedback::diagnostic::title(),
            "Audio & video sync test",
        ),
        (
            tr::settings::feedback::diagnostic::description(),
            "Records a short flashing/beeping test pattern, measures how far the picture and sound drift apart, and snapshots your displays, cameras, microphones, disk space and recording settings. Nothing is sent anywhere until you choose to send it.",
        ),
        (
            tr::settings::feedback::diagnostic::stop_recording_first(),
            "Stop the current recording before running a diagnostic.",
        ),
        (
            tr::settings::feedback::diagnostic::confirm_title(),
            "Run diagnostic?",
        ),
        (tr::settings::feedback::diagnostic::run(), "Run diagnostic"),
        (
            tr::settings::feedback::diagnostic::no_cli(),
            "The Cap command-line tool was not found next to this build, so the report will cover your environment only.",
        ),
        (
            tr::settings::feedback::diagnostic::no_cli_sync(),
            "The Cap command-line tool was not found next to this build, so the sync test could not run.",
        ),
        (
            tr::settings::feedback::diagnostic::warning_title(),
            "The test takes over your screen and makes noise.",
        ),
        (
            tr::settings::feedback::diagnostic::warning_body(),
            "A fullscreen window flashes black and white while 1kHz beeps play through your speakers, and Cap records it and measures how far the picture and the sound have drifted apart. Leave the machine alone while it runs. Both modes together take a couple of minutes.",
        ),
        (
            tr::settings::feedback::diagnostic::mode_label(),
            "Recording mode",
        ),
        (
            tr::settings::feedback::diagnostic::mode_description(),
            "Which pipeline to test. Both runs the studio leg and then the instant one.",
        ),
        (
            tr::settings::feedback::diagnostic::duration_label(),
            "Test duration",
        ),
        (
            tr::settings::feedback::diagnostic::duration_description(),
            "Longer runs are more sensitive to slow drift.",
        ),
        (
            tr::settings::feedback::diagnostic::mic_label(),
            "Test microphone",
        ),
        (
            tr::settings::feedback::diagnostic::mic_description(),
            "Also record your microphone and check that it hears the beeps in time. Needs speakers the mic can actually hear.",
        ),
        (tr::settings::feedback::diagnostic::sending(), "Sending..."),
        (tr::settings::feedback::diagnostic::send(), "Send to Cap"),
        (tr::settings::feedback::diagnostic::show_file(), "Show file"),
        (tr::settings::feedback::diagnostic::run_again(), "Run again"),
        (tr::settings::feedback::diagnostic::try_again(), "Try again"),
        (tr::settings::feedback::diagnostic::verdict::pass(), "Pass"),
        (tr::settings::feedback::diagnostic::verdict::warn(), "Warn"),
        (tr::settings::feedback::diagnostic::verdict::fail(), "Fail"),
        (
            tr::settings::feedback::diagnostic::verdict::inconclusive(),
            "Inconclusive",
        ),
        (
            tr::settings::feedback::diagnostic::verdict::environment_only(),
            "Environment only",
        ),
        (tr::settings::sign_in_required::title(), "Sign in required"),
        (
            tr::settings::sign_in_required::body(),
            "Please sign in to continue. Alternatively, email hello@cap.so or join our Discord at cap.link/discord",
        ),
        (tr::settings::changelog::loading(), "Loading changelog..."),
        (
            tr::settings::changelog::fetch_failed(),
            "Failed to fetch changelog",
        ),
        (tr::settings::changelog::new(), "New"),
        (tr::settings::license::title(), "Plan & license"),
        (
            tr::settings::license::description(),
            "Your Cap plan and desktop license, in one place.",
        ),
        (tr::settings::license::plan_title(), "Your plan"),
        (
            tr::settings::license::pro_description(),
            "Your account includes cloud sharing, Pro features and a desktop license for commercial use.",
        ),
        (tr::settings::license::desktop_name(), "Desktop license"),
        (
            tr::settings::license::desktop_description(),
            "Your desktop license covers commercial recording and editing. Cap Pro adds cloud sharing and collaboration features.",
        ),
        (
            tr::settings::license::free_description(),
            "Record and edit locally for personal use. Choose a paid plan for commercial use or more cloud features.",
        ),
        (tr::settings::license::checking(), "Checking…"),
        (tr::settings::license::refresh(), "Refresh plan"),
        (
            tr::settings::license::refresh_failed(),
            "Couldn't refresh your plan. Please try again.",
        ),
        (
            tr::settings::license::sign_in_hint(),
            "Already have Cap Pro? Sign in with your account from the sidebar.",
        ),
        (tr::settings::license::explore_title(), "Explore plans"),
        (
            tr::settings::license::explore_description(),
            "Compare current pricing and everything included on our website.",
        ),
        (
            tr::settings::license::explore_desktop(),
            "Desktop license · Commercial use of the desktop recorder and editor.",
        ),
        (
            tr::settings::license::explore_pro(),
            "Cap Pro · A desktop license, plus cloud sharing, AI features and collaboration.",
        ),
        (
            tr::settings::license::view_pricing(),
            "View plans & pricing ↗",
        ),
        (
            tr::settings::license::opens_pricing(),
            "Opens cap.so/pricing in your browser.",
        ),
        (tr::settings::license::active_title(), "Desktop license"),
        (tr::settings::license::key(), "License key"),
        (tr::settings::license::expires(), "Expires"),
        (tr::settings::license::deactivate(), "Deactivate license"),
        (tr::settings::license::deactivating(), "Deactivating..."),
        (
            tr::settings::license::deactivate_failed(),
            "Couldn't deactivate your license. Check your connection and try again.",
        ),
        (tr::settings::license::have_key(), "Have a license key?"),
        (tr::settings::license::placeholder(), "License key"),
        (tr::settings::license::activating(), "Activating..."),
        (tr::settings::license::activate(), "Activate license"),
        (tr::settings::license::no_instance(), "No instance ID found"),
        (
            tr::settings::license::save_failed(),
            "Failed to save the license",
        ),
        (tr::settings::integrations::title(), "Integrations"),
        (
            tr::settings::integrations::description(),
            "Configure integrations to extend Cap's functionality and connect with third-party services.",
        ),
        (
            tr::settings::integrations::google_drive_description(),
            "Connect Google Drive for new shareable link uploads. Cap stores new videos in a private Cap folder in your Drive and continues serving them through Cap after normal access checks.",
        ),
        (tr::settings::integrations::s3_name(), "S3 config"),
        (
            tr::settings::integrations::s3_description(),
            "Connect your own S3 bucket for complete control over your data storage. All new shareable link uploads will be automatically uploaded to your configured S3 bucket, ensuring you maintain complete ownership and control over your content. Perfect for organizations requiring data sovereignty and custom storage policies.",
        ),
        (
            tr::settings::integrations::managed(),
            "Managed by your organization",
        ),
        (tr::settings::integrations::upgrade(), "Upgrade to Pro"),
        (tr::settings::integrations::configure(), "Configure"),
        (
            tr::settings::integrations::request_timed_out(),
            "The request timed out",
        ),
        (
            tr::settings::integrations::s3::configuration(),
            "Configuration",
        ),
        (
            tr::settings::integrations::s3::guide(),
            "Storage config guide",
        ),
        (
            tr::settings::integrations::s3::provider(),
            "Storage provider",
        ),
        (
            tr::settings::integrations::s3::other_provider(),
            "Other S3-Compatible",
        ),
        (
            tr::settings::integrations::s3::access_key(),
            "Access key ID",
        ),
        (
            tr::settings::integrations::s3::secret_key(),
            "Secret access key",
        ),
        (tr::settings::integrations::s3::endpoint(), "Endpoint"),
        (tr::settings::integrations::s3::bucket(), "Bucket name"),
        (tr::settings::integrations::s3::region(), "Region"),
        (tr::settings::integrations::s3::removing(), "Removing..."),
        (tr::settings::integrations::s3::remove(), "Remove config"),
        (tr::settings::integrations::s3::testing(), "Testing..."),
        (tr::settings::integrations::s3::test(), "Test connection"),
        (tr::settings::integrations::s3::saving(), "Saving..."),
        (
            tr::settings::integrations::s3::fetch_failed(),
            "Failed to fetch S3 config",
        ),
        (
            tr::settings::integrations::s3::saved(),
            "S3 configuration saved successfully",
        ),
        (
            tr::settings::integrations::s3::save_failed(),
            "Failed to save S3 config",
        ),
        (
            tr::settings::integrations::s3::deleted(),
            "S3 configuration deleted successfully",
        ),
        (
            tr::settings::integrations::s3::delete_failed(),
            "Failed to delete S3 config",
        ),
        (
            tr::settings::integrations::s3::test_ok(),
            "S3 configuration test successful! Connection is working.",
        ),
        (
            tr::settings::integrations::s3::test_failed(),
            "S3 connection test failed. Check your config and network connection.",
        ),
        (
            tr::settings::integrations::s3::test_timeout(),
            "Connection test timed out after 5 seconds. Please check your endpoint URL and network connection.",
        ),
        (
            tr::settings::integrations::gdrive::connection_title(),
            "Connection",
        ),
        (
            tr::settings::integrations::gdrive::connection_description(),
            "Google Drive stores new uploads in a private Cap folder in your Drive. Existing Cap-hosted and S3 videos keep using their current storage.",
        ),
        (
            tr::settings::integrations::gdrive::active_for_uploads(),
            "Active for new uploads",
        ),
        (
            tr::settings::integrations::gdrive::connected_inactive(),
            "Connected but not active",
        ),
        (
            tr::settings::integrations::gdrive::not_connected(),
            "Not connected",
        ),
        (
            tr::settings::integrations::gdrive::refreshing(),
            "Refreshing...",
        ),
        (tr::settings::integrations::gdrive::refresh(), "Refresh"),
        (tr::settings::integrations::gdrive::waiting(), "Waiting..."),
        (tr::settings::integrations::gdrive::opening(), "Opening..."),
        (
            tr::settings::integrations::gdrive::connect(),
            "Connect Google Drive",
        ),
        (tr::settings::integrations::gdrive::active(), "Active"),
        (
            tr::settings::integrations::gdrive::use_drive(),
            "Use Google Drive",
        ),
        (tr::settings::integrations::gdrive::use_s3(), "Use S3"),
        (tr::settings::integrations::gdrive::testing(), "Testing..."),
        (tr::settings::integrations::gdrive::test(), "Test"),
        (
            tr::settings::integrations::gdrive::disconnect(),
            "Disconnect",
        ),
        (
            tr::settings::integrations::gdrive::connect_failed(),
            "Failed to start Google Drive connection",
        ),
        (
            tr::settings::integrations::gdrive::finish_in_browser(),
            "Finish connecting Google Drive in your browser, then return here and refresh.",
        ),
        (
            tr::settings::integrations::gdrive::working(),
            "Google Drive connection is working",
        ),
        (
            tr::settings::integrations::gdrive::test_failed(),
            "Google Drive connection test failed",
        ),
        (
            tr::settings::integrations::gdrive::set_active_failed(),
            "Failed to update active storage provider",
        ),
        (
            tr::settings::integrations::gdrive::disconnected(),
            "Google Drive disconnected",
        ),
        (
            tr::settings::integrations::gdrive::disconnect_failed(),
            "Failed to disconnect Google Drive",
        ),
        (tr::settings::integrations::gdrive::storage(), "Storage"),
        (tr::settings::integrations::gdrive::remaining(), "Remaining"),
        (
            tr::settings::integrations::gdrive::drive_files(),
            "Drive files",
        ),
        (tr::settings::integrations::gdrive::trash(), "Trash"),
        (tr::settings::automations::title(), "Automations"),
        (
            tr::settings::automations::description(),
            "Rules are shared with the Cap CLI. Cap runs enabled rules automatically.",
        ),
        (tr::settings::automations::templates_title(), "Templates"),
        (
            tr::settings::automations::templates_description(),
            "One click to add a ready-made automation. Tweak anything afterwards.",
        ),
        (
            tr::settings::automations::save_failed(),
            "Failed to save automations. Your changes have not been saved.",
        ),
        (tr::settings::automations::retry_save(), "Retry save"),
        (
            tr::settings::automations::empty_title(),
            "No automations yet",
        ),
        (
            tr::settings::automations::empty_description(),
            "Pick a template below to get started in one click, or build your own from scratch.",
        ),
        (
            tr::settings::automations::start_from_scratch(),
            "Start from scratch",
        ),
        (tr::settings::automations::new(), "New automation"),
        (
            tr::settings::automations::status::enabled_saved(),
            "Enabled · Saved",
        ),
        (
            tr::settings::automations::status::disabled_saved(),
            "Disabled · Saved",
        ),
        (
            tr::settings::automations::status::enabled_unsaved(),
            "Enabled · Not saved",
        ),
        (
            tr::settings::automations::status::disabled_unsaved(),
            "Disabled · Not saved",
        ),
        (tr::settings::automations::enabled(), "Enabled"),
        (tr::settings::automations::name(), "Name"),
        (tr::settings::automations::match_all(), "Match all"),
        (tr::settings::automations::match_any(), "Match any"),
        (tr::settings::automations::add_condition(), "Add condition"),
        (tr::settings::automations::add_action(), "Add action"),
        (
            tr::settings::automations::check_compatibility(),
            "Check compatibility",
        ),
        (tr::settings::automations::delete(), "Delete"),
        (
            tr::settings::automations::dangerous(),
            "This automation runs commands or sends network requests with your permissions. Only use values you trust.",
        ),
        (
            tr::settings::automations::compatibility_checked(),
            "Compatibility checked: every action in this automation runs in Cap. No actions were run.",
        ),
        (
            tr::settings::automations::action_unsupported(),
            "Cap doesn't run this action yet, so it is skipped.",
        ),
        (
            tr::settings::automations::delete_guarded(),
            "Deletes the recording only once the step above succeeds and its file is checked, and keeps the editor closed so it can. Otherwise everything is kept.",
        ),
        (
            tr::settings::automations::delete_needs_copy(),
            "Nothing will be deleted. Put an Export with profile to a folder you choose, or a Save to location, right above this step.",
        ),
        (
            tr::settings::automations::notify_needs_setting(),
            "Shows only while System notifications is on in General settings.",
        ),
        (
            tr::settings::automations::compatibility_unsupported(),
            "Compatibility checked: text recognition doesn't run in Cap yet and will be skipped. The other actions run. No actions were run.",
        ),
        (
            tr::settings::automations::condition_never_matches(),
            "This condition never matches for the selected trigger.",
        ),
        (
            tr::settings::automations::action_no_effect(),
            "This action has no effect for the selected trigger.",
        ),
        (tr::settings::automations::browse(), "Browse"),
        (
            tr::settings::automations::copy_link(),
            "Copy link to clipboard",
        ),
        (
            tr::settings::automations::open_in_browser(),
            "Open in browser",
        ),
        (
            tr::settings::automations::run_through_shell(),
            "Run through shell",
        ),
        (
            tr::settings::automations::no_presets(),
            "No presets yet. Create one in the editor first.",
        ),
        (tr::settings::automations::field::source(), "Source"),
        (tr::settings::automations::field::folder(), "Folder"),
        (
            tr::settings::automations::field::filename(),
            "Filename template (optional)",
        ),
        (
            tr::settings::automations::field::organization(),
            "Organization ID (optional)",
        ),
        (tr::settings::automations::field::program(), "Program"),
        (
            tr::settings::automations::field::arguments(),
            "Arguments (space-separated)",
        ),
        (tr::settings::automations::field::url(), "URL"),
        (tr::settings::automations::field::method(), "Method"),
        (
            tr::settings::automations::field::body_template(),
            "Body template (optional)",
        ),
        (tr::settings::automations::field::title(), "Title"),
        (tr::settings::automations::field::body(), "Body"),
        (tr::settings::automations::field::preset(), "Preset"),
        (tr::settings::automations::field::format(), "Format"),
        (tr::settings::automations::field::resolution(), "Resolution"),
        (tr::settings::automations::field::frame_rate(), "Frame rate"),
        (
            tr::settings::automations::field::compression(),
            "Compression",
        ),
        (
            tr::settings::automations::field::destination(),
            "Destination folder (optional, blank = project folder)",
        ),
        (
            tr::settings::automations::placeholder::window_title(),
            "e.g. Slack",
        ),
        (
            tr::settings::automations::placeholder::organization_id(),
            "Organization ID",
        ),
        (
            tr::settings::automations::placeholder::project_folder(),
            "Project folder",
        ),
        (
            tr::settings::automations::clipboard::original(),
            "Original capture",
        ),
        (
            tr::settings::automations::clipboard::rendered(),
            "Edited / rendered",
        ),
        (tr::settings::automations::target::display(), "Display"),
        (tr::settings::automations::target::window(), "Window"),
        (tr::settings::automations::target::area(), "Area"),
        (tr::settings::automations::compression::maximum(), "Maximum"),
        (tr::settings::automations::compression::social(), "Social"),
        (tr::settings::automations::compression::web(), "Web"),
        (tr::settings::automations::compression::potato(), "Potato"),
        (
            tr::settings::automations::trigger::screenshot_taken::label(),
            "On screenshot taken",
        ),
        (
            tr::settings::automations::trigger::screenshot_taken::phrase(),
            "Screenshot taken",
        ),
        (
            tr::settings::automations::trigger::screenshot_taken::noun(),
            "Screenshot",
        ),
        (
            tr::settings::automations::trigger::studio_finished::label(),
            "On studio recording finished",
        ),
        (
            tr::settings::automations::trigger::studio_finished::phrase(),
            "Studio recording ends",
        ),
        (
            tr::settings::automations::trigger::studio_finished::noun(),
            "Studio recording",
        ),
        (
            tr::settings::automations::trigger::instant_finished::label(),
            "On instant recording finished",
        ),
        (
            tr::settings::automations::trigger::instant_finished::phrase(),
            "Instant recording ends",
        ),
        (
            tr::settings::automations::trigger::instant_finished::noun(),
            "Instant recording",
        ),
        (
            tr::settings::automations::trigger::recording_started::label(),
            "On recording started",
        ),
        (
            tr::settings::automations::trigger::recording_started::phrase(),
            "Recording starts",
        ),
        (
            tr::settings::automations::trigger::recording_started::noun(),
            "Recording start",
        ),
        (
            tr::settings::automations::trigger::upload_completed::label(),
            "On upload completed",
        ),
        (
            tr::settings::automations::trigger::upload_completed::phrase(),
            "Upload completes",
        ),
        (
            tr::settings::automations::trigger::upload_completed::noun(),
            "Upload",
        ),
        (
            tr::settings::automations::trigger::video_imported::label(),
            "On video imported",
        ),
        (
            tr::settings::automations::trigger::video_imported::phrase(),
            "Video imported",
        ),
        (
            tr::settings::automations::trigger::video_imported::noun(),
            "Import",
        ),
        (
            tr::settings::automations::meeting::send_test(),
            "Send sample data",
        ),
        (
            tr::settings::automations::meeting::test_ok(),
            "The endpoint accepted the sample meeting.",
        ),
        (
            tr::settings::automations::meeting::test_failed(),
            "The test failed. Check the URL, token and receiver.",
        ),
        (
            tr::settings::automations::trigger::meeting_started::label(),
            "Meeting started",
        ),
        (
            tr::settings::automations::trigger::meeting_started::runs(),
            "Runs when Cap Notes starts recording a new meeting.",
        ),
        (
            tr::settings::automations::trigger::meeting_ended::label(),
            "Meeting ended",
        ),
        (
            tr::settings::automations::trigger::meeting_ended::runs(),
            "Runs after Cap saves the meeting transcript.",
        ),
        (
            tr::settings::automations::trigger::meeting_summary_ready::label(),
            "Meeting summary ready",
        ),
        (
            tr::settings::automations::trigger::meeting_summary_ready::runs(),
            "Runs when Cap saves the first summary for a new meeting.",
        ),
        (
            tr::settings::automations::meeting::url(),
            "Webhook URL (POST)",
        ),
        (
            tr::settings::automations::meeting::description(),
            "Cap sends the event and meeting ID as JSON. Choose what else to send. The summary can include details from your notes.",
        ),
        (tr::settings::automations::meeting::title(), "Meeting title"),
        (tr::settings::automations::meeting::date(), "Date and time"),
        (
            tr::settings::automations::meeting::attendees(),
            "Attendees (names or emails)",
        ),
        (tr::settings::automations::meeting::duration(), "Duration"),
        (
            tr::settings::automations::meeting::transcript(),
            "Transcript",
        ),
        (tr::settings::automations::meeting::summary(), "Summary"),
        (
            tr::settings::automations::meeting::action_items(),
            "Action items",
        ),
        (
            tr::settings::automations::meeting::invalid(),
            "Check the webhook URL, actions and conditions. No request was sent.",
        ),
        (
            tr::settings::automations::meeting::invalid_url(),
            "Use HTTPS or a local HTTP address without credentials or a fragment.",
        ),
        (
            tr::settings::automations::meeting::paste_token(),
            "Paste bearer token",
        ),
        (
            tr::settings::automations::meeting::remove_token(),
            "Remove bearer token",
        ),
        (
            tr::settings::automations::meeting::invalid_token(),
            "Copy a valid token first.",
        ),
        (
            tr::settings::automations::trigger::recording_deleted::label(),
            "On recording deleted",
        ),
        (
            tr::settings::automations::trigger::recording_deleted::phrase(),
            "Recording deleted",
        ),
        (
            tr::settings::automations::trigger::recording_deleted::noun(),
            "Deletion",
        ),
        (
            tr::settings::automations::action::copy_to_clipboard::label(),
            "Copy to clipboard",
        ),
        (
            tr::settings::automations::action::copy_to_clipboard::short(),
            "Copy to clipboard",
        ),
        (
            tr::settings::automations::action::copy_to_clipboard::noun(),
            "Clipboard",
        ),
        (
            tr::settings::automations::action::save_to_location::label(),
            "Save to location",
        ),
        (
            tr::settings::automations::action::save_to_location::short(),
            "Save to folder",
        ),
        (
            tr::settings::automations::action::save_to_location::noun(),
            "Folder",
        ),
        (
            tr::settings::automations::action::export::label(),
            "Export with profile",
        ),
        (tr::settings::automations::action::export::short(), "Export"),
        (tr::settings::automations::action::export::noun(), "Export"),
        (
            tr::settings::automations::action::upload::label(),
            "Upload + copy link",
        ),
        (
            tr::settings::automations::action::upload::short(),
            "Upload & copy link",
        ),
        (tr::settings::automations::action::upload::noun(), "Upload"),
        (
            tr::settings::automations::action::reveal::label(),
            "Reveal in file manager",
        ),
        (
            tr::settings::automations::action::reveal::short(),
            "Reveal in file manager",
        ),
        (tr::settings::automations::action::reveal::noun(), "Reveal"),
        (
            tr::settings::automations::action::open_file::label(),
            "Open file",
        ),
        (
            tr::settings::automations::action::open_file::short(),
            "Open file",
        ),
        (tr::settings::automations::action::open_file::noun(), "Open"),
        (
            tr::settings::automations::action::ocr::label(),
            "Recognize text (OCR) to clipboard",
        ),
        (
            tr::settings::automations::action::ocr::short(),
            "Copy text (OCR)",
        ),
        (tr::settings::automations::action::ocr::noun(), "Text"),
        (
            tr::settings::automations::action::notify::label(),
            "Show notification",
        ),
        (tr::settings::automations::action::notify::short(), "Notify"),
        (tr::settings::automations::action::notify::noun(), "Notify"),
        (
            tr::settings::automations::action::open_editor::label(),
            "Open editor",
        ),
        (
            tr::settings::automations::action::open_editor::short(),
            "Open editor",
        ),
        (
            tr::settings::automations::action::open_editor::noun(),
            "Editor",
        ),
        (
            tr::settings::automations::action::skip_editor::label(),
            "Skip editor (headless)",
        ),
        (
            tr::settings::automations::action::skip_editor::short(),
            "Skip editor",
        ),
        (
            tr::settings::automations::action::skip_editor::noun(),
            "Skip editor",
        ),
        (
            tr::settings::automations::action::apply_preset::label(),
            "Apply editor preset",
        ),
        (
            tr::settings::automations::action::apply_preset::short(),
            "Apply preset",
        ),
        (
            tr::settings::automations::action::apply_preset::noun(),
            "Preset",
        ),
        (
            tr::settings::automations::action::run_command::label(),
            "Run command",
        ),
        (
            tr::settings::automations::action::run_command::short(),
            "Run command",
        ),
        (
            tr::settings::automations::action::run_command::noun(),
            "Command",
        ),
        (
            tr::settings::automations::action::webhook::label(),
            "Send webhook",
        ),
        (
            tr::settings::automations::action::webhook::short(),
            "Send webhook",
        ),
        (
            tr::settings::automations::action::webhook::noun(),
            "Webhook",
        ),
        (
            tr::settings::automations::action::delete_local_files::label(),
            "Delete local files",
        ),
        (
            tr::settings::automations::action::delete_local_files::short(),
            "Delete local files",
        ),
        (
            tr::settings::automations::action::delete_local_files::noun(),
            "Delete",
        ),
        (
            tr::settings::automations::condition::capture_target(),
            "Capture target is",
        ),
        (
            tr::settings::automations::condition::recording_mode(),
            "Recording mode is",
        ),
        (
            tr::settings::automations::condition::duration_at_least(),
            "Duration at least (seconds)",
        ),
        (
            tr::settings::automations::condition::duration_at_most(),
            "Duration at most (seconds)",
        ),
        (
            tr::settings::automations::condition::window_title(),
            "Window title contains",
        ),
        (
            tr::settings::automations::condition::organization(),
            "Organization is",
        ),
        (
            tr::settings::automations::template::copy_screenshot::name(),
            "Auto-copy new screenshots to clipboard",
        ),
        (
            tr::settings::automations::template::copy_screenshot::description(),
            "Snap a screenshot and it's right there, ready to paste.",
        ),
        (
            tr::settings::automations::template::ocr_screenshot::name(),
            "Pull the text out of screenshots",
        ),
        (
            tr::settings::automations::template::ocr_screenshot::description(),
            "Cap reads the text in your screenshot and copies it for you.",
        ),
        (
            tr::settings::automations::template::save_screenshot::name(),
            "Tuck screenshots into a folder",
        ),
        (
            tr::settings::automations::template::save_screenshot::description(),
            "Send every new screenshot straight to a folder you pick.",
        ),
        (
            tr::settings::automations::template::reveal_screenshot::name(),
            "Jump to each new screenshot",
        ),
        (
            tr::settings::automations::template::reveal_screenshot::description(),
            "Pop open every screenshot in Finder the moment you take it.",
        ),
        (
            tr::settings::automations::template::export_studio::name(),
            "Auto-export when you finish recording",
        ),
        (
            tr::settings::automations::template::export_studio::description(),
            "Render an MP4 the second a Studio recording wraps up.",
        ),
        (
            tr::settings::automations::template::upload_share::name(),
            "Upload and grab the share link",
        ),
        (
            tr::settings::automations::template::upload_share::description(),
            "Finish a recording and the link is waiting on your clipboard.",
        ),
        (
            tr::settings::automations::template::notify_upload::name(),
            "Ping me when an upload is ready",
        ),
        (
            tr::settings::automations::template::notify_upload::description(),
            "Get a gentle desktop nudge once your recording is shareable.",
        ),
        (
            tr::settings::automations::template::notify_upload::body(),
            "Your recording is ready to share.",
        ),
        (
            tr::settings::automations::template::webhook_share::name(),
            "Tell Slack when you share something",
        ),
        (
            tr::settings::automations::template::webhook_share::description(),
            "Send the share link to Slack, Discord, or your own webhook.",
        ),
    ];
    for (translated, literal) in pairs {
        assert_eq!(translated, literal);
    }

    let assembled: &[(&str, String)] = &[
        (
            tr::settings::recordings::empty::studio_matching(),
            format!("No matching {} recordings", "studio"),
        ),
        (
            tr::settings::feedback::capture_supported(),
            format!("Screen capture: {}", "supported"),
        ),
        (
            tr::settings::feedback::capture_unsupported(),
            format!("Screen capture: {}", "not supported"),
        ),
        (
            tr::settings::automations::when(),
            "When this happens".to_string(),
        ),
        (
            tr::settings::automations::only_if(),
            "Only run if".to_string(),
        ),
        (
            tr::settings::automations::then(),
            "Then do this".to_string(),
        ),
    ];
    for (translated, literal) in assembled {
        assert_eq!(*translated, literal.as_str());
    }

    use tr::settings::automations::trigger;
    let runs = [
        (trigger::screenshot_taken::runs(), "Screenshot taken"),
        (trigger::studio_finished::runs(), "Studio recording ends"),
        (trigger::instant_finished::runs(), "Instant recording ends"),
        (trigger::recording_started::runs(), "Recording starts"),
        (trigger::upload_completed::runs(), "Upload completes"),
        (trigger::video_imported::runs(), "Video imported"),
        (trigger::recording_deleted::runs(), "Recording deleted"),
    ];
    for (translated, phrase) in runs {
        assert_eq!(
            translated,
            format!("Runs for every {}.", phrase.to_lowercase())
        );
    }

    let plain_keys = KEYS
        .iter()
        .filter(|key| is_settings_surface_key(key))
        .filter(|key| !EFFECT_PREFIXES.iter().any(|prefix| key.starts_with(prefix)))
        .count()
        - FORMATTED.len();
    assert_eq!(
        pairs.len() + assembled.len() + runs.len(),
        plain_keys,
        "every plain key has a literal above"
    );
    assert_eq!(tr::settings::quality::studio::bitrate_value(45), "45 Mbps");
    for key in FORMATTED {
        assert!(KEYS.contains(key), "{key}");
    }
}

#[test]
fn settings_surface_messages_format_like_the_code_they_replaced() {
    assert_eq!(
        tr::settings::quality::studio::resolution_up_to("4K"),
        "Up to 4K"
    );
    for fps in [240, 120] {
        assert_eq!(
            tr::settings::quality::studio::frame_rate::description_match(fps),
            format!(
                "Records at your display's refresh rate, up to {fps} FPS. Recording above 60 FPS uses more CPU and disk space. With a camera on, Studio mode records at 30 FPS or less."
            )
        );
    }
    let version = "0.6.2";
    assert_eq!(
        tr::settings::sidebar::downloading(version),
        format!("Downloading v{version}…")
    );
    for fraction in [0.0_f32, 0.425, 1.0] {
        assert_eq!(
            tr::settings::sidebar::downloading_progress(version, (fraction * 100.).round() as u32),
            format!(
                "Downloading v{version}… {}%",
                (fraction * 100.).round() as u32
            )
        );
    }
    assert_eq!(
        tr::settings::sidebar::restart_to_update(version),
        format!("Restart to update to v{version}")
    );
    assert_eq!(
        tr::settings::sidebar::installing(version),
        format!("Installing v{version}…")
    );

    let keys = "⇧⌘4".to_string();
    let effect = tr::settings::shortcuts::effect::screenshot_area_copy();
    let mut moved = format!("Saved. Press {} in any app to {effect}.", keys);
    assert_eq!(tr::settings::shortcuts::saved(&keys, effect), moved);
    let from = tr::settings::shortcuts::label::record_area();
    moved.push_str(&format!(" Removed from {}.", from));
    assert_eq!(
        tr::settings::shortcuts::saved_moved(&keys, effect, from),
        moved
    );
    assert_eq!(
        tr::settings::shortcuts::conflict(from),
        format!("Already used by {from}.")
    );
    assert_eq!(
        tr::settings::shortcuts::shared(from),
        format!("Same keys as {from}, so both run.")
    );

    let error = "permission denied".to_string();
    assert_eq!(
        tr::settings::mcp::failed(&error),
        format!("Check the agent's settings and retry. {error}")
    );
    assert_eq!(
        tr::settings::cli::load_failed(&error),
        format!("Couldn't load CLI status: {error}")
    );
    let path_entry = "~/.local/bin".to_string();
    assert_eq!(
        tr::settings::cli::path_missing(&path_entry),
        format!(
            "Add {} to your PATH to use cap from a new terminal.",
            path_entry
        )
    );

    let marker = "\u{1}";
    let installs = tr::settings::cli::installs_command(marker);
    assert_eq!(
        installs.split_once(marker),
        Some((
            "The desktop app installs a local\u{a0}",
            "\u{a0}command that points back to the bundled CLI."
        ))
    );
    let guide = tr::settings::integrations::s3::guide_intro(marker);
    assert_eq!(
        guide.split_once(marker),
        Some((
            "It should take under 10 minutes to set up and connect your storage \
             bucket to Cap. View the\u{a0}",
            "\u{a0}to get started."
        ))
    );

    for count in [0_usize, 1, 2, 5] {
        assert_eq!(
            tr::settings::dictionary::count(count),
            format!("{} {}", count, if count == 1 { "word" } else { "words" })
        );
    }

    assert_eq!(
        tr::settings::feedback::diagnostic::confirm_body(crate::diagnostics::DEFAULT_DURATION_SECS),
        format!(
            "Cap will take over your screen with a flashing pattern and play loud beeps for \
             about {} seconds per pipeline. Take your headphones off, leave the volume \
             audible, and leave the machine alone until it finishes.",
            crate::diagnostics::DEFAULT_DURATION_SECS
        )
    );

    for seconds in crate::diagnostics::DURATION_CHOICES_SECS {
        assert_eq!(
            tr::settings::feedback::diagnostic::duration_option(*seconds),
            format!("{seconds} seconds")
        );
    }

    let date = "8/17/2026".to_string();
    assert_eq!(
        tr::settings::changelog::version("0.6.2", &date),
        format!("Version {} - {}", "0.6.2", date)
    );

    let organization = "Acme".to_string();
    assert_eq!(
        tr::settings::integrations::managed_by(&organization),
        format!("Managed by your organization: {organization}")
    );
    let email = "taylor@example.com";
    assert_eq!(
        tr::settings::integrations::gdrive::working_for(email),
        format!("Google Drive connection is working for {email}")
    );
    let (usage, limit) = ("2.0 GB".to_string(), "15 GB".to_string());
    assert_eq!(
        tr::settings::integrations::gdrive::used_of(&usage, &limit),
        format!("{usage} of {limit} used")
    );
    assert_eq!(
        tr::settings::integrations::gdrive::used(&usage),
        format!("{usage} used")
    );
    let formatted = "Aug 17, 2026, 10:30 PM".to_string();
    assert_eq!(
        tr::settings::integrations::gdrive::cached(&formatted),
        format!("{} {formatted}", "Cached")
    );
    assert_eq!(
        tr::settings::integrations::gdrive::updated(&formatted),
        format!("{} {formatted}", "Updated")
    );

    use tr::settings::automations::trigger;
    for (phrase, noun) in [
        (
            trigger::screenshot_taken::phrase(),
            trigger::screenshot_taken::noun(),
        ),
        (
            trigger::studio_finished::phrase(),
            trigger::studio_finished::noun(),
        ),
        (
            trigger::instant_finished::phrase(),
            trigger::instant_finished::noun(),
        ),
        (
            trigger::recording_started::phrase(),
            trigger::recording_started::noun(),
        ),
        (
            trigger::upload_completed::phrase(),
            trigger::upload_completed::noun(),
        ),
        (
            trigger::video_imported::phrase(),
            trigger::video_imported::noun(),
        ),
        (
            trigger::recording_deleted::phrase(),
            trigger::recording_deleted::noun(),
        ),
    ] {
        assert_eq!(
            tr::settings::automations::summary_empty(phrase),
            format!("{phrase} → no actions yet")
        );
        assert_eq!(
            tr::settings::automations::auto_name_empty(noun),
            format!("{noun} automation")
        );
    }
}
