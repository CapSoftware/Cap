package so.cap.mobile.designsystem

import android.content.Context
import androidx.compose.ui.text.TextMeasurer
import androidx.compose.ui.text.font.createFontFamilyResolver
import androidx.compose.ui.text.intl.LocaleList
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection

/**
 * Loads the fonts the first screen is set in, and what Android reads the first time a process lays
 * out text. Both are kept for the whole process. Call it off the main thread.
 */
fun prepareType(context: Context) {
    val measurer =
        TextMeasurer(
            defaultFontFamilyResolver = createFontFamilyResolver(context),
            defaultDensity = Density(context),
            defaultLayoutDirection = LayoutDirection.Ltr,
            defaultLocaleList =
                LocaleList(context.resources.configuration.locales.toLanguageTags()),
            cacheSize = 0,
        )
    for (style in listOf(CapType.idleClock, CapType.control, CapType.secondary)) {
        measurer.measure(capTime("0:03"), style)
    }
}
