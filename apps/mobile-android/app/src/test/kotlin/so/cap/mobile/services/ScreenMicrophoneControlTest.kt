package so.cap.mobile.services

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ScreenMicrophoneControlTest {
    @Test
    fun internalAudioDoesNotReportAMicrophoneThatCannotBeEnabled() {
        val control = ScreenMicrophoneControl(microphoneSource = false)
        val pcm = byteArrayOf(1, 2, 3)

        control.toggle()
        control.process(pcm)

        assertFalse(control.on)
        assertArrayEquals(byteArrayOf(1, 2, 3), pcm)
    }

    @Test
    fun aMicrophoneSourceCanBeMutedAndUnmuted() {
        val control = ScreenMicrophoneControl(microphoneSource = true)
        val pcm = byteArrayOf(1, 2, 3)

        control.toggle()
        control.process(pcm)

        assertFalse(control.on)
        assertArrayEquals(byteArrayOf(0, 0, 0), pcm)

        control.toggle()

        assertTrue(control.on)
    }
}
