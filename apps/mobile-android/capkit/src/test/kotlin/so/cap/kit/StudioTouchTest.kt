package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class StudioTouchTest {
    private val track = StudioTrack(720, 1280)
    private val output = StudioSize(1080.0, 1920.0)

    private fun rect(camera: CameraConfiguration) = StudioLayout.camera(camera, track, output)

    @Test
    fun aPlacedCameraLandsWhereItWasDropped() {
        val camera = CameraConfiguration()
        val from = rect(camera)
        val place = StudioTouch.cameraPlace(camera, track, output, -300.0, -700.0)
        val rect = rect(camera.copy(place = place))
        assertEquals(from.x - 300, rect.x, 1e-6)
        assertEquals(from.y - 700, rect.y, 1e-6)
    }

    @Test
    fun aCameraDraggedPastTheEdgeStopsAtTheMargin() {
        val camera = CameraConfiguration()
        val place = StudioTouch.cameraPlace(camera, track, output, -5000.0, 9000.0)
        assertEquals(CameraPlace(0.0, 1.0), place)
        assertEquals(
            rect(
                camera.copy(position = CameraPosition(CameraXPosition.LEFT, CameraYPosition.BOTTOM))
            ),
            rect(camera.copy(place = place)),
        )
    }

    @Test
    fun theSixOldPositionsKeepTheirPixels() {
        for (x in CameraXPosition.entries) for (y in CameraYPosition.entries) {
            val camera = CameraConfiguration(position = CameraPosition(x, y))
            assertEquals(rect(camera), rect(camera.copy(place = camera.spot)))
        }
    }

    @Test
    fun aCameraNearTheMiddleOrAnEdgeIsCaughtThere() {
        assertEquals(CameraPlace(0.5, 1.0), StudioTouch.caught(CameraPlace(0.48, 0.98)))
        assertEquals(CameraPlace(0.3, 0.7), StudioTouch.caught(CameraPlace(0.3, 0.7)))
    }

    @Test
    fun pinchingOutUntilThePaddingIsGoneStopsAtZero() {
        assertEquals(0.0, StudioTouch.padding(8.0, 2.0), 0.0)
    }

    @Test
    fun pinchingScalesTheRecordingWithTheFingers() {
        val screen = StudioTrack(1080, 2340)
        fun share(padding: Double): Double {
            val background = BackgroundConfiguration(padding = padding)
            val base = StudioLayout.baseSize(screen, background, AspectRatio.AUTO)
            return screen.height / base.height
        }
        val next = StudioTouch.padding(8.0, 0.9)
        assertEquals(0.9, share(next) / share(8.0), 1e-9)
        assertEquals(8.0, StudioTouch.padding(next, 1 / 0.9), 1e-9)
    }

    @Test
    fun captionsStayInsideThePictureAndCatchTheirUsualPlace() {
        assertEquals(CaptionSettings.MIN_LIFT, StudioTouch.lift(0.1, 1.0), 0.0)
        assertEquals(CaptionSettings.MAX_LIFT, StudioTouch.lift(0.1, -1.0), 0.0)
        assertEquals(CaptionSettings.DEFAULT_LIFT, StudioTouch.lift(0.3, 0.195), 0.0)
        assertEquals(CaptionSettings.DEFAULT_LIFT, StudioTouch.lift(0.6, 0.195, 0.4), 0.0)
        assertEquals(0.12, StudioTouch.lift(0.3, 0.18, 0.4), 1e-9)
        assertEquals(0.4, StudioTouch.lift(0.1, -0.3), 1e-9)
    }

    @Test
    fun aLookKeepsTheCleanStatusBarAndIsRecognisedAgain() {
        val mine =
            BackgroundConfiguration(
                padding = 31.0,
                device = DeviceStyle(cleanStatusBar = true, punchHole = false),
            )
        assertNull(StudioLook.of(mine))
        for (look in StudioLook.entries) {
            val next = look.on(mine)
            assertTrue(next.device.cleanStatusBar)
            assertEquals(false, next.device.punchHole)
            assertEquals(look, StudioLook.of(next))
        }
        assertEquals(StudioLook.SKY, StudioLook.of(BackgroundConfiguration()))
    }

    @Test
    fun aFreelyPlacedCameraMovesOnlyTheShapeItWasMovedIn() {
        val project =
            StudioProject(
                id = "p",
                title = "",
                createdAt = 0,
                recording = StudioRecording(10.0, StudioTrack(1080, 2340), track),
            )
        val wide = project.reframed(SocialAspect.WIDE)
        val place = CameraPlace(0.2, 0.3)
        val edited =
            project.editingReframe(
                SocialAspect.WIDE,
                wide.copy(camera = wide.camera.copy(place = place)),
            )
        assertEquals(place, edited.reframed(SocialAspect.WIDE).camera.spot)
        assertEquals(project.camera, edited.camera)
        assertEquals(project.camera.spot, edited.reframed(SocialAspect.VERTICAL).camera.spot)
    }

    @Test
    fun aFreePlaceCarriesOverToTheOtherShapes() {
        val place = CameraPlace(0.1, 0.4)
        val project =
            StudioProject(
                id = "p",
                title = "",
                createdAt = 0,
                recording = StudioRecording(10.0, StudioTrack(1080, 2340), track),
                camera = CameraConfiguration(place = place),
            )
        for (aspect in SocialAspect.entries) {
            assertEquals(place, project.reframed(aspect).camera.spot)
        }
    }
}
