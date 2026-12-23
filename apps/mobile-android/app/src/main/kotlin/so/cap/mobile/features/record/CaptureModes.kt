package so.cap.mobile.features.record

import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import so.cap.mobile.R

enum class CaptureMode(
    @StringRes val title: Int,
    @StringRes val shortTitle: Int,
    @DrawableRes val icon: Int,
) {
    INSTANT(
        R.string.recorder_mode_instant,
        R.string.recorder_mode_instant_short,
        R.drawable.ic_bolt,
    ),
    STUDIO(R.string.recorder_mode_studio, R.string.recorder_mode_studio_short, R.drawable.ic_movie),
    SCREENSHOT(
        R.string.recorder_mode_screenshot,
        R.string.recorder_mode_screenshot_short,
        R.drawable.ic_screenshot_frame,
    ),
}
