package so.cap.mobile.services

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ScreenAudioTest {
    @Test
    fun playbackHasNoLiveMicrophoneAndKeepsItsPcm() {
        lateinit var source: ScreenMicrophoneControl
        var stopped = false
        val stop = { stopped = true }
        val audio =
            checkNotNull(
                ScreenAudio.start(
                    microphone = false,
                    granted = true,
                    open = {
                        source = it
                        stop
                    },
                    warn = { error(it) },
                )
            )
        assertFalse(source.microphoneSource)
        assertNull(audio.microphone)
        val before = byteArrayOf(1, -2, 3, -4)
        audio.microphone?.toggle()
        source.process(before)
        assertArrayEquals(byteArrayOf(1, -2, 3, -4), before)
        val after = byteArrayOf(-5, 6, -7, 8)
        audio.microphone?.toggle()
        source.process(after)
        assertArrayEquals(byteArrayOf(-5, 6, -7, 8), after)
        audio.stop()
        assertTrue(stopped)
    }

    @Test
    fun theLiveMicrophoneMutesAndRestoresOnlyItsOwnPcm() {
        lateinit var source: ScreenMicrophoneControl
        var stopped = false
        val stop = { stopped = true }
        val audio =
            checkNotNull(
                ScreenAudio.start(
                    microphone = true,
                    granted = true,
                    open = {
                        source = it
                        stop
                    },
                    warn = { error(it) },
                )
            )
        val control = checkNotNull(audio.microphone)
        assertTrue(source.microphoneSource)
        assertTrue(control.on)
        val muted = byteArrayOf(1, -2, 3, -4)
        control.toggle()
        source.process(muted)
        assertFalse(control.on)
        assertArrayEquals(ByteArray(4), muted)
        control.toggle()
        val restored = byteArrayOf(5, -6, 7, -8)
        source.process(restored)
        assertTrue(control.on)
        assertArrayEquals(byteArrayOf(5, -6, 7, -8), restored)
        audio.stop()
        assertTrue(stopped)
    }

    @Test
    fun failedMicrophoneStartWarnsOnceWithoutTryingPlayback() {
        val opened = mutableListOf<Boolean>()
        val warnings = mutableListOf<String>()
        val audio =
            ScreenAudio.start(
                microphone = true,
                granted = true,
                open = {
                    opened += it.microphoneSource
                    null
                },
                warn = { warnings += it },
            )
        assertNull(audio)
        assertEquals(listOf(true), opened)
        assertEquals(listOf("Microphone unavailable. Recording video without sound."), warnings)
    }

    @Test
    fun failedPlaybackDoesNotStartAMicrophone() {
        val warnings = mutableListOf<String>()
        val audio =
            ScreenAudio.start(
                microphone = false,
                granted = true,
                open = {
                    assertFalse(it.microphoneSource)
                    null
                },
                warn = { warnings += it },
            )
        assertNull(audio)
        assertEquals(listOf("App audio unavailable. Recording video without sound."), warnings)
    }

    @Test
    fun losingAudioAccessDuringStartupWarnsInsteadOfAbortingVideoSetup() {
        for (failure in listOf(SecurityException(), IllegalStateException())) {
            val warnings = mutableListOf<String>()
            val audio =
                ScreenAudio.start(
                    microphone = true,
                    granted = true,
                    open = { throw failure },
                    warn = { warnings += it },
                )
            assertNull(audio)
            assertEquals(listOf("Microphone unavailable. Recording video without sound."), warnings)
        }
    }

    @Test
    fun deniedAudioAccessOpensNeitherSource() {
        for (microphone in listOf(true, false)) {
            val audio =
                ScreenAudio.start(
                    microphone,
                    granted = false,
                    open = { error("Unexpected audio input") },
                    warn = { error(it) },
                )
            assertNull(audio)
        }
    }
}
