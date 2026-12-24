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

    private fun titles(locale: Locale): List<String> {
        val phone = Configuration(context.resources.configuration).apply { setLocale(locale) }
        val there = context.createConfigurationContext(phone)
        return MadeKind.entries.map { there.madeTitle(it, at).replace('\u202f', ' ') }
    }

    private fun time(ofDay: String, ofHalfDay: String) =
        if (DateFormat.is24HourFormat(context)) ofDay else ofHalfDay

    @Test
    fun titlesNameTheKindTheDayAndTheTimeTheWayThePhoneWritesThem() {
        assertEquals(
            listOf("Screen recording", "Studio recording", "Camera recording", "Screenshot").map {
                "$it 24 Dec, ${time("02:28", "2:28 am")}"
            },
            titles(Locale.UK),
        )
        assertEquals("Screenshot Dec 24, ${time("02:28", "2:28 AM")}", titles(Locale.US).last())
    }
}
