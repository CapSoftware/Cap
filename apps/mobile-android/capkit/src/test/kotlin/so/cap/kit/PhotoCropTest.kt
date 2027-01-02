package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PhotoCropTest {
    private val landscape = PhotoCrop(1600, 1000)

    @Test
    fun aNewCropIsTheLargestSquareInTheMiddle() {
        assertEquals(CropSquare(300, 0, 1000), landscape.square)
    }

    @Test
    fun draggingMovesThePhotoWithTheFingerAndStopsAtItsEdges() {
        val dragged = landscape.moved(100.0, 0.0, 1.0, 0.0, 0.0, frame = 500.0)
        assertEquals(CropSquare(100, 0, 1000), dragged.square)
        assertEquals(
            CropSquare(0, 0, 1000),
            dragged.moved(900.0, 900.0, 1.0, 0.0, 0.0, frame = 500.0).square,
        )
    }

    @Test
    fun pinchingKeepsThePointUnderTheFingersStill() {
        val focus = 120.0
        val frame = 500.0
        val before = landscape.centerX + focus * landscape.side / frame
        val zoomed = landscape.moved(0.0, 0.0, 2.0, focus, 0.0, frame)
        assertEquals(before, zoomed.centerX + focus * zoomed.side / frame, 0.001)
        assertEquals(500, zoomed.square.side)
    }

    @Test
    fun zoomStopsBeforeThePhotoFallsApart() {
        val closest = landscape.moved(0.0, 0.0, 100.0, 0.0, 0.0, 500.0)
        assertEquals(6.0, closest.zoom, 0.0)
        assertEquals(1.0, closest.moved(0.0, 0.0, 0.001, 0.0, 0.0, 500.0).zoom, 0.0)
        assertEquals(1.0, PhotoCrop(100, 90).moved(0.0, 0.0, 4.0, 0.0, 0.0, 500.0).zoom, 0.0)
    }

    @Test
    fun turningKeepsTheSamePartOfThePhoto() {
        val left = landscape.moved(500.0, 0.0, 2.0, 0.0, 0.0, 500.0)
        val turned = left.turned()
        assertEquals(1000 to 1600, turned.width to turned.height)
        assertEquals(left.square.side, turned.square.side)
        assertEquals(left.centerX, turned.centerY, 0.001)
        assertEquals(1000 - left.centerY, turned.centerX, 0.001)
        assertEquals(left, turned.turned().turned().turned())
    }

    @Test
    fun theSquareNeverLeavesThePhoto() {
        val odd = PhotoCrop(333, 777, zoom = 1.37).moved(-999.0, -999.0, 1.0, 0.0, 0.0, 311.0)
        val square = odd.square
        assertTrue(square.left >= 0 && square.top >= 0)
        assertTrue(square.left + square.side <= 333 && square.top + square.side <= 777)
    }
}
