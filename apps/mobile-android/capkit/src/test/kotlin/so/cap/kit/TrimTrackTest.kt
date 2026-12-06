package so.cap.kit

import kotlin.math.abs
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class TrimTrackTest {
    private val track = TrimTrack(duration = 40.0, width = 288.0)
    private val whole = EditRange(0.0, 40.0)
    private val start = TrimTouch.Handle(TrimEdge.START)
    private val end = TrimTouch.Handle(TrimEdge.END)
    private val scrub = TrimTouch.Scrub

    private fun touch(
        from: Double,
        at: Double,
        clip: EditRange = whole,
        playhead: Double?,
        on: TrimTrack = track,
    ): TrimTouch =
        on.touch(
            from = from,
            at = at,
            clip = clip,
            earliestStart = 0.0,
            latestEnd = on.duration,
            playhead = playhead,
        )

    @Test
    fun mapsTimeAndPosition() {
        assertTrue(abs(track.pointsPerSecond - 7.2) < 1e-9)
        assertTrue(abs(track.position(time = 12.5) - 90) < 1e-9)
        assertTrue(abs(track.time(position = 90.0) - 12.5) < 1e-9)
        assertEquals(0.0, TrimTrack(duration = 0.0, width = 288.0).time(position = 40.0), 0.0)
    }

    @Test
    fun aHandleTakesTouchesWithinItsReach() {
        assertEquals(end, touch(from = 248.0, at = 238.0, playhead = 19.0))
        assertEquals(scrub, touch(from = 244.0, at = 234.0, playhead = 19.0))
        assertEquals(end, touch(from = 228.0, at = 238.0, playhead = 19.0))
        assertEquals(scrub, touch(from = 224.0, at = 234.0, playhead = 19.0))
        assertEquals(start, touch(from = 40.0, at = 50.0, playhead = 219.0))
        assertEquals(scrub, touch(from = 60.0, at = 70.0, playhead = 219.0))
        assertEquals(end, touch(from = 302.0, at = 292.0, playhead = 19.0))
        assertEquals(start, touch(from = -15.0, at = -5.0, playhead = 219.0))
    }

    @Test
    fun thePlayheadWinsWhenItIsCloser() {
        assertEquals(scrub, touch(from = 268.0, at = 258.0, playhead = 224.0))
        assertEquals(end, touch(from = 268.0, at = 258.0, playhead = 218.0))
        assertEquals(scrub, touch(from = 270.0, at = 260.0, playhead = 252.0))
        assertEquals(scrub, touch(from = 282.0, at = 272.0, playhead = 276.0))
    }

    @Test
    fun aTrimmedClipKeepsTheSameRules() {
        val trimmed = EditRange(12.861, 27.139)
        assertEquals(end, touch(from = 139.0, at = 149.0, clip = trimmed, playhead = 94.6))
        assertEquals(
            end,
            touch(from = 245.1, at = 235.1, clip = EditRange(0.0, 28.759), playhead = 205.07),
        )
        assertEquals(
            start,
            touch(from = 136.6, at = 126.6, clip = EditRange(18.694, 21.583), playhead = 136.6),
        )
    }

    @Test
    fun aTouchThatGoesDownOnAHandleAlwaysTakesIt() {
        assertEquals(end, touch(from = 297.0, at = 287.0, playhead = 286.0))
        assertEquals(
            end,
            touch(from = 199.0, at = 189.0, clip = EditRange(0.0, 27.139), playhead = 193.4),
        )
        assertEquals(start, touch(from = -9.0, at = 1.0, playhead = 2.0))
        val long = TrimTrack(duration = 300.0, width = 288.0)
        assertEquals(
            end,
            touch(
                from = 174.4,
                at = 164.4,
                clip = EditRange(164.167, 172.292),
                playhead = 159.6,
                on = long,
            ),
        )
        assertEquals(scrub, touch(from = 8.0, at = 18.0, playhead = 2.0))
    }

    @Test
    fun aNeighbouringClipKeepsItsOwnTouches() {
        val clip = EditRange(20.0, 30.0)
        fun touch(from: Double, at: Double, earliestStart: Double, latestEnd: Double) =
            track.touch(from, at, clip, earliestStart, latestEnd, playhead = 180.0)
        assertEquals(scrub, touch(from = 90.0, at = 100.0, earliestStart = 20.0, latestEnd = 30.0))
        assertEquals(start, touch(from = 120.0, at = 130.0, earliestStart = 20.0, latestEnd = 30.0))
        assertEquals(start, touch(from = 90.0, at = 100.0, earliestStart = 10.0, latestEnd = 30.0))
        assertEquals(scrub, touch(from = 57.6, at = 67.6, earliestStart = 10.0, latestEnd = 30.0))
        assertEquals(scrub, touch(from = 262.0, at = 252.0, earliestStart = 10.0, latestEnd = 34.0))
        assertEquals(end, touch(from = 240.0, at = 230.0, earliestStart = 10.0, latestEnd = 34.0))
    }

    @Test
    fun aHeldHandleSitsUnderTheFinger() {
        val endTime = track.time(track.edge(TrimEdge.END, forFingerAt = 199.0))
        assertTrue(abs(endTime - 27.139) < 0.001)
        val startTime = track.time(track.edge(TrimEdge.START, forFingerAt = 89.0))
        assertTrue(abs(startTime - 12.861) < 0.001)
    }

    @Test
    fun holdingExpandsTheStripAroundTheHandle() {
        val start = TrimTrack(duration = 300.0, width = 288.0).position(time = 146.111)
        val long = TrimTrack(300.0, 288.0, zoom = TrimTrack.Zoom(time = 146.111, position = start))
        assertTrue(abs(long.position(time = 146.111) - start) < 1e-9)
        assertTrue(abs(long.position(time = 172.292) - start - 125.7) < 0.1)
        assertTrue(abs(long.time(position = start + 4.8) - 147.111) < 1e-6)
    }

    @Test
    fun thePlayheadStaysClearOfTheHandles() {
        val clip = EditRange(12.861, 27.139)
        val low = track.playheadPosition(time = 12.861, clip = clip)
        assertTrue(abs(low - (track.position(time = 12.861) + 2)) < 1e-9)
        val high = track.playheadPosition(time = 27.139, clip = clip)
        assertTrue(abs(high - (track.position(time = 27.139) - 2)) < 1e-9)
        assertTrue(abs(track.playheadPosition(time = 20.0, clip = clip) - 144) < 1e-9)
    }

    @Test
    fun usesTheConstantsMeasuredForIOS() {
        assertEquals(18.0, TrimTrack.HANDLE_WIDTH, 0.0)
        assertEquals(50.0, TrimTrack.GRAB_REACH, 0.0)
        assertEquals(3.6, TrimTrack.FINGER_INSET, 0.0)
        assertEquals(4.0, TrimTrack.PLAYHEAD_WIDTH, 0.0)
        assertEquals(5.0, TrimTrack.ZOOM_FACTOR, 0.0)
        assertEquals(10.0, TrimTrack.DRAG_THRESHOLD, 0.0)
        assertEquals(0.53, TrimTrack.HOLD_DELAY, 0.0)
    }

    @Test
    fun aTrackWithNoLengthOrWidthMapsEverythingToZero() {
        for (duration in listOf(0.0, -4.0, Double.NaN)) {
            val empty = TrimTrack(duration = duration, width = 288.0)
            assertEquals(0.0, empty.duration, 0.0)
            assertEquals(0.0, empty.pointsPerSecond, 0.0)
            assertEquals(0.0, empty.position(time = 12.0), 0.0)
            assertEquals(0.0, empty.time(position = 90.0), 0.0)
        }
        for (width in listOf(0.0, -288.0, Double.NaN)) {
            val flat = TrimTrack(duration = 40.0, width = width)
            assertEquals(0.0, flat.width, 0.0)
            assertEquals(0.0, flat.pointsPerSecond, 0.0)
            assertEquals(0.0, flat.position(time = 12.0), 0.0)
            assertEquals(0.0, flat.time(position = 90.0), 0.0)
        }
        val zoomed = TrimTrack(0.0, 288.0, zoom = TrimTrack.Zoom(time = 3.0, position = 7.0))
        assertEquals(7.0, zoomed.position(time = 12.0), 0.0)
        assertEquals(0.0, zoomed.time(position = 90.0), 0.0)
    }

    @Test
    fun mapsExactlyOnAStripWithAWholeScale() {
        val plain = TrimTrack(duration = 100.0, width = 200.0)
        assertEquals(100.0, plain.duration, 0.0)
        assertEquals(200.0, plain.width, 0.0)
        assertEquals(2.0, plain.pointsPerSecond, 0.0)
        assertEquals(25.0, plain.position(time = 12.5), 0.0)
        assertEquals(12.5, plain.time(position = 25.0), 0.0)
        assertEquals(-6.0, plain.position(time = -3.0), 0.0)
        assertEquals(-3.0, plain.time(position = -6.0), 0.0)
        val zoomed = TrimTrack(100.0, 200.0, zoom = TrimTrack.Zoom(time = 40.0, position = 80.0))
        assertEquals(10.0, zoomed.pointsPerSecond, 0.0)
        assertEquals(80.0, zoomed.position(time = 40.0), 0.0)
        assertEquals(100.0, zoomed.position(time = 42.0), 0.0)
        assertEquals(50.0, zoomed.position(time = 37.0), 0.0)
        assertEquals(42.0, zoomed.time(position = 100.0), 0.0)
        assertEquals(37.0, zoomed.time(position = 50.0), 0.0)
        assertEquals(13.6, plain.edge(TrimEdge.START, forFingerAt = 10.0), 0.0)
        assertEquals(6.4, plain.edge(TrimEdge.END, forFingerAt = 10.0), 0.0)
    }

    @Test
    fun withNoPlayheadAHandleTakesEverythingInItsReach() {
        assertEquals(start, touch(from = 30.0, at = 40.0, playhead = null))
        assertEquals(start, touch(from = 40.0, at = 50.0, playhead = null))
        assertEquals(scrub, touch(from = 40.0, at = Math.nextUp(50.0), playhead = null))
        assertEquals(end, touch(from = 248.0, at = 238.0, playhead = null))
        assertEquals(scrub, touch(from = 248.0, at = Math.nextDown(238.0), playhead = null))
        assertEquals(scrub, touch(from = 134.0, at = 144.0, playhead = null))
        assertEquals(scrub, touch(from = 40.0, at = 30.0, playhead = 30.0))
        assertEquals(scrub, touch(from = 268.0, at = 258.0, playhead = 258.0))
    }

    @Test
    fun aHandleOwnsItsOwnWidthAndTheSpareSlotAtEachEndOfTheVideo() {
        assertEquals(start, touch(from = 0.0, at = 10.0, playhead = 10.0))
        assertEquals(start, touch(from = -18.0, at = -8.0, playhead = -8.0))
        assertEquals(scrub, touch(from = Math.nextDown(-18.0), at = -8.0, playhead = -8.0))
        assertEquals(scrub, touch(from = Math.nextUp(0.0), at = 10.0, playhead = 10.0))
        assertEquals(end, touch(from = 288.0, at = 278.0, playhead = 278.0))
        assertEquals(end, touch(from = 306.0, at = 296.0, playhead = 296.0))
        assertEquals(scrub, touch(from = Math.nextUp(306.0), at = 296.0, playhead = 296.0))
        assertEquals(scrub, touch(from = Math.nextDown(288.0), at = 278.0, playhead = 278.0))
        assertEquals(scrub, touch(from = -40.0, at = -30.0, playhead = null))
        assertEquals(start, touch(from = -40.0, at = -18.0, playhead = null))
        assertEquals(scrub, touch(from = 330.0, at = 320.0, playhead = null))
        assertEquals(end, touch(from = 330.0, at = 306.0, playhead = null))
    }

    @Test
    fun aClipAwayFromTheEndsHasNoSpareSlot() {
        val clip = EditRange(20.0, 30.0)
        fun touch(from: Double, at: Double, earliestStart: Double, latestEnd: Double) =
            track.touch(from, at, clip, earliestStart, latestEnd, playhead = null)
        assertEquals(144.0, track.position(time = 20.0), 0.0)
        assertEquals(216.0, track.position(time = 30.0), 0.0)
        assertEquals(start, touch(from = 126.0, at = 116.0, earliestStart = 20.0, latestEnd = 30.0))
        assertEquals(
            scrub,
            touch(from = Math.nextDown(126.0), at = 116.0, earliestStart = 20.0, latestEnd = 30.0),
        )
        assertEquals(end, touch(from = 234.0, at = 244.0, earliestStart = 20.0, latestEnd = 30.0))
        assertEquals(
            scrub,
            touch(from = Math.nextUp(234.0), at = 244.0, earliestStart = 20.0, latestEnd = 30.0),
        )
        assertEquals(start, touch(from = 72.0, at = 62.0, earliestStart = 10.0, latestEnd = 30.0))
        assertEquals(
            scrub,
            touch(from = Math.nextDown(72.0), at = 62.0, earliestStart = 10.0, latestEnd = 30.0),
        )
        assertEquals(start, touch(from = -18.0, at = -28.0, earliestStart = 0.0, latestEnd = 30.0))
        assertEquals(start, touch(from = -18.0, at = -28.0, earliestStart = -1.0, latestEnd = 30.0))
        assertEquals(
            scrub,
            touch(
                from = -18.0,
                at = -28.0,
                earliestStart = Math.nextUp(0.0),
                latestEnd = 30.0,
            ),
        )
        assertEquals(end, touch(from = 306.0, at = 316.0, earliestStart = 20.0, latestEnd = 40.0))
        assertEquals(end, touch(from = 306.0, at = 316.0, earliestStart = 20.0, latestEnd = 41.0))
        assertEquals(
            scrub,
            touch(
                from = 306.0,
                at = 316.0,
                earliestStart = 20.0,
                latestEnd = Math.nextDown(40.0),
            ),
        )
    }

    @Test
    fun theNearerHandleTakesATouchBothCouldReach() {
        val plain = TrimTrack(duration = 100.0, width = 200.0)
        val clip = EditRange(10.0, 20.0)
        fun touch(at: Double, playhead: Double? = null) =
            plain.touch(30.0, at, clip, earliestStart = 0.0, latestEnd = 100.0, playhead)
        val low = 20.0 - TrimTrack.FINGER_INSET
        val high = 40.0 + TrimTrack.FINGER_INSET
        assertEquals(30.0 - low, high - 30.0, 0.0)
        assertEquals(start, touch(at = 30.0))
        assertEquals(end, touch(at = Math.nextUp(30.0)))
        assertEquals(start, touch(at = 24.0))
        assertEquals(end, touch(at = 36.0))
        assertEquals(end, touch(at = 36.0, playhead = 26.0))
        assertEquals(scrub, touch(at = 36.0, playhead = 34.0))
    }

    @Test
    fun thePlayheadWinsATieWithAHandle() {
        val plain = TrimTrack(duration = 100.0, width = 200.0)
        val clip = EditRange(0.0, 100.0)
        val at = 200.0 + TrimTrack.FINGER_INSET - 32.0
        fun touch(playhead: Double) =
            plain.touch(at - 10.0, at, clip, earliestStart = 0.0, latestEnd = 100.0, playhead)
        assertEquals(32.0, abs(at - (200.0 + TrimTrack.FINGER_INSET)), 0.0)
        assertEquals(32.0, abs(at - (at - 34.0)) - TrimTrack.PLAYHEAD_WIDTH / 2, 0.0)
        assertEquals(scrub, touch(playhead = at - 34.0))
        assertEquals(scrub, touch(playhead = at + 34.0))
        assertEquals(end, touch(playhead = Math.nextDown(at - 34.0)))
        assertEquals(end, touch(playhead = Math.nextUp(at + 34.0)))
        assertEquals(scrub, touch(playhead = at - 1.0))
        assertEquals(scrub, touch(playhead = Double.NaN))
    }

    @Test
    fun thePlayheadCentresInAClipNarrowerThanItself() {
        val plain = TrimTrack(duration = 100.0, width = 200.0)
        assertEquals(21.0, plain.playheadPosition(time = 50.0, clip = EditRange(10.0, 11.0)), 0.0)
        assertEquals(21.0, plain.playheadPosition(time = 0.0, clip = EditRange(10.0, 11.0)), 0.0)
        val exact = EditRange(10.0, 12.0)
        assertEquals(22.0, plain.playheadPosition(time = 10.0, clip = exact), 0.0)
        assertEquals(22.0, plain.playheadPosition(time = 12.0, clip = exact), 0.0)
        assertTrue(plain.playheadPosition(time = Double.NaN, clip = exact).isNaN())
        val wide = EditRange(10.0, 20.0)
        assertEquals(22.0, plain.playheadPosition(time = 0.0, clip = wide), 0.0)
        assertEquals(22.0, plain.playheadPosition(time = 10.5, clip = wide), 0.0)
        assertEquals(30.0, plain.playheadPosition(time = 15.0, clip = wide), 0.0)
        assertEquals(38.0, plain.playheadPosition(time = 19.5, clip = wide), 0.0)
        assertEquals(38.0, plain.playheadPosition(time = 90.0, clip = wide), 0.0)
        assertTrue(plain.playheadPosition(time = Double.NaN, clip = wide).isNaN())
    }
}
