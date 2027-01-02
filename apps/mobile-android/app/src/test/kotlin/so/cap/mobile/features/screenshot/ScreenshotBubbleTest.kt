package so.cap.mobile.features.screenshot

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ScreenshotBubbleTest {
    private val stage = Size(400f, 700f)

    private fun place(mark: Rect, picture: Rect, shot: Rect = picture) =
        bubblePlace(mark, picture, shot, stage, 104f, 48f, 8f)

    private fun BubblePlace.box() = Rect(at, if (upright) Size(48f, 104f) else Size(104f, 48f))

    @Test
    fun itStandsBesideATallPictureOnTheSideOfTheMark() {
        val picture = Rect(62f, 10f, 338f, 690f)

        val left = place(Rect(80f, 300f, 120f, 340f), picture)
        assertTrue(left.upright)
        assertTrue(left.box().right <= picture.left)
        assertEquals(320f, left.box().center.y, 0.5f)
        assertTrue(place(Rect(280f, 300f, 320f, 340f), picture).box().left >= picture.right)
    }

    @Test
    fun itLiesAboveOrBelowAWidePicture() {
        val picture = Rect(8f, 200f, 392f, 420f)

        val below = place(Rect(200f, 380f, 240f, 410f), picture)
        assertFalse(below.upright)
        assertTrue(below.box().top >= picture.bottom)
        assertTrue(place(Rect(200f, 210f, 240f, 230f), picture).box().bottom <= picture.top)
    }

    @Test
    fun aFramedPictureThatFillsTheStageHasItOnTheBackdrop() {
        val picture = Rect(40f, 10f, 360f, 690f)
        val shot = Rect(80f, 60f, 320f, 640f)

        val box = place(Rect(100f, 300f, 140f, 340f), picture, shot).box()

        assertTrue(box.right <= shot.left)
        assertTrue(box.left >= 0f)
    }

    @Test
    fun onAPictureThatFillsTheStageItKeepsClearOfTheMarkAndOnTheStage() {
        val picture = Rect(0f, 0f, 400f, 5000f)
        for (y in listOf(0f, 200f, 640f)) {
            val mark = Rect(380f, y, 400f, y + 40f)
            val box = place(mark, picture).box()
            assertFalse(box.overlaps(mark))
            assertTrue(Rect(Offset.Zero, stage).contains(box.topLeft))
            assertTrue(Rect(Offset.Zero, stage).contains(box.bottomRight))
        }
    }
}
