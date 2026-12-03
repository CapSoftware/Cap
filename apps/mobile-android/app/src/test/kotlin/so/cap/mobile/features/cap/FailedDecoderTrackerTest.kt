package so.cap.mobile.features.cap

import androidx.annotation.OptIn
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.mediacodec.MediaCodecInfo
import androidx.media3.exoplayer.video.MediaCodecVideoDecoderException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

@OptIn(UnstableApi::class)
class FailedDecoderTrackerTest {
    private fun decoder(name: String, software: Boolean = false) =
        MediaCodecInfo.newInstance(
            name,
            "video/avc",
            "video/avc",
            null,
            !software,
            software,
            !software,
            false,
            false,
        )

    @Test
    fun decodersAreUnchangedBeforeAFailure() {
        val tracker = FailedDecoderTracker()
        val decoders =
            listOf(
                decoder("c2.hardware.avc.decoder"),
                decoder("c2.android.avc.decoder", software = true),
            )

        assertEquals(
            listOf("c2.hardware.avc.decoder", "c2.android.avc.decoder"),
            tracker.filter(decoders).map { it.name },
        )
    }

    @Test
    fun unrelatedErrorsDoNotExcludeADecoder() {
        val tracker = FailedDecoderTracker()

        assertFalse(tracker.excludeFailedDecoder(RuntimeException("network error")))
    }

    @Test
    fun aDecoderErrorAnywhereInTheCauseChainIsExcluded() {
        val tracker = FailedDecoderTracker()
        val failed = decoder("c2.hardware.avc.decoder")
        val software = decoder("c2.android.avc.decoder", software = true)
        val decoderError =
            MediaCodecVideoDecoderException(IllegalStateException("codec"), failed, null)
        val playbackError = RuntimeException("playback", decoderError)

        assertTrue(tracker.excludeFailedDecoder(playbackError))

        assertEquals(
            listOf("c2.android.avc.decoder"),
            tracker.filter(listOf(failed, software)).map { it.name },
        )
    }

    @Test
    fun theSameDecoderIsOnlyExcludedOnce() {
        val tracker = FailedDecoderTracker()
        val failed = decoder("c2.hardware.avc.decoder")
        val decoderError =
            MediaCodecVideoDecoderException(IllegalStateException("codec"), failed, null)

        assertTrue(tracker.excludeFailedDecoder(decoderError))
        assertFalse(tracker.excludeFailedDecoder(decoderError))
    }
}
