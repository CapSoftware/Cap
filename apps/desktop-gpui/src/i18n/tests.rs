use super::*;

#[test]
fn english_is_the_default_locale() {
    assert_eq!(Locale::ALL[index()], Locale::En);
    assert_eq!(Locale::En.code(), "en");
    assert_eq!(Locale::from_code("en"), Some(Locale::En));
}

#[test]
fn english_matches_the_literals_it_replaced() {
    let app_name = crate::menus::APP_NAME;
    let pairs: &[(&str, String)] = &[
        (tr::common::add(), "Add".into()),
        (tr::recording_options::system_audio(), "System audio".into()),
        (tr::recording_options::more(), "More settings".into()),
        (tr::recording_options::settings(), "Recording settings".into()),
        (
            tr::editor::audio_only::body(),
            "This recording has no video. Export the sound as MP3 or WAV, or add visuals to turn it into a video.".into(),
        ),
        (tr::editor::audio_only::export_audio(), "Export audio".into()),
        (tr::editor::audio_only::make_video(), "Make it a video".into()),
        (tr::editor::audio_only::show_visuals(), "Show visuals".into()),
        (tr::editor::audio_only::size_large(), "Large".into()),
        (tr::editor::audio_only::size_medium(), "Medium".into()),
        (tr::editor::audio_only::size_small(), "Small".into()),
        (tr::editor::audio_only::style_bars(), "Bars".into()),
        (tr::editor::audio_only::style_circle(), "Circle".into()),
        (tr::editor::audio_only::style_wave(), "Wave".into()),
        (tr::editor::audio_only::title(), "Audio only".into()),
        (tr::editor::audio_only::visuals(), "Visuals".into()),
        (tr::common::cancel(), "Cancel".into()),
        (tr::common::ok(), "OK".into()),
        (tr::common::reset(), "Reset".into()),
        (tr::common::reset_to_default(), "Reset to default".into()),
        (tr::common::save(), "Save".into()),
        (tr::menu::app::about(), format!("About {app_name}")),
        (tr::menu::app::hide(), format!("Hide {app_name}")),
        (tr::menu::app::hide_others(), "Hide Others".into()),
        (tr::menu::app::quit(), format!("Quit {app_name}")),
        (tr::menu::app::services(), "Services".into()),
        (tr::menu::app::settings(), "Settings…".into()),
        (tr::menu::file::close_window(), "Close Window".into()),
        (tr::menu::file::open_file(), "Open File…".into()),
        (tr::menu::file::open_prompt(), "Open Recording".into()),
        (tr::menu::file::open_recent(), "Open Recent".into()),
        (tr::menu::file::import_media(), "Import Media…".into()),
        (tr::menu::file::new_blank_project(), "New Blank Project".into()),
        (tr::menu::file::title(), "File".into()),
        (tr::menu::edit::copy(), "Copy".into()),
        (tr::menu::edit::cut(), "Cut".into()),
        (tr::menu::edit::paste(), "Paste".into()),
        (tr::menu::edit::redo(), "Redo".into()),
        (tr::menu::edit::select_all(), "Select All".into()),
        (tr::menu::edit::title(), "Edit".into()),
        (tr::menu::edit::undo(), "Undo".into()),
        (
            tr::menu::view::enter_full_screen(),
            "Enter Full Screen".into(),
        ),
        (tr::menu::timeline::clear_range(), "Clear In and Out".into()),
        (tr::menu::timeline::delete_range(), "Delete Range".into()),
        (tr::menu::timeline::mark_in(), "Mark In".into()),
        (tr::menu::timeline::mark_out(), "Mark Out".into()),
        (tr::menu::timeline::select_tool(), "Select Range Tool".into()),
        (tr::menu::timeline::split(), "Split at Playhead".into()),
        (tr::menu::timeline::title(), "Timeline".into()),
        (tr::menu::timeline::trim_end(), "Trim End to Playhead".into()),
        (tr::menu::timeline::trim_start(), "Trim Start to Playhead".into()),
        (tr::menu::timeline::zoom_in(), "Zoom In".into()),
        (tr::menu::timeline::zoom_out(), "Zoom Out".into()),
        (tr::menu::timeline::zoom_to_fit(), "Zoom to Fit".into()),
        (tr::menu::view::title(), "View".into()),
        (tr::menu::window::close_window(), "Close Window".into()),
        (tr::menu::window::minimize(), "Minimize".into()),
        (tr::menu::window::title(), "Window".into()),
        (tr::menu::window::zoom(), "Zoom".into()),
        (tr::menu::help::title(), "Help".into()),
        (tr::menu::help::feedback(), "Give Feedback…".into()),
        (tr::menu::help::changelog(), "Changelog".into()),
        (
            tr::menu::about::licensed(),
            "Licensed under AGPL-3.0".into(),
        ),
        (tr::menu::about::website(), "Website".into()),
        (tr::menu::about::commit(), "Commit".into()),
        (tr::menu::help::dashboard(), "Dashboard".into()),
        (tr::menu::help::documentation(), "Documentation".into()),
        (tr::menu::help::faq(), "FAQ".into()),
        (tr::menu::help::self_hosting(), "Self-hosting".into()),
        (tr::menu::help::help_center(), "Help Center".into()),
        (tr::menu::help::system_status(), "System Status".into()),
        (tr::menu::help::discord(), "Join Discord Community".into()),
        (tr::menu::update::check(), "Check for Update".into()),
        (tr::menu::update::download(), "Download update…".into()),
        (tr::menu::update::checking(), "Checking for Update…".into()),
        (
            tr::menu::update::downloading(),
            "Downloading update…".into(),
        ),
        (tr::menu::update::restart(), "Restart to update…".into()),
        (tr::tray::import_media(), "Import media…".into()),
        (tr::tray::library(), "Library…".into()),
        (tr::tray::recording_mode(), "Recording mode".into()),
        (tr::tray::open_main_window(), "Open main window".into()),
        (tr::tray::quit(), "Quit Cap".into()),
        (tr::tray::record_area(), "Record area".into()),
        (tr::tray::record_display(), "Record display".into()),
        (tr::tray::record_window(), "Record window".into()),
        (
            tr::tray::request_permissions(),
            "Request permissions".into(),
        ),
        (tr::tray::screenshot_area(), "Screenshot area".into()),
        (tr::tray::screenshot_display(), "Screenshot display".into()),
        (tr::tray::screenshot_window(), "Screenshot window".into()),
        (tr::tray::select_mode(), "Select mode".into()),
        (tr::tray::settings(), "Settings…".into()),
        (tr::tray::pause_recording(), "Pause recording".into()),
        (tr::tray::resume_recording(), "Resume recording".into()),
        (tr::tray::status_paused(), "Paused".into()),
        (tr::tray::status_recording(), "Recording".into()),
        (tr::tray::take_screenshot(), "Take a screenshot".into()),
        (tr::tray::upload_logs(), "Upload logs".into()),
        (tr::tray::mode::instant(), "Instant".into()),
        (tr::tray::mode::screenshot(), "Screenshot".into()),
        (tr::tray::mode::studio(), "Studio".into()),
        (tr::settings::nav::automations(), "Automations".into()),
        (tr::settings::nav::changelog(), "Changelog".into()),
        (tr::settings::nav::cli(), "MCP & CLI".into()),
        (tr::settings::nav::experimental(), "Experimental".into()),
        (tr::settings::nav::feedback(), "Feedback".into()),
        (tr::settings::nav::general(), "General".into()),
        (tr::settings::nav::integrations(), "Integrations".into()),
        (tr::settings::nav::license(), "Plan & license".into()),
        (tr::settings::nav::quality(), "Recording quality".into()),
        (tr::settings::nav::recordings(), "Recordings".into()),
        (tr::settings::nav::screenshots(), "Screenshots".into()),
        (tr::settings::nav::annotate(), "Image editor".into()),
        (tr::settings::nav::shortcuts(), "Shortcuts".into()),
        (tr::settings::nav::transcription(), "Dictionary".into()),
        (
            tr::settings::general::appearance::description(),
            "Match Cap to your system theme or pick a fixed look.".into(),
        ),
        (
            tr::settings::general::appearance::title(),
            "Appearance".into(),
        ),
        (tr::settings::general::appearance::system(), "System".into()),
        (tr::settings::general::appearance::light(), "Light".into()),
        (tr::settings::general::appearance::dark(), "Dark".into()),
        (
            tr::settings::general::app::description(),
            "Choose how Cap shows up on your system.".into(),
        ),
        (tr::settings::general::app::title(), "App".into()),
        (
            tr::settings::general::app::dock_icon::description(),
            "Keep Cap in the dock even when no windows are open.".into(),
        ),
        (
            tr::settings::general::app::dock_icon::label(),
            "Always show dock icon".into(),
        ),
        (
            tr::settings::general::app::menu_bar_icon::description(),
            "Hide it to keep the menu bar tidy. Open Cap again to bring back the main window."
                .into(),
        ),
        (
            tr::settings::general::app::menu_bar_icon::description_windows(),
            "Hide it to keep the taskbar tidy. Open Cap again to bring back the main window."
                .into(),
        ),
        (
            tr::settings::general::app::menu_bar_icon::description_linux(),
            "Hide it to keep the panel tidy. Open Cap again to bring back the main window."
                .into(),
        ),
        (
            tr::settings::general::app::menu_bar_icon::description_linux_no_tray(),
            "Your desktop shows no tray icons. Open Cap from your apps to bring back the main window."
                .into(),
        ),
        (
            tr::settings::general::app::menu_bar_icon::label(),
            "Show menu bar icon".into(),
        ),
        (
            tr::settings::general::app::menu_bar_icon::label_linux(),
            "Show tray icon".into(),
        ),
        (
            tr::settings::general::app::menu_bar_icon::label_windows(),
            "Show icon in the taskbar".into(),
        ),
        (
            tr::settings::general::app::notifications::description(),
            "Show notifications for clipboard copies, saved files, and more. \
                             You may need to allow Cap in your system's notification settings."
                .into(),
        ),
        (
            tr::settings::general::app::notifications::label(),
            "System notifications".into(),
        ),
        (
            tr::settings::general::recording::description(),
            "Behavior while you record and after you stop.".into(),
        ),
        (
            tr::settings::general::recording::title(),
            "Recording".into(),
        ),
        (
            tr::settings::general::recording::countdown::description(),
            "Wait before the recording starts.".into(),
        ),
        (
            tr::settings::general::recording::countdown::label(),
            "Countdown".into(),
        ),
        (
            tr::settings::general::recording::countdown::off(),
            "Off".into(),
        ),
        (
            tr::settings::general::recording::countdown::seconds_10(),
            "10 seconds".into(),
        ),
        (
            tr::settings::general::recording::countdown::seconds_3(),
            "3 seconds".into(),
        ),
        (
            tr::settings::general::recording::countdown::seconds_5(),
            "5 seconds".into(),
        ),
        (
            tr::settings::general::recording::confirm_without_mic::description(),
            "Require confirmation if you haven't made a microphone choice or the \
                             selected microphone is unavailable."
                .into(),
        ),
        (
            tr::settings::general::recording::confirm_without_mic::label(),
            "Confirm before recording without a microphone".into(),
        ),
        (
            tr::settings::general::recording::studio_sound::description(),
            "Clean up microphone audio automatically. You can still turn it \
                             off for any recording in the editor."
                .into(),
        ),
        (
            tr::settings::general::recording::studio_sound::label(),
            "Studio Sound on new recordings".into(),
        ),
        (
            tr::settings::general::recording::stereo_mic::description(),
            "Keep both channels from a stereo source like Loopback or a mixer. \
                             Leave off for a regular microphone."
                .into(),
        ),
        (
            tr::settings::general::recording::stereo_mic::label(),
            "Record microphone in stereo".into(),
        ),
        (
            tr::settings::general::recording::main_window_start::description(),
            "What happens to the main window once a recording begins.".into(),
        ),
        (
            tr::settings::general::recording::main_window_start::label(),
            "Main window when recording starts".into(),
        ),
        (
            tr::settings::general::recording::hide_desktop_icons::description(),
            "Desktop icons stay visible on your Mac.".into(),
        ),
        (
            tr::settings::general::recording::hide_desktop_icons::description_windows(),
            "Cap hides the icons on your desktop until you stop recording.".into(),
        ),
        (
            tr::settings::general::recording::hide_desktop_icons::label(),
            "Hide desktop icons in recordings".into(),
        ),
        (
            tr::settings::general::recording::window_capture::description(),
            "How a window recording captures the window you pick. Focused window records only \
             that window, centred and followed if it moves; Screen region records the area of \
             the screen it covers."
                .into(),
        ),
        (
            tr::settings::general::recording::window_capture::label(),
            "Window capture style".into(),
        ),
        (
            tr::settings::general::recording::post_deletion::description(),
            "Whether the recording window should reopen.".into(),
        ),
        (
            tr::settings::general::recording::post_deletion::label(),
            "After deleting a recording".into(),
        ),
        (
            tr::settings::general::recording::delete_after_upload::description(),
            "Cap removes the local file once it has uploaded successfully.".into(),
        ),
        (
            tr::settings::general::recording::delete_after_upload::label(),
            "Delete Instant recordings after upload".into(),
        ),
        (
            tr::settings::general::recording::crash_recovery::description(),
            "Record in fragments that can be recovered after a crash or power \
                             loss. Slightly larger files during capture."
                .into(),
        ),
        (
            tr::settings::general::recording::crash_recovery::label(),
            "Crash-recoverable recording".into(),
        ),
        (
            tr::settings::general::recording::custom_cursor::description(),
            "Capture cursor state separately so you can adjust size and \
                             smoothing in the editor."
                .into(),
        ),
        (
            tr::settings::general::recording::custom_cursor::label(),
            "Custom cursor capture (Studio)".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom::description(),
            "Automatically add zoom segments around mouse clicks in Studio \
                             recordings."
                .into(),
        ),
        (
            tr::settings::general::recording::auto_zoom::label(),
            "Auto zoom on clicks".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom_hold::description(),
            "Wait after a click before zooming out.".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom_hold::label(),
            "Zoom hold after click".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom_hold::seconds_1(),
            "1 second".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom_hold::seconds_1_5(),
            "1.5 seconds".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom_hold::seconds_2_5(),
            "2.5 seconds".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom_hold::seconds_4(),
            "4 seconds".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom_merge::description(),
            "Zooms with a shorter gap between them join into one. Overlapping zooms always join.".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom_merge::label(),
            "Merge nearby clicks".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom_merge::never(),
            "Never".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom_merge::seconds_1(),
            "1 second".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom_merge::seconds_2_5(),
            "2.5 seconds".into(),
        ),
        (
            tr::settings::general::recording::auto_zoom_merge::seconds_5(),
            "5 seconds".into(),
        ),
        (
            tr::settings::general::recording::default_zoom::description(),
            "Zoom level for newly created and auto-generated zoom segments.".into(),
        ),
        (
            tr::settings::general::recording::default_zoom::label(),
            "Default zoom amount".into(),
        ),
        (
            tr::settings::general::recording::capture_keyboard::description(),
            "Record key presses so you can add keyboard overlays in the editor.".into(),
        ),
        (
            tr::settings::general::recording::capture_keyboard::label(),
            "Capture keyboard presses".into(),
        ),
        (
            tr::settings::general::recording::notch_overlay::description(),
            "Automatically restores the notch for new screen and area \
                             recordings when the selected region contains the complete notch. \
                             External displays, partial areas, and window recordings are left \
                             alone. Each recording can override it in the editor."
                .into(),
        ),
        (
            tr::settings::general::recording::notch_overlay::label(),
            "Draw the MacBook notch on screen recordings".into(),
        ),
        (
            tr::settings::general::recording::marker_sound::label(),
            "Play a sound for markers".into(),
        ),
        (
            tr::settings::general::privacy::streaming_mode::label(),
            "Streaming mode".into(),
        ),
        (
            tr::settings::general::privacy::streaming_mode::description(),
            "Hides titles, emails, names and thumbnails in Cap while you share your screen. \
                             Your files and links do not change."
                .into(),
        ),
        (tr::tray::streaming_mode(), "Streaming mode".into()),
        (tr::streaming_mode::meeting(), "Meeting".into()),
        (tr::streaming_mode::note(), "Note".into()),
        (tr::streaming_mode::person(), "Person".into()),
        (tr::streaming_mode::recording(), "Recording".into()),
        (tr::streaming_mode::screenshot(), "Screenshot".into()),
        (
            tr::streaming_mode::rename_blocked(),
            "Turn off streaming mode to rename.".into(),
        ),
        (
            tr::all_in_one::help(),
            "Drag for an area · click a window to capture it · Esc".into(),
        ),
        (
            tr::all_in_one::help_instant(),
            "Drag for an area · click a window to record it in Instant · Esc".into(),
        ),
        (
            tr::all_in_one::help_studio(),
            "Drag for an area · click a window to record it in Studio · Esc".into(),
        ),
        (
            tr::all_in_one::help_selected(),
            "⏎ capture · drag the edges to adjust · Esc".into(),
        ),
        (
            tr::all_in_one::help_selected_record(),
            "⏎ record · drag the edges to adjust · Esc".into(),
        ),
        (tr::all_in_one::capture(), "Capture".into()),
        (tr::all_in_one::record(), "Record".into()),
        (tr::all_in_one::capture_mode::instant(), "Instant".into()),
        (tr::all_in_one::capture_mode::screenshot(), "Screenshot".into()),
        (tr::all_in_one::capture_mode::studio(), "Studio".into()),
        (tr::all_in_one::capture_mode::hint::instant(), "Instant mode".into()),
        (
            tr::all_in_one::capture_mode::hint::screenshot(),
            "Screenshot mode".into(),
        ),
        (tr::all_in_one::capture_mode::hint::studio(), "Studio mode".into()),
        (tr::all_in_one::mode::area(), "Area".into()),
        (tr::all_in_one::mode::fullscreen(), "Display".into()),
        (tr::all_in_one::mode::scrolling(), "Scrolling".into()),
        (tr::all_in_one::mode::text_capture(), "Copy text".into()),
        (tr::all_in_one::mode::timer(), "Timer".into()),
        (tr::all_in_one::mode::window(), "Window".into()),
        (tr::all_in_one::hint::area(), "Area".into()),
        (tr::all_in_one::hint::fullscreen(), "Whole display".into()),
        (tr::all_in_one::hint::toggle_fullscreen(), "Fill the display".into()),
        (tr::all_in_one::hint::not_available(), "Not available yet".into()),
        (tr::all_in_one::hint::scrolling(), "Scrolling screenshot".into()),
        (tr::all_in_one::hint::text_capture(), "Copy text from screen".into()),
        (tr::all_in_one::hint::timer(), "Timer".into()),
        (tr::all_in_one::hint::window(), "Window".into()),
        (tr::all_in_one::ratio::freeform(), "Freeform".into()),
        (tr::all_in_one::ratio::square(), "Square".into()),
        (tr::all_in_one::ratio::title(), "Aspect ratio".into()),
        (tr::all_in_one::device::camera(), "Camera".into()),
        (tr::all_in_one::device::microphone(), "Mic".into()),
        (tr::pro_link::badge(), "Pro".into()),
        (tr::pro_link::tooltip(), "Get link · Pro".into()),
        (tr::pro_link::title(), "Get link is part of Cap Pro".into()),
        (
            tr::pro_link::message(),
            "Get link uploads the screenshot and copies a link anyone can open. Copy, Save, Edit and Pin stay free.".into(),
        ),
        (tr::pro_link::upgrade(), "Upgrade".into()),
        (tr::pro_link::not_now(), "Not now".into()),
        (
            tr::all_in_one::settings::description(),
            "One shortcut opens an area selection with every capture mode next to it.".into(),
        ),
        (tr::all_in_one::settings::remember(), "Start from the last area".into()),
        (
            tr::all_in_one::settings::remember_description(),
            "Open with last time's area already selected.".into(),
        ),
        (tr::all_in_one::settings::title(), "Quick Capture".into()),
        (
            tr::settings::general::recording::keep_drawings::label(),
            "Keep drawings on screen".into(),
        ),
        (
            tr::settings::general::recording::keep_drawings::description(),
            "Drawings stay until you clear them. When off, each one fades a few seconds \
                             after you draw it."
                .into(),
        ),
        (
            tr::settings::general::recording::marker_sound::description(),
            "Plays a short sound when you add a marker during a Studio recording. Your \
                             microphone or system audio can pick it up."
                .into(),
        ),
        (
            tr::settings::general::storage::choose_folder(),
            "Choose folder".into(),
        ),
        (
            tr::settings::general::storage::default_location(),
            "Default (Application Support)".into(),
        ),
        (
            tr::settings::general::storage::description(),
            "Where Cap saves your recordings.".into(),
        ),
        (tr::settings::general::storage::title(), "Storage".into()),
        (
            tr::settings::general::project_name::available_placeholders(),
            "Available placeholders".into(),
        ),
        (
            tr::settings::general::project_name::description(),
            "Template used for new recordings and exported files.".into(),
        ),
        (
            tr::settings::general::project_name::title(),
            "Default project name".into(),
        ),
        (
            tr::settings::general::project_name::placeholders::date_time(),
            "Date & time".into(),
        ),
        (
            tr::settings::general::project_name::placeholders::date_values(),
            "the recording's date".into(),
        ),
        (
            tr::settings::general::project_name::placeholders::mode_values(),
            "\"studio\", \"instant\", or \"screenshot\"".into(),
        ),
        (
            tr::settings::general::project_name::placeholders::random(),
            "Random".into(),
        ),
        (
            tr::settings::general::project_name::placeholders::random_values(),
            "10 filename-safe hexadecimal characters; use {random:N} for 1–32.".into(),
        ),
        (
            tr::settings::general::project_name::placeholders::recording_mode(),
            "Recording mode".into(),
        ),
        (
            tr::settings::general::project_name::placeholders::recording_mode_values(),
            "\"Studio\", \"Instant\", or \"Screenshot\"".into(),
        ),
        (
            tr::settings::general::project_name::placeholders::target(),
            "Target".into(),
        ),
        (
            tr::settings::general::project_name::placeholders::target_kind_values(),
            "\"Display\", \"Window\", or \"Area\"".into(),
        ),
        (
            tr::settings::general::project_name::placeholders::target_name_values(),
            "Monitor name or window title.".into(),
        ),
        (
            tr::settings::general::project_name::placeholders::time_values(),
            "the recording's time".into(),
        ),
        (
            tr::settings::general::excluded_windows::description(),
            "Hide windows from recordings.".into(),
        ),
        (
            tr::settings::general::excluded_windows::empty(),
            "No windows are currently excluded.".into(),
        ),
        (
            tr::settings::general::excluded_windows::missing_title(),
            "Recommended Cap windows are not excluded".into(),
        ),
        (
            tr::settings::general::excluded_windows::restore(),
            "Restore".into(),
        ),
        (
            tr::settings::general::excluded_windows::title(),
            "Excluded windows".into(),
        ),
        (
            tr::settings::general::updates::description(),
            "Choose which Cap builds you receive.".into(),
        ),
        (
            tr::settings::general::updates::nightly_description(),
            "The newest builds, updated automatically in the background when you're \
         not recording or exporting. May be unstable."
                .into(),
        ),
        (
            tr::settings::general::updates::nightly_switch_back(),
            "Switching back to Stable will return you to the latest \
                                     stable version, which may be older than your current build."
                .into(),
        ),
        (
            tr::settings::general::updates::stable_description(),
            "Versioned releases (recommended)".into(),
        ),
        (tr::settings::general::updates::title(), "Updates".into()),
        (
            tr::settings::general::updates::download_policy::label(),
            "Update downloads".into(),
        ),
        (
            tr::settings::general::updates::download_policy::description(),
            "Choose whether Cap downloads updates automatically.".into(),
        ),
        (
            tr::settings::general::updates::download_policy::manual(),
            "Ask first".into(),
        ),
        (
            tr::settings::general::updates::download_policy::auto(),
            "Auto".into(),
        ),
        (
            tr::settings::general::updates::download_policy::never(),
            "Never".into(),
        ),
        (
            tr::settings::general::updates::channel::description(),
            "Which release channel Cap updates from.".into(),
        ),
        (
            tr::settings::general::updates::channel::label(),
            "Update channel".into(),
        ),
        (
            tr::settings::general::self_host::description(),
            "Only change this if you are running your own instance of Cap Web.".into(),
        ),
        (
            tr::settings::general::self_host::server_url(),
            "Cap Server URL".into(),
        ),
        (
            tr::settings::general::self_host::title(),
            "Self-host".into(),
        ),
        (tr::settings::general::self_host::update(), "Update".into()),
        (tr::settings::general::privacy::title(), "Privacy".into()),
        (
            tr::settings::general::privacy::telemetry::description(),
            "Cap uses anonymous telemetry to improve reliability and fix bugs. We \
                         never collect recording contents, window titles, file paths, or \
                         personal information."
                .into(),
        ),
        (
            tr::settings::general::privacy::telemetry::label(),
            "Share anonymous telemetry".into(),
        ),
        (tr::capture_output::background(), "Background".into()),
        (tr::capture_output::choose_image(), "Choose…".into()),
        (tr::capture_output::color(), "Plain color".into()),
        (tr::capture_output::desktop(), "Your wallpaper".into()),
        (tr::capture_output::follow_spaces(), "Match the wallpaper on each Space".into()),
        (tr::capture_output::hide_while_capturing(), "Hide desktop icons in screenshots".into()),
        (
            tr::capture_output::hide_while_capturing_description(),
            "Uses the wallpaper below to cover them.".into(),
        ),
        (tr::capture_output::image(), "An image".into()),
        (
            tr::capture_output::no_image(),
            "No image chosen yet, so the desktop wallpaper is used.".into(),
        ),
        (tr::capture_output::padding(), "Padding".into()),
        (tr::capture_output::reset(), "Reset".into()),
        (tr::capture_output::shadow(), "Window shadow".into()),
        (tr::capture_output::transparent(), "Transparent".into()),
        (tr::capture_output::wallpaper(), "Wallpaper".into()),
        (
            tr::capture_output::wallpaper_description(),
            "Covers desktop icons and sits behind window screenshots.".into(),
        ),
        (tr::capture_output::wallpaper_link(), "wallpaper".into()),
        (tr::capture_output::wallpaper_title(), "Wallpaper".into()),
        (
            tr::capture_output::window_description(),
            "Hold Shift for a transparent background.".into(),
        ),
        (
            tr::capture_output::window_description_mac(),
            "Hold ⇧ for a transparent background.".into(),
        ),
        (tr::capture_output::window_title(), "Window screenshots".into()),
        (tr::capture_output::with_wallpaper(), "With wallpaper".into()),
    ];
    for (translated, literal) in pairs {
        assert_eq!(*translated, literal.as_str());
    }
    let plain_keys = KEYS
        .iter()
        .filter(|key| {
            !key.starts_with(NEW_IN_THE_LANGUAGE_PICKER)
                && !super::surface_tests::is_main_surface_key(key)
                && !super::settings_surface_tests::is_settings_surface_key(key)
                && !super::dialogs_surface_tests::is_dialogs_surface_key(key)
                && !super::editor_panels_surface_tests::is_editor_panels_surface_key(key)
                && !super::editor_shell_surface_tests::is_editor_shell_surface_key(key)
                && !key.starts_with(super::messages::KEY_PREFIX)
                && !key.starts_with("meeting.")
                && !key.starts_with("settings.meetings.")
                && !key.starts_with("meeting_setup.")
                && !key.starts_with("documents.")
                && !key.starts_with("cap_ai.")
                && !key.starts_with("local_page.")
                && !key.starts_with("library.")
                && !key.starts_with("shot_entry.")
                && !key.starts_with("tray.row.")
                && !key.starts_with("tray.section.")
                && !key.starts_with("tray.recent.")
                && !key.starts_with("screenshot_output.")
                && !key.starts_with("screenshot_name.")
                && !key.starts_with("capture_overlay.")
                && !key.starts_with("screenshot_card.")
                && !key.starts_with("text_capture.")
                && !key.starts_with("pinned_screenshots.")
                && !key.starts_with("capture_history.")
                && !key.starts_with("settings.capture_history.")
                && !key.starts_with("scrolling_capture.")
                && !key.starts_with("screenshot_tools.")
                && !key.starts_with("screenshot_canvas.")
                && !key.starts_with("url_api.")
                && !key.starts_with("login_item.")
                && !key.starts_with("settings.general.app.open_at_login.")
                && !key.starts_with("print_screen.")
                && !key.starts_with("wayland_shortcuts.")
        })
        .count()
        // `tray.version`, `excluded_windows.missing_body`, `self_host.confirm_change`,
        // `menu.update.badge_progress`, `menu.update.badge_version`,
        // `menu.about.version` and `all_in_one.hint.with_key` take arguments.
        - 7;
    assert_eq!(
        pairs.len(),
        plain_keys,
        "every plain key has a literal above"
    );
}

const NEW_IN_THE_LANGUAGE_PICKER: &str = "settings.general.language.";

#[test]
fn appearance_labels_follow_language_changes_without_changing_saved_values() {
    use crate::store::{AppTheme, SettingsEnum};

    const CHILD: &str = "CAP_GPUI_TEST_APPEARANCE_LABELS";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "i18n::tests::appearance_labels_follow_language_changes_without_changing_saved_values",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove(LOCALE_ENV)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    for (locale, labels) in [
        (Locale::En, ["System", "Light", "Dark"]),
        (Locale::ZhCn, ["跟随系统", "浅色", "深色"]),
        (Locale::Ja, ["システム", "ライト", "ダーク"]),
        (Locale::Fr, ["Système", "Clair", "Sombre"]),
        (Locale::Es, ["Sistema", "Claro", "Oscuro"]),
        (Locale::De, ["System", "Hell", "Dunkel"]),
        (Locale::Hi, ["सिस्टम", "लाइट", "डार्क"]),
        (Locale::En, ["System", "Light", "Dark"]),
    ] {
        init(Some(locale.code()));
        for ((theme, label), saved) in AppTheme::ALL
            .iter()
            .zip(labels)
            .zip(["system", "light", "dark"])
        {
            assert_eq!(theme.label(), label, "{} {saved}", locale.code());
            assert_eq!(theme.as_json(), saved);
            assert_eq!(AppTheme::from_json(saved), Some(*theme));
        }
    }
}

#[test]
fn recording_quality_page_names_the_modes_in_every_language() {
    const CHILD: &str = "CAP_GPUI_TEST_QUALITY_MODE_NAMES";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "i18n::tests::recording_quality_page_names_the_modes_in_every_language",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove(LOCALE_ENV)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    use tr::settings::quality::{instant, studio};
    for (locale, studio_title, instant_title, studio_in_a_sentence) in [
        (Locale::En, "Studio mode", "Instant mode", "Studio mode"),
        (Locale::ZhCn, "Studio 模式", "Instant 模式", "Studio 模式"),
        (Locale::Ja, "Studioモード", "Instantモード", "Studioモード"),
        (Locale::Fr, "Mode Studio", "Mode Instant", "mode Studio"),
        (Locale::Es, "Modo Studio", "Modo Instant", "modo Studio"),
        (Locale::De, "Studio-Modus", "Instant-Modus", "Studio-Modus"),
        (Locale::Hi, "Studio मोड", "Instant मोड", "Studio मोड"),
    ] {
        init(Some(locale.code()));
        let code = locale.code();
        assert_eq!(studio::title(), studio_title, "{code}");
        assert_eq!(instant::title(), instant_title, "{code}");
        assert_eq!(studio::title(), tr::main::mode::header::studio(), "{code}");
        assert_eq!(
            instant::title(),
            tr::main::mode::header::instant(),
            "{code}"
        );
        assert!(
            instant::description().contains(studio_in_a_sentence),
            "{code}"
        );
        for text in [
            studio::description(),
            studio::resolution_description(),
            studio::resolution_description_several(),
            studio::resolution_description_compatibility(),
        ] {
            assert!(text.contains("4K"), "{code}: {text}");
        }
        let camera_note = studio::resolution_description_compatibility();
        assert!(camera_note.contains("1600 × 1000"), "{code}");
        assert!(camera_note.contains(studio::compatibility()), "{code}");
        assert!(!studio::resolution().is_empty(), "{code}");
        assert!(!studio::automatic().is_empty(), "{code}");
        assert_ne!(studio::automatic(), studio::recommended(), "{code}");
        let up_to = studio::resolution_up_to("5120 × 2880");
        assert!(
            up_to.contains("5120 × 2880") && up_to != "5120 × 2880",
            "{code}"
        );
    }
    init(Some(Locale::En.code()));
}

/// Ask's seconds counter and its "Thought for" line keep their number in
/// every language.
#[test]
fn ask_thinking_times_show_their_seconds_in_every_language() {
    const CHILD: &str = "CAP_GPUI_TEST_ASK_THINKING_TIMES";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "i18n::tests::ask_thinking_times_show_their_seconds_in_every_language",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove(LOCALE_ENV)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    use tr::documents::ask::{elapsed, thought_for};
    let mut seen = std::collections::HashSet::new();
    for locale in Locale::ALL.iter().copied().chain([Locale::En]) {
        init(Some(locale.code()));
        for text in [thought_for(7), elapsed(7)] {
            assert!(
                text.contains('7') && !text.contains('{'),
                "{}: {text}",
                locale.code()
            );
        }
        seen.insert(thought_for(7));
    }
    assert!(seen.len() >= 7, "each language has its own: {seen:?}");
    assert_eq!(thought_for(3), "Thought for 3s");
    assert_eq!(elapsed(12), "12s");
}

#[test]
fn language_picker_english() {
    assert_eq!(tr::settings::general::language::title(), "Language");
    assert_eq!(
        tr::settings::general::language::description(),
        "Choose the language Cap is shown in."
    );
    assert_eq!(tr::settings::general::language::label(), "App language");
    assert_eq!(
        tr::settings::general::language::system_default("Deutsch"),
        "System default (Deutsch)"
    );
    assert_eq!(
        KEYS.iter()
            .filter(|key| key.starts_with(NEW_IN_THE_LANGUAGE_PICKER))
            .count(),
        4
    );
}

#[test]
fn system_tags_resolve_to_catalogs() {
    for (tag, expected) in [
        ("en-US", Some(Locale::En)),
        ("en_GB.UTF-8", Some(Locale::En)),
        ("fr-CA", Some(Locale::Fr)),
        ("de_DE@euro", Some(Locale::De)),
        ("es-419", Some(Locale::Es)),
        ("hi-IN", Some(Locale::Hi)),
        ("ja-JP", Some(Locale::Ja)),
        ("JA", Some(Locale::Ja)),
        ("zh", Some(Locale::ZhCn)),
        ("zh-CN", Some(Locale::ZhCn)),
        ("zh-SG", Some(Locale::ZhCn)),
        ("zh-Hans", Some(Locale::ZhCn)),
        ("zh-Hans-HK", Some(Locale::ZhCn)),
        ("zh_CN.UTF-8", Some(Locale::ZhCn)),
        ("zh-Hant", None),
        ("zh-Hant-CN", None),
        ("zh-TW", None),
        ("zh-HK", None),
        ("pt-BR", None),
        ("C", None),
        ("", None),
    ] {
        assert_eq!(match_tag(tag), expected, "{tag:?}");
    }
}

#[test]
fn traditional_chinese_falls_through_to_the_next_language() {
    let tags = |tags: &[&str]| tags.iter().map(|tag| tag.to_string()).collect::<Vec<_>>();
    assert_eq!(first_supported(tags(&["zh-Hant-TW", "ja-JP"])), Locale::Ja);
    assert_eq!(first_supported(tags(&["zh-Hant-TW"])), Locale::En);
    assert_eq!(first_supported(tags(&["pt-BR", "de-AT", "fr"])), Locale::De);
    assert_eq!(first_supported(Vec::new()), Locale::En);
}

#[test]
fn system_default_follows_the_system_language_and_a_choice_overrides_it() {
    assert_eq!(
        resolve_preference(Preference::System, || Locale::Ja),
        Locale::Ja
    );
    assert_eq!(
        resolve_preference(Preference::Fixed(Locale::De), || Locale::Ja),
        Locale::De
    );
}

#[test]
fn stored_preferences_round_trip_and_unknown_values_follow_the_system() {
    assert_eq!(Preference::from_setting(None), Preference::System);
    assert_eq!(Preference::from_setting(Some("system")), Preference::System);
    assert_eq!(Preference::from_setting(Some("pt-BR")), Preference::System);
    assert_eq!(Preference::System.setting(), "system");
    for locale in Locale::ALL {
        let preference = Preference::Fixed(locale);
        assert_eq!(
            Preference::from_setting(Some(preference.setting())),
            preference
        );
    }
    let options: Vec<Preference> = Preference::options().collect();
    assert_eq!(options.len(), Locale::ALL.len() + 1);
    assert_eq!(options[0], Preference::System);
    assert_eq!(options[1], Preference::Fixed(Locale::En));
}

#[test]
fn picker_lists_endonyms_and_pseudo_only_in_debug_builds() {
    let endonyms: Vec<&str> = Locale::ALL.iter().map(|locale| locale.endonym()).collect();
    let mut expected = vec![
        "English",
        "简体中文",
        "日本語",
        "Français",
        "Español",
        "Deutsch",
        "हिन्दी",
    ];
    if cfg!(debug_assertions) {
        expected.push("Pseudo");
    }
    assert_eq!(endonyms, expected);
    assert_eq!(
        Locale::from_code("pseudo").is_some(),
        cfg!(debug_assertions)
    );
}

#[test]
fn only_cjk_and_devanagari_catalogs_change_the_font_cascade() {
    let first = |locale| {
        crate::theme::locale_font_fallbacks(locale)
            .map(|fallbacks| fallbacks.fallback_list().to_vec())
    };
    for locale in [Locale::En, Locale::Fr, Locale::Es, Locale::De] {
        assert_eq!(first(locale), None, "{locale:?}");
    }
    assert_eq!(
        first(Locale::Ja).unwrap(),
        ["Hiragino Sans", "Yu Gothic UI", "Noto Sans CJK JP"]
    );
    assert_eq!(
        first(Locale::ZhCn).unwrap(),
        ["PingFang SC", "Microsoft YaHei UI", "Noto Sans CJK SC"]
    );
    assert_eq!(
        first(Locale::Hi).unwrap(),
        ["Kohinoor Devanagari", "Nirmala UI", "Noto Sans Devanagari"]
    );
}

/// Geist has no CJK or Devanagari glyphs, so those clusters are sized the way
/// the system faces set them: ideographs and kana are one em, Devanagari
/// letters a little over half, vowel signs a third or nothing.
fn missing_glyph_width(cluster: &str, size: f32) -> f32 {
    cluster
        .chars()
        .map(|c| match c {
            '\u{0900}'..='\u{0902}'
            | '\u{093A}'
            | '\u{093C}'
            | '\u{0941}'..='\u{0948}'
            | '\u{094D}'
            | '\u{0951}'..='\u{0957}'
            | '\u{0962}'..='\u{0963}' => 0.,
            '\u{0903}'
            | '\u{093B}'
            | '\u{093E}'..='\u{0940}'
            | '\u{0949}'..='\u{094C}'
            | '\u{094E}'..='\u{094F}' => 0.34,
            '\u{0900}'..='\u{097F}' => 0.62,
            _ => 1.,
        })
        .sum::<f32>()
        * size
}

/// Every string with a `max_px` budget, in every catalog, measured with the
/// bundled Geist Medium (the widest weight these labels use). A translation
/// over 92% of the budget fails (the system UI font differs from Geist by a
/// few percent), unless English is already wider, which then is the limit.
#[test]
fn translations_fit_their_width_budgets() {
    use cosmic_text::{
        Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Weight, fontdb::Database,
    };

    let fonts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/fonts");
    let mut database = Database::new();
    for name in ["Geist.ttf", "Geist-Medium.ttf"] {
        database.load_font_data(std::fs::read(fonts.join(name)).unwrap());
    }
    let mut system = FontSystem::new_with_locale_and_db("en-US".into(), database);
    let attrs = Attrs::new()
        .family(Family::Name("Geist"))
        .weight(Weight::MEDIUM);

    let mut measure = |text: &str, size: f32| {
        let mut buffer = Buffer::new(&mut system, Metrics::new(size, size * 1.25));
        buffer.set_size(&mut system, None, None);
        buffer.set_text(&mut system, text, &attrs, Shaping::Advanced);
        buffer.shape_until_scroll(&mut system, false);
        buffer
            .layout_runs()
            .map(|run| {
                let mut width = 0.;
                let mut missing_cluster = None;
                for glyph in run.glyphs {
                    if glyph.glyph_id != 0 {
                        width += glyph.w;
                    } else if missing_cluster != Some((glyph.start, glyph.end)) {
                        // A shaped syllable can be several .notdef glyphs
                        // that all point at the same cluster.
                        missing_cluster = Some((glyph.start, glyph.end));
                        width += missing_glyph_width(&run.text[glyph.start..glyph.end], size);
                    }
                }
                width
            })
            .fold(0., f32::max)
    };

    let mut measured = 0;
    let mut failures = Vec::new();
    for fit in &FITS {
        // English is what ships today; where it already runs past 92% the
        // translations may not be any wider than it.
        let limit = (fit.max_px * 0.92).max(measure(fit.text[0], fit.size));
        for (locale, text) in Locale::ALL.iter().zip(fit.text).skip(1) {
            if locale.code() == "pseudo" {
                continue;
            }
            let width = measure(text, fit.size);
            measured += 1;
            if width > limit {
                failures.push(format!(
                    "{} `{}` {text:?}: {width:.1}px, limit {limit:.1}px of {}px",
                    locale.code(),
                    fit.key,
                    fit.max_px
                ));
            }
        }
    }
    assert!(measured > 0);
    assert!(
        failures.is_empty(),
        "over 92% of the width budget:\n{}",
        failures.join("\n")
    );
}

#[test]
fn english_messages_format_like_the_literals_they_replaced() {
    let version = "0.6.1";
    assert_eq!(tr::tray::version(version), format!("Cap v{version}"));
    let names = "Cap Camera, Cap Settings".to_string();
    assert_eq!(
        tr::settings::general::excluded_windows::missing_body(&names),
        format!(
            "Camera, settings, or recording windows can appear as black \
                                 boxes in screen recordings. Missing: {names}."
        )
    );
    let origin = "https://cap.example.com";
    assert_eq!(
        tr::settings::general::self_host::confirm_change(origin),
        format!(
            "Are you sure you want to change the server URL to '{origin}'? You will need \
                 to sign in again."
        )
    );

    assert_eq!(
        tr::menu::update::badge_progress("0.4.0", 42),
        "v0.4.0 · 42%"
    );
    assert_eq!(tr::menu::update::badge_version("0.4.0"), "v0.4.0");
    assert_eq!(
        tr::all_in_one::hint::with_key("Window", "Space/W"),
        "Window (Space/W)"
    );
    assert_eq!(
        tr::screenshot_tools::tool::with_key("Rectangle", "R"),
        "Rectangle (R)"
    );
}

#[test]
fn prompt_buttons_keep_their_roles() {
    assert_eq!(
        gpui::PromptButton::ok(tr::common::ok()),
        gpui::PromptButton::from("Ok")
    );
    assert_eq!(
        gpui::PromptButton::cancel(tr::common::cancel()),
        gpui::PromptButton::from("Cancel")
    );
}

#[test]
fn every_key_is_used_outside_the_catalog() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let i18n = src.join("i18n");
    let mut sources = String::new();
    let mut pending = vec![src];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if path != i18n {
                    pending.push(path);
                }
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                sources.push_str(&std::fs::read_to_string(&path).unwrap());
                sources.push('\n');
            }
        }
    }
    sources.push_str(&std::fs::read_to_string(i18n.join("messages.rs")).unwrap());
    let unused: Vec<&str> = KEYS
        .iter()
        .copied()
        .filter(|key| {
            let accessor = format!("tr::{}", key.replace('.', "::"));
            !sources.match_indices(&accessor).any(|(at, _)| {
                sources[at + accessor.len()..]
                    .chars()
                    .next()
                    .is_none_or(|next| !(next.is_ascii_alphanumeric() || next == '_'))
            })
        })
        .collect();
    assert!(
        unused.is_empty(),
        "keys in locales/en.toml that no code reads: {unused:?}"
    );
}

/// The Cap Pro row at the foot of the Notes sidebar keeps two lines of
/// height for its status line in every state, so a state change never moves
/// the list, the button or Trash. Every catalog's row lines (with counts from
/// 1 to 10) must wrap into those two lines at the row's width, measured with
/// the bundled Geist at the row's 12.5 px and a 5% margin for the system font.
/// Wrapping is fine; a third line would be clipped.
#[test]
fn the_notes_pro_row_never_needs_more_than_its_two_lines() {
    use crate::meetings_ui::documents::cap_ai_row_metrics as row;
    use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, fontdb::Database};

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut database = Database::new();
    database.load_font_data(std::fs::read(root.join("assets/fonts/Geist.ttf")).unwrap());
    let mut system = FontSystem::new_with_locale_and_db("en-US".into(), database);
    let attrs = Attrs::new().family(Family::Name("Geist"));
    let size = 12.5;
    let mut width_of = |text: &str| -> f32 {
        let mut buffer = Buffer::new(&mut system, Metrics::new(size, size * 1.25));
        buffer.set_size(&mut system, None, None);
        buffer.set_text(&mut system, text, &attrs, Shaping::Advanced);
        buffer.shape_until_scroll(&mut system, false);
        buffer
            .layout_runs()
            .map(|run| {
                let mut width = 0.;
                let mut missing = None;
                for glyph in run.glyphs {
                    if glyph.glyph_id != 0 {
                        width += glyph.w;
                    } else if missing != Some((glyph.start, glyph.end)) {
                        missing = Some((glyph.start, glyph.end));
                        width += missing_glyph_width(&run.text[glyph.start..glyph.end], size);
                    }
                }
                width
            })
            .fold(0., f32::max)
    };
    // Greedy wrap: between words, and between any two CJK characters.
    let mut lines_of = |text: &str| -> usize {
        let mut pieces: Vec<String> = Vec::new();
        for word in text.split(' ') {
            let mut current = String::new();
            for c in word.chars() {
                let cjk = ('\u{3000}'..='\u{9fff}').contains(&c)
                    || ('\u{ff00}'..='\u{ffef}').contains(&c);
                if cjk {
                    if !current.is_empty() {
                        pieces.push(std::mem::take(&mut current));
                    }
                    pieces.push(c.to_string());
                } else {
                    current.push(c);
                }
            }
            if !current.is_empty() {
                pieces.push(current);
            }
            pieces.push(" ".into());
        }
        let limit = row::TEXT_WIDTH * 0.95;
        let (mut lines, mut line) = (1, String::new());
        for piece in pieces {
            let candidate = format!("{line}{piece}");
            if width_of(candidate.trim_end()) > limit && !line.trim().is_empty() {
                lines += 1;
                line = piece.trim_start().to_string();
            } else {
                line = candidate;
            }
        }
        lines
    };

    // Every value of a key in the [cap_ai.row] section (plain, `text`, or
    // plural forms), straight from each catalog.
    let values = |catalog: &str| -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut inside = false;
        for line in catalog.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                inside = line == "[cap_ai.row]";
                continue;
            }
            let Some((key, value)) = line.split_once(" = ").filter(|_| inside) else {
                continue;
            };
            let rest = value;
            if rest.starts_with('"') {
                out.push((key.to_string(), rest.trim_matches('"').to_string()));
                continue;
            }
            for field in ["text", "one", "few", "many", "other"] {
                // A field starts the table or follows a comma, so `context`
                // never reads as `text`.
                for lead in ["{ ", ", "] {
                    let marker = format!("{lead}{field} = \"");
                    if let Some(at) = rest.find(&marker) {
                        let after = &rest[at + marker.len()..];
                        if let Some(end) = after.find('"') {
                            out.push((format!("{key}.{field}"), after[..end].to_string()));
                        }
                    }
                }
            }
        }
        out
    };

    let mut checked = 0;
    let mut failures = Vec::new();
    for locale in Locale::ALL {
        if locale.code() == "pseudo" {
            continue;
        }
        let path = root.join(format!("locales/{}.toml", locale.code()));
        let catalog = std::fs::read_to_string(&path).unwrap();
        let found = values(&catalog);
        assert!(
            found.len() >= 3,
            "{}: no [cap_ai.row] strings",
            locale.code()
        );
        for (key, text) in found {
            // `\u00A0` keeps Cap AI and Cap Pro together, as GPUI wraps
            // only at plain spaces.
            let text = text.replace("\\u00A0", "\u{a0}");
            for count in ["1", "2", "3", "10"] {
                let text = text.replace("{count}", count);
                let lines = lines_of(&text);
                checked += 1;
                if lines > row::LINES {
                    failures.push(format!(
                        "{} `cap_ai.row.{key}` {text:?}: {lines} lines",
                        locale.code()
                    ));
                }
            }
        }
    }
    assert!(checked > 0);
    assert!(
        failures.is_empty(),
        "more lines than the row keeps:\n{}",
        failures.join("\n")
    );
}

/// Off macOS the image editor's hints name keys (Ctrl, Shift) rather than
/// showing the Mac's ⌘ ⌥ ⌃ ⇧, in every language; the macOS ones keep them.
#[test]
fn editor_hints_off_macos_name_their_keys_in_every_language() {
    const CHILD: &str = "CAP_GPUI_TEST_EDITOR_HINT_KEYS";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "i18n::tests::editor_hints_off_macos_name_their_keys_in_every_language",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove(LOCALE_ENV)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    const MAC_GLYPHS: [char; 4] = ['⌘', '⌥', '⌃', '⇧'];
    for locale in Locale::ALL.iter().copied().chain([Locale::En]) {
        init(Some(locale.code()));
        let other = crate::screenshot_canvas::editor_hints(false);
        for hint in [other.snap, other.done, other.export] {
            assert!(!hint.contains(MAC_GLYPHS), "{}: {hint}", locale.code());
        }
        let mac = crate::screenshot_canvas::editor_hints(true);
        for hint in [mac.snap, mac.done, mac.export] {
            assert!(hint.contains(MAC_GLYPHS), "{}: {hint}", locale.code());
        }
    }
}

#[test]
fn windows_force_ffmpeg_description_drops_the_parenthetical() {
    const CHILD: &str = "CAP_GPUI_TEST_FORCE_FFMPEG_DESCRIPTION";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "i18n::tests::windows_force_ffmpeg_description_drops_the_parenthetical",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove(LOCALE_ENV)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    for (locale, expected) in [
        (Locale::De, "Hardware-Decoder überspringen"),
        (Locale::Es, "Omitir el decodificador por hardware"),
        (Locale::Fr, "Ignorer le décodeur matériel"),
        (Locale::Hi, "हार्डवेयर डिकोडर छोड़ें"),
        (Locale::Ja, "ハードウェアデコーダを使わない"),
        (Locale::ZhCn, "跳过硬件解码器"),
        (Locale::En, "Skip hardware decoder"),
    ] {
        let code = locale.code();
        init(Some(code));
        let windows = tr::editor::export::advanced::force_ffmpeg_description_windows();
        assert_eq!(windows, expected, "{code}");
        let parenthetical = tr::editor::export::advanced::force_ffmpeg_description()
            .strip_prefix(windows)
            .map(str::trim_start);
        assert!(
            parenthetical.is_some_and(|rest| {
                rest.starts_with(['(', '（']) && rest.ends_with([')', '）'])
            }),
            "{code}: {parenthetical:?}"
        );
    }
}
