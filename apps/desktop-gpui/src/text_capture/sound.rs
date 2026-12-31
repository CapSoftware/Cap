//! Text capture's cue is the screenshot sounds' text cue, so Play sounds
//! governs it like every other screenshot sound.

pub fn play() {
    crate::screenshot_output::play_screenshot_sound(
        crate::screenshot_output::ScreenshotSound::TextRecognized,
    );
}
