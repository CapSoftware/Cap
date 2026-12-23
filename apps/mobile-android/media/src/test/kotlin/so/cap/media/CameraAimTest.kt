package so.cap.media

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class CameraAimTest {
    private val back = FrameSource(1920, 1080, 90, front = false, realtimeTimestamps = true)
    private val front = FrameSource(1920, 1080, 270, front = true, realtimeTimestamps = true)
    private val sensor = Spot(0, 0, 4000, 3000)

    private fun shown(x: Float, y: Float, source: FrameSource, display: Int = 0) =
        CameraAim.unturned(x, y, source, display, 1080, 1920)

    @Test
    fun theMiddleOfThePictureIsTheMiddleOfTheSensorHoweverThePhoneIsHeld() {
        for (source in listOf(back, front)) {
            for (display in listOf(0, 90, 180, 270)) {
                val (x, y) = shown(.5f, .5f, source, display)
                assertEquals(.5f, x, .001f)
                assertEquals(.5f, y, .001f)
            }
        }
    }

    @Test
    fun theTopOfAnUprightPictureIsTheLeftOfABackCamera() {
        val (x, y) = shown(.5f, .1f, back)
        assertEquals(.1f, x, .001f)
        assertEquals(.5f, y, .001f)
    }

    @Test
    fun theFrontCameraIsAimedAtWhatItsMirrorShows() {
        val left = shown(.1f, .5f, front)
        val right = shown(.9f, .5f, front)
        assertEquals(.5f, left.first, .001f)
        assertEquals(left.second, 1f - right.second, .001f)
        // Turned 270 degrees and not mirrored, the left of the picture would be the top.
        assertEquals(.9f, left.second, .001f)
    }

    @Test
    fun zoomingInAimsInsideTheMiddleOfTheSensor() {
        val crop = CameraAim.crop(sensor, 2f)
        assertEquals(Spot(1000, 750, 3000, 2250), crop)
        val corner = CameraAim.spot(0f, 0f, 1920, 1080, crop)
        assertTrue(corner.left >= crop.left && corner.top >= crop.top)
    }

    @Test
    fun aWidePictureFromATallerSensorIsAimedPastItsTrimmedEdges() {
        val middle = CameraAim.spot(.5f, .5f, 1920, 1080, sensor)
        assertEquals(2000f, (middle.left + middle.right) / 2f, 1f)
        assertEquals(1500f, (middle.top + middle.bottom) / 2f, 1f)
        val top = CameraAim.spot(.5f, 0f, 1920, 1080, sensor)
        assertEquals(375f, (top.top + top.bottom) / 2f, 1f)
    }

    @Test
    fun aPointOnTheEdgeStaysOnTheSensor() {
        val square = Spot(0, 0, 3000, 3000)
        val spot = CameraAim.spot(1f, 1f, 1000, 1000, square)
        assertEquals(3000, spot.right)
        assertEquals(3000, spot.bottom)
    }
}
