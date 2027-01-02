package so.cap.mobile.features.studio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.mobile.app.SpeechModelStatus

class SpeechStartTest {
    private val calls = mutableListOf<String>()
    private val start = SpeechStart({ calls += "listen" }, { calls += "fetch" })

    @Test
    fun aPhoneWithTheModelListensAtOnce() {
        start.begin(SpeechModelStatus.Ready)

        assertEquals(listOf("listen"), calls)
        assertFalse(start.isFetching)
    }

    @Test
    fun aPhoneWithoutItFetchesThenListensByItselfOnce() {
        start.begin(SpeechModelStatus.Absent)
        assertTrue(start.isFetching)
        start.follow(SpeechModelStatus.Downloading(1, 2))
        assertEquals(listOf("fetch"), calls)

        start.follow(SpeechModelStatus.Ready)
        start.follow(SpeechModelStatus.Ready)

        assertEquals(listOf("fetch", "listen"), calls)
        assertFalse(start.isFetching)
    }

    @Test
    fun aModelThatArrivesAfterStoppingDoesNotListen() {
        start.begin(SpeechModelStatus.Absent)
        start.stop()

        start.follow(SpeechModelStatus.Ready)

        assertEquals(listOf("fetch"), calls)
    }
}
