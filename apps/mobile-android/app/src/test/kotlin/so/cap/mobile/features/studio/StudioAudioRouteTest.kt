package so.cap.mobile.features.studio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import so.cap.kit.EditRange

class StudioAudioRouteTest {
    @Test
    fun uneditedRecordingAndAlignedPrefixKeepPacketCopy() {
        assertNull(studioAudioFrames(listOf(EditRange(0.0, 4.0045)), 4.0045, false))
        assertNull(studioAudioFrames(listOf(EditRange(0.0, 1.280)), 4.0045, false))
    }

    @Test
    fun onlyAnExactNaturalEndThatOutrunsItsLastPacketGetsRounding() {
        val duration = 4.010667
        val tail = checkNotNull(StudioNaturalEnd.of(duration, duration))
        assertEquals(192512L, tail.sourceEnd)
        assertEquals(192512L, tail.packetEnd)
        assertEquals(192528L, tail.timelineEnd)
        assertNull(StudioNaturalEnd.of(4.010666, duration))
        assertNull(StudioNaturalEnd.of(4.010, duration))
        assertNull(StudioNaturalEnd.of(4.010499, 4.010499))
        assertNull(StudioNaturalEnd.of(4.010678, 4.010678))
        assertNull(StudioNaturalEnd.of(4.0045, 4.0045))
        assertNull(studioAudioFrames(listOf(EditRange(0.0, duration)), duration, false))
        assertEquals(192528L, studioAudioFrames(listOf(EditRange(0.0, 4.010666)), duration, false))
        assertEquals(
            176736L,
            studioAudioFrames(listOf(EditRange(0.329, duration)), duration, false),
        )
        assertEquals(
            176736L,
            studioAudioFrames(
                listOf(EditRange(0.0, 1.0), EditRange(1.329, duration)),
                duration,
                true,
            ),
        )
    }

    @Test
    fun aPartialEndOrLateStartUsesTheExactSampleWindow() {
        assertEquals(61872L, studioAudioFrames(listOf(EditRange(0.0, 1.289)), 4.0045, false))
        assertEquals(46080L, studioAudioFrames(listOf(EditRange(0.329, 1.289)), 4.0045, false))
        assertEquals(61440L, studioAudioFrames(listOf(EditRange(0.640, 1.920)), 4.0045, false))
        assertEquals(61440L, studioAudioFrames(listOf(EditRange(0.0, 1.280)), 4.0045, true))
    }

    @Test
    fun cutsRoundIndividuallyAgainstTheVideoClock() {
        assertEquals(
            106368L,
            studioAudioFrames(
                listOf(EditRange(0.329, 1.289), EditRange(1.931, 3.187)),
                4.0045,
                false,
            ),
        )
        assertEquals(
            9600L,
            studioAudioFrames(
                listOf(EditRange(0.0104, 0.1104), EditRange(0.5206, 0.6206)),
                1.0,
                false,
            ),
        )
    }
}
