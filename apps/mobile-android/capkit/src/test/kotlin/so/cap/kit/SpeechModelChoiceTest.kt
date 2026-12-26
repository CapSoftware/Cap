package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class SpeechModelChoiceTest {
    private val gib = 1L shl 30
    private val mib = 1L shl 20
    private val base = SpeechCatalogue.BASE_EN
    private val tiny = SpeechCatalogue.TINY_EN

    private fun download(memory: Long, lowRam: Boolean = false, fastCpu: Boolean = true) =
        SpeechModelChoice.forDownload(memory, lowRam, fastCpu)

    @Test
    fun aPhoneWithEnoughMemoryDownloadsTheBaseModel() {
        assertEquals(base, download(6 * gib))
        assertEquals(base, download(3 * gib))
    }

    @Test
    fun aSmallOrSlowPhoneDownloadsTheTinyModel() {
        assertEquals(tiny, download(3 * gib - 1))
        assertEquals(tiny, download(8 * gib, lowRam = true))
        assertEquals(tiny, download(8 * gib, fastCpu = false))
    }

    @Test
    fun aRunUsesTheBaseModelOnlyWhenThereIsRoomForIt() {
        val both = listOf(tiny, base)
        assertEquals(base, SpeechModelChoice.forRun(both, headroom = 300 * mib))
        assertEquals(tiny, SpeechModelChoice.forRun(both, headroom = 300 * mib - 1))
    }

    @Test
    fun aRunStillUsesTheOnlyInstalledModelWhenMemoryIsTight() {
        assertEquals(base, SpeechModelChoice.forRun(listOf(base), headroom = 50 * mib))
        assertEquals(tiny, SpeechModelChoice.forRun(listOf(tiny), headroom = 50 * mib))
        assertNull(SpeechModelChoice.forRun(emptyList(), headroom = 4 * gib))
    }

    @Test
    fun theBaseModelIsPinnedLikeTheTinyOne() {
        assertEquals("ggml-base.en-q8_0.bin", base.fileName)
        assertEquals(81_781_811, base.bytes)
        assertEquals(
            "a4d4a0768075e13cfd7e19df3ae2dbc4a68d37d36a7dad45e8410c9a34f8c87e",
            base.sha256,
        )
        assertEquals(tiny.url.substringBeforeLast('/'), base.url.substringBeforeLast('/'))
        assertEquals(listOf(tiny, base), SpeechCatalogue.ALL)
    }
}
