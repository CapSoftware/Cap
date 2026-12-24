package so.cap.mobile.app

import android.content.Context
import android.content.res.Configuration
import android.text.format.DateFormat
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import java.time.Instant
import java.time.LocalDateTime
import java.time.ZoneId
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class MadeTitleTest {
    private val context = ApplicationProvider.getApplicationContext<Context>()
    private val at: Instant =
        LocalDateTime.of(2026, 12, 24, 2, 28).atZone(ZoneId.systemDefault()).toInstant()

    private fun phone(locale: Locale): Context =
        context.createConfigurationContext(
            Configuration(context.resources.configuration).apply { setLocale(locale) }
        )

    private fun Context.titles() = MadeKind.entries.map { madeTitle(it, at).replace('\u202f', ' ') }

    private fun Context.time(ofDay: String, ofHalfDay: String) =
        if (DateFormat.is24HourFormat(this)) ofDay else ofHalfDay

    @Test
    fun titlesNameTheKindTheDayAndTheTimeTheWayThePhoneWritesThem() {
        val british = phone(Locale.UK)
        val american = phone(Locale.US)

        assertEquals(
            listOf("Screen recording", "Studio recording", "Camera recording", "Screenshot").map {
                "$it 24 Dec, ${british.time("02:28", "2:28 am")}"
            },
            british.titles(),
        )
        assertEquals(
            "Screenshot Dec 24, ${american.time("02:28", "2:28 AM")}",
            american.titles().last(),
        )
    }
}
