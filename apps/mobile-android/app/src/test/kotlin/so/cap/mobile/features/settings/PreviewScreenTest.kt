package so.cap.mobile.features.settings

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.media.ScreenSize
import so.cap.mobile.app.StoredPicture

class PreviewScreenTest {
    private val phone = ScreenSize(1080, 2400)
    private val tablet = ScreenSize(2560, 1600)

    private fun picture(width: Int, height: Int) = StoredPicture(File("a.png"), width, height)

    private fun assertLies(width: Int, height: Int, screen: ScreenSize) {
        assertEquals(width to height, screen.width to screen.height)
    }

    @Test
    fun theDeviceLiesTheWayItsPictureDoes() {
        assertLies(1080, 2400, phone.turnedLike(picture(720, 1600)))
        assertLies(2400, 1080, phone.turnedLike(picture(1600, 720)))
        assertLies(1600, 2560, tablet.turnedLike(picture(800, 1280)))
        assertLies(1080, 2400, phone.turnedLike(picture(1080, 30_000)))
    }

    @Test
    fun withoutAPictureTheDeviceStandsAsItIsHeld() {
        assertLies(1080, 2400, phone.turnedLike(null))
        assertLies(2560, 1600, tablet.turnedLike(null))
    }
}
