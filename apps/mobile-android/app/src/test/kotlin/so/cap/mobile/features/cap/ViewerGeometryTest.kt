package so.cap.mobile.features.cap

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ViewerGeometryTest {
    private fun page(
        width: Float = 400f,
        height: Float = 860f,
        aspect: Float = 16f / 9f,
        timeline: Float = 56f,
        feedWidth: Float = 0f,
    ) =
        ViewerGeometry(
            width = width,
            height = height,
            top = 40f,
            bottom = 24f,
            aspect = aspect,
            bar = 52f,
            timeline = timeline,
            strip = 64f,
            stripInset = 52f,
            stripPictureWidth = 80f,
            stripPictureHeight = 46f,
            room = 208f,
            smallestStage = 132f,
            feedWidth = feedWidth,
        )

    @Test
    fun aWideVideoFillsThePageFromEdgeToEdge() {
        val page = page()

        assertEquals(400f, page.openPicture().width, 0.01f)
        assertEquals(225f, page.stageHeight, 0.01f)
        assertEquals(92f, page.openPicture().top, 0.01f)
    }

    @Test
    fun aTallVideoLeavesRoomForTheConversation() {
        val page = page(aspect = 9f / 19.5f)

        assertEquals(208f, page.height - page.bottom - page.openHeight, 0.01f)
        assertEquals(page.width / 2f, page.openPicture().center.x, 0.01f)
    }

    @Test
    fun aVeryShortWindowStillShowsAUsableVideo() {
        assertEquals(132f, page(height = 380f).stageHeight, 0.01f)
    }

    @Test
    fun scrollingShrinksTheHeaderToTheStripAndNoFurther() {
        val page = page()

        assertEquals(page.openHeight, page.headerHeight(0f), 0.01f)
        assertEquals(104f, page.headerHeight(1f), 0.01f)
        assertEquals(page.openHeight - 104f, page.range, 0.01f)
    }

    @Test
    fun theStripPictureKeepsTheShapeAndSitsBesideTheBackButton() {
        val wide = page().stripPicture(rightToLeft = false)
        val tall = page(aspect = 0.5f).stripPicture(rightToLeft = false)
        val mirrored = page().stripPicture(rightToLeft = true)

        assertEquals(80f, wide.width, 0.01f)
        assertEquals(72f, wide.center.y, 0.01f)
        assertEquals(23f, tall.width, 0.01f)
        assertEquals(wide.center.x, tall.center.x, 0.01f)
        assertEquals(400f - wide.center.x, mirrored.center.x, 0.01f)
    }

    @Test
    fun aWindowWithRoomPutsTheConversationBesideTheVideo() {
        assertEquals(0f, ViewerGeometry.besideWidth(412f, 915f, 1f), 0.01f)
        assertEquals(0f, ViewerGeometry.besideWidth(600f, 960f, 1f), 0.01f)
        assertTrue(ViewerGeometry.besideWidth(860f, 400f, 1f) > 300f)
        assertEquals(440f, ViewerGeometry.besideWidth(2560f, 1600f, 2f) / 2f, 0.01f)
    }

    @Test
    fun besideTheConversationTheVideoIsCentredAndNeverShrinks() {
        val page = page(width = 1280f, height = 800f, feedWidth = 440f)

        assertTrue(page.isBeside)
        assertFalse(page().isBeside)
        assertEquals(0f, page.range, 0.01f)
        assertEquals(840f, page.openPicture().width, 0.01f)
        assertTrue(page.stageTop > 92f)
        assertTrue(page.stageTop + page.stageHeight + page.timeline <= 776f)
    }
}
