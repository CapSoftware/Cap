package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PlaybackTest {
    @Test
    fun aTapOnTheSpeedStepsUpAndWrapsRound() {
        assertEquals(1.2f, PlaybackSpeeds.next(1f))
        assertEquals(2f, PlaybackSpeeds.next(1.75f))
        assertEquals(0.5f, PlaybackSpeeds.next(2f))
    }

    @Test
    fun holdingAlwaysGoesFasterThanTheChosenSpeed() {
        for (speed in CapViewer.PLAYBACK_SPEEDS) {
            assertTrue(PlaybackSpeeds.whileHeld(speed) > speed)
        }
    }

    @Test
    fun quickSkipsOnOneSideAddUp() {
        val taps = SkipTaps()
        assertEquals(10.0, taps.tap(forward = true, now = 0), 0.0)
        assertEquals(10.0, taps.tap(forward = true, now = 400), 0.0)
        assertEquals(20, taps.total)
        assertEquals(-10.0, taps.tap(forward = false, now = 600), 0.0)
        assertEquals(10, taps.total)
    }

    @Test
    fun aLateSkipStartsAgain() {
        val taps = SkipTaps(windowMillis = 700)
        taps.tap(forward = true, now = 0)
        assertTrue(taps.isActive(700))
        assertFalse(taps.isActive(701))
        taps.tap(forward = true, now = 701)
        assertEquals(10, taps.total)
    }

    @Test
    fun oneSeekRunsAtATimeAndOnlyTheNewestTargetWaits() {
        val queue = SeekQueue()
        assertEquals(1.0, queue.request(1.0))
        assertNull(queue.request(2.0))
        assertNull(queue.request(3.0))
        assertEquals(3.0, queue.landed())
        assertNull(queue.request(4.0))
        assertEquals(4.0, queue.landed())
        assertNull(queue.landed())
        assertEquals(5.0, queue.request(5.0))
    }

    @Test
    fun clearingTheQueueForgetsTheWaitingTarget() {
        val queue = SeekQueue()
        queue.request(1.0)
        queue.request(2.0)
        queue.clear()
        assertNull(queue.landed())
        assertEquals(3.0, queue.request(3.0))
    }

    @Test
    fun aDragAcrossAShortVideoCoversAllOfIt() {
        assertEquals(12.0, Scrub.target(0.0, 400f, 400f, 12.0), 0.0)
        assertEquals(6.0, Scrub.target(0.0, 200f, 400f, 12.0), 0.0)
        assertEquals(0.0, Scrub.target(3.0, -400f, 400f, 12.0), 0.0)
    }

    @Test
    fun aDragAcrossALongVideoIsFinerButStillGrows() {
        val hour = Scrub.span(3600.0)
        val minute = Scrub.span(60.0)
        assertEquals(60.0, minute, 0.0)
        assertTrue(hour in 600.0..1200.0)
        assertTrue(Scrub.span(600.0) in minute..hour)
    }

    @Test
    fun aMarkerLiftsAsThePlayheadComesNear() {
        assertEquals(1f, Scrub.lift(0f, 40f))
        assertEquals(0f, Scrub.lift(40f, 40f))
        assertEquals(0f, Scrub.lift(-90f, 40f))
        assertEquals(0.5f, Scrub.lift(20f, 40f), 0.001f)
    }

    @Test
    fun aVideoResumesOnlyWhenThereIsSomethingLeftToWatch() {
        assertNull(ResumePoint.of(3.0, 180.0))
        assertEquals(60.0, ResumePoint.of(60.0, 180.0))
        assertNull(ResumePoint.of(174.0, 180.0))
        assertNull(ResumePoint.of(8.0, 12.0))
        assertEquals(60.0, ResumePoint.of(60.0, null))
        assertNull(ResumePoint.of(Double.NaN, 180.0))
    }

    private val phone = PictureFrame(400f, 800f, 16f / 9f)

    @Test
    fun theFrameKnowsThePictureAndItsFill() {
        assertEquals(400f, phone.pictureWidth)
        assertEquals(225f, phone.pictureHeight)
        assertEquals(800f / 225f, phone.fill, 0.001f)
        assertEquals(1f, PictureFrame(400f, 225f, 16f / 9f).fill, 0.01f)
    }

    @Test
    fun aSmallPinchSpringsBackAndOneNearFillSnapsToIt() {
        assertEquals(PictureZoom(), PictureZoom(1.05f).settled(phone))
        assertEquals(PictureZoom(), PictureZoom(0.9f).settled(phone))
        assertEquals(phone.fill, PictureZoom(3.4f).settled(phone).scale)
        assertEquals(2f, PictureZoom(2f).settled(phone).scale)
    }

    @Test
    fun aZoomedPictureNeverLeavesItsWindow() {
        val zoom = PictureZoom(2f, 10_000f, 10_000f).within(phone)
        assertEquals(200f, zoom.x)
        assertEquals(0f, zoom.y)
    }

    @Test
    fun thePointBetweenTheFingersStaysUnderThem() {
        val frame = PictureFrame(400f, 400f, 1f)
        val zoom = PictureZoom().pinched(2f, 100f, 50f, 0f, 0f, frame)
        assertEquals(-100f, zoom.x)
        assertEquals(-50f, zoom.y)
    }

    private val page = PictureFrame(400f, 800f, 0.1f, isPage = true)

    @Test
    fun aPageFillsTheWidthAndStopsAtItsTopAndItsEnd() {
        assertEquals(400f, page.pictureWidth)
        assertEquals(4000f, page.pictureHeight)
        assertEquals(0f, PictureZoom(1f, 0f, 90f).within(page).y)
        assertEquals(-3200f, PictureZoom(1f, 0f, -9_000f).within(page).y)
    }

    @Test
    fun aPageStartsUnderTheBarAndStillReachesItsEnd() {
        val under = page.copy(inset = 100f)
        assertEquals(100f, under.anchor)
        assertEquals(0f, PictureZoom(1f, 0f, 90f).within(under).y)
        assertEquals(-3300f, PictureZoom(1f, 0f, -9_000f).within(under).y)
        assertEquals(0f, phone.copy(inset = 100f).spare(1f))
    }

    @Test
    fun aPageKeepsItsPlaceWhenItIsMadeSmallAgain() {
        assertEquals(PictureZoom(y = -500f), PictureZoom(2f, 40f, -1_000f).whole(page))
        assertEquals(-3200f, PictureZoom(1.02f, 0f, -3_280f).settled(page).y, 0.01f)
        assertEquals(PictureZoom(), PictureZoom(2f, 40f, 40f).whole(phone))
    }

    @Test
    fun onlyAPictureThinnerThanAPhoneIsAPage() {
        assertEquals(true, PictureFrame.isPage(1080f / 7874f))
        assertEquals(false, PictureFrame.isPage(1080f / 2520f))
    }
}
