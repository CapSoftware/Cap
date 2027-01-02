package so.cap.mobile.app

import android.content.Context
import android.text.format.DateFormat
import androidx.annotation.StringRes
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import so.cap.mobile.R

enum class MadeKind(@StringRes internal val title: Int) {
    Screen(R.string.made_screen),
    Studio(R.string.made_studio),
    Camera(R.string.made_camera),
    Screenshot(R.string.made_screenshot),
}

/** What something made here is called until someone names it. The day and time are the phone's. */
fun Context.madeTitle(kind: MadeKind, at: Instant = Instant.now()): String {
    val locale = resources.configuration.locales[0]
    val skeleton = if (DateFormat.is24HourFormat(this)) "dMMMHm" else "dMMMhm"
    val moment =
        DateTimeFormatter.ofPattern(DateFormat.getBestDateTimePattern(locale, skeleton), locale)
            .withZone(ZoneId.systemDefault())
            .format(at)
    return getString(kind.title, moment)
}
