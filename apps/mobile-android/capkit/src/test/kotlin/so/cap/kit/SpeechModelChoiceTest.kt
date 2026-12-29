package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class SpeechModelChoiceTest {
    private val gib = 1L shl 30
    private val mib = 1L shl 20
    private val base = SpeechCatalogue.BASE_EN
    private val tiny = SpeechCatalogue.TINY_EN

    @Test
    fun aPhoneWithEnoughMemoryDownloadsTheBaseModel() {
        assertEquals(base, SpeechModelChoice.forDownload(totalMemory = 6 * gib, lowRam = false))
        assertEquals(base, SpeechModelChoice.forDownload(totalMemory = 3 * gib, lowRam = false))
    }

    @Test
    fun aLowMemoryPhoneDownloadsTheTinyModel() {
        assertEquals(tiny, SpeechModelChoice.forDownload(totalMemory = 3 * gib - 1, lowRam = false))
        assertEquals(tiny, SpeechModelChoice.forDownload(totalMemory = 8 * gib, lowRam = true))
    }

    @Test
    fun aRunUsesTheBaseModelOnlyWhenThereIsRoomForIt() {
        val both = listOf(tiny, base)
        assertEquals(base, SpeechModelChoice.forRun(both, headroom = 300 * mib, seconds = 0.0))
        assertEquals(tiny, SpeechModelChoice.forRun(both, headroom = 300 * mib - 1, seconds = 0.0))
        assertEquals(tiny, SpeechModelChoice.forRun(both, headroom = 100 * mib, seconds = 0.0))
    }

    @Test
    fun aLongerRecordingNeedsMoreRoomForTheBaseModel() {
        val both = listOf(tiny, base)
        val hour = SpeechModelChoice.LONGEST_SECONDS.toDouble()
        val needed = SpeechModelChoice.BASE_RUN + (hour * SpeechModelChoice.RUN_PER_SECOND).toLong()

        assertEquals(base, SpeechModelChoice.forRun(both, headroom = needed, seconds = hour))
        assertEquals(tiny, SpeechModelChoice.forRun(both, headroom = needed - 1, seconds = hour))
        assertEquals(tiny, SpeechModelChoice.forRun(both, headroom = 300 * mib, seconds = 60.0))
    }

    @Test
    fun aRunStillUsesTheOnlyInstalledModelWhenMemoryIsTight() {
        assertEquals(
            base,
            SpeechModelChoice.forRun(listOf(base), headroom = 50 * mib, seconds = 0.0),
        )
        assertEquals(
            tiny,
            SpeechModelChoice.forRun(listOf(tiny), headroom = 50 * mib, seconds = 0.0),
        )
        assertNull(SpeechModelChoice.forRun(emptyList(), headroom = 4 * gib, seconds = 0.0))
    }

    @Test
    fun onlyTheBaseModelIsTrustedToFindFillers() {
        assertEquals(true, SpeechCatalogue.findsFillers("base.en-q5_1"))
        assertEquals(false, SpeechCatalogue.findsFillers("tiny.en-q5_1"))
        assertEquals(false, SpeechCatalogue.findsFillers("something-else"))
    }

    @Test
    fun theBaseModelIsPinnedLikeTheTinyOne() {
        assertEquals("ggml-base.en-q5_1.bin", base.fileName)
        assertEquals(59_721_011, base.bytes)
        assertEquals(
            "4baf70dd0d7c4247ba2b81fafd9c01005ac77c2f9ef064e00dcf195d0e2fdd2f",
            base.sha256,
        )
        assertEquals(tiny.url.substringBeforeLast('/'), base.url.substringBeforeLast('/'))
        assertEquals(listOf(tiny, base), SpeechCatalogue.ALL)
    }
}
