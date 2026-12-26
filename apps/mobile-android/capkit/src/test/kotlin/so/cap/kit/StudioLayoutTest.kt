package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class StudioLayoutTest {
    private val phone = StudioTrack(1000, 2000)

    private fun project(
        background: BackgroundConfiguration = BackgroundConfiguration(),
        aspectRatio: AspectRatio = AspectRatio.AUTO,
        camera: StudioTrack? = StudioTrack(720, 1280),
    ) =
        StudioProject(
            id = "p",
            title = "t",
            createdAt = 0,
            recording = StudioRecording(10.0, phone, camera, true),
            background = background,
            aspectRatio = aspectRatio,
        )

    @Test
    fun padsEverySideByAShareOfTheLongerSideAsDesktopDoes() {
        val base = StudioLayout.baseSize(project(BackgroundConfiguration(padding = 10.0)))
        assertEquals(StudioSize(1160.0, 2160.0), base)
        val display =
            StudioLayout.display(
                phone,
                BackgroundConfiguration(padding = 10.0),
                AspectRatio.AUTO,
                base,
            )
        assertEquals(StudioRect(80.0, 80.0, 1000.0, 2000.0), display)
    }

    @Test
    fun widensToAFixedAspectRatioAndCentresTheScreen() {
        val background = BackgroundConfiguration(padding = 0.0)
        val base = StudioLayout.baseSize(phone, background, AspectRatio.SQUARE)
        assertEquals(StudioSize(2000.0, 2000.0), base)
        assertEquals(
            StudioRect(500.0, 0.0, 1000.0, 2000.0),
            StudioLayout.display(phone, background, AspectRatio.SQUARE, base),
        )
    }

    @Test
    fun scalesPaddingWithTheOutput() {
        val background = BackgroundConfiguration(padding = 10.0)
        val display =
            StudioLayout.display(phone, background, AspectRatio.AUTO, StudioSize(580.0, 1080.0))
        assertEquals(40.0, display.x, 1e-9)
        assertEquals(40.0, display.y, 1e-9)
        assertEquals(500.0, display.width, 1e-9)
    }

    @Test
    fun exportsWithinTheLongAndShortEdgeWithEncoderFriendlySides() {
        assertEquals(1032 to 1920, StudioLayout.exportSize(StudioSize(1160.0, 2160.0), 1920, 1080))
        assertEquals(1920 to 1080, StudioLayout.exportSize(StudioSize(3840.0, 2160.0), 1920, 1080))
        assertEquals(644 to 482, StudioLayout.exportSize(StudioSize(641.0, 481.0), 1920, 1080))
    }

    @Test
    fun roundsCornersByAShareOfTheShorterSide() {
        val display = StudioRect(0.0, 0.0, 1000.0, 2000.0)
        assertEquals(
            60.0,
            StudioLayout.radius(BackgroundConfiguration(rounding = 12.0), display),
            1e-9,
        )
        assertEquals(
            500.0,
            StudioLayout.radius(BackgroundConfiguration(rounding = 100.0), display),
            1e-9,
        )
        assertEquals(
            0.0,
            StudioLayout.shadow(BackgroundConfiguration(shadow = 0.0), display).opacity,
            0.0,
        )
    }

    @Test
    fun placesTheCameraInItsCornerWithDesktopsPadding() {
        val output = StudioSize(1080.0, 1920.0)
        val rect = StudioLayout.camera(CameraConfiguration(), StudioTrack(720, 1280), output)
        val padding = 50.0 * 1920 / 1080
        val side = 1080 * 0.3 + padding
        assertEquals(StudioRect(1080 - side - padding, 1920 - side - padding, side, side), rect)
        val topLeft =
            StudioLayout.camera(
                CameraConfiguration(
                    position = CameraPosition(CameraXPosition.LEFT, CameraYPosition.TOP),
                    shape = CameraShape.SOURCE,
                ),
                StudioTrack(720, 1280),
                output,
            )
        assertEquals(padding, topLeft.x, 1e-9)
        assertEquals(side * 1280 / 720, topLeft.height, 1e-9)
    }

    @Test
    fun shrinksTheCameraWhileZoomedIn() {
        val output = StudioSize(1080.0, 1920.0)
        val full = StudioLayout.camera(CameraConfiguration(), StudioTrack(720, 1280), output, 0.0)
        val zoomed = StudioLayout.camera(CameraConfiguration(), StudioTrack(720, 1280), output, 1.0)
        val padding = 50.0 * 1920 / 1080
        assertEquals((full.width - padding) * 0.7, zoomed.width - padding, 1e-9)
    }

    @Test
    fun leavesOutAHiddenOrMissingCamera() {
        val frame = StudioLayout.frame(project(camera = null), StudioSize(1160.0, 2160.0))
        assertNull(frame.camera)
        assertEquals(0.0, frame.cameraRadius, 0.0)
    }

    @Test
    fun easesIntoAndOutOfAZoom() {
        val segments = listOf(ZoomSegment(2.0, 6.0, amount = 2.0, x = 0.0, y = 0.0))
        assertEquals(StudioZoom.NONE, StudioLayout.zoom(segments, 1.0))
        assertEquals(1.0, StudioLayout.zoom(segments, 2.0).scale, 1e-9)
        assertEquals(1.5, StudioLayout.zoom(segments, 2.3).scale, 1e-9)
        assertEquals(2.0, StudioLayout.zoom(segments, 4.0).scale, 1e-9)
        assertEquals(1.5, StudioLayout.zoom(segments, 5.7).scale, 1e-9)
    }

    @Test
    fun motionIsStillOutsideAZoomAndWhileItHolds() {
        val segments = listOf(ZoomSegment(2.0, 6.0, amount = 2.0))
        val output = StudioSize(1000.0, 1000.0)
        val display = StudioRect(0.0, 0.0, 1000.0, 1000.0)
        assertEquals(
            StudioMotion.STILL,
            StudioLayout.motion(segments, output, display, 1.0, SHUTTER),
        )
        assertEquals(
            StudioMotion.STILL,
            StudioLayout.motion(segments, output, display, 4.0, SHUTTER),
        )
    }

    @Test
    fun zoomingInPushesPointsAwayFromTheFocusAndZoomingOutPullsThemBack() {
        val segments = listOf(ZoomSegment(2.0, 6.0, amount = 2.0))
        val output = StudioSize(1000.0, 1000.0)
        val display = StudioRect(0.0, 0.0, 1000.0, 1000.0)
        val zoomingIn = StudioLayout.motion(segments, output, display, 2.3, SHUTTER)
        assertEquals(0.0, zoomingIn.scale * 0.5 + zoomingIn.x, 1e-9)
        assertEquals(0.0, zoomingIn.scale * 0.5 + zoomingIn.y, 1e-9)
        assertTrue(zoomingIn.scale > 0)
        val zoomingOut = StudioLayout.motion(segments, output, display, 5.7, SHUTTER)
        assertTrue(zoomingOut.scale < 0)
        val corner = listOf(ZoomSegment(2.0, 6.0, amount = 2.0, x = 0.0, y = 0.0))
        val fromCorner = StudioLayout.motion(corner, output, display, 2.3, SHUTTER)
        assertEquals(0.0, fromCorner.x, 1e-9)
        assertEquals(0.0, fromCorner.y, 1e-9)
        assertTrue(fromCorner.scale > 0)
    }

    @Test
    fun keepsTheZoomWindowInsideTheFrame() {
        val output = StudioSize(1000.0, 1000.0)
        val display = StudioRect(100.0, 100.0, 800.0, 800.0)
        val corner = StudioZoom(2.0, 0.0, 0.0, 1.0)
        assertEquals(0.0, corner.left(output, display), 1e-9)
        assertEquals(0.0, corner.top(output, display), 1e-9)
        val centre = StudioZoom(2.0, 0.5, 0.5, 1.0)
        assertEquals(0.25, centre.left(output, display), 1e-9)
        val far = StudioZoom(4.0, 1.0, 1.0, 1.0)
        assertEquals(0.75, far.left(output, display), 1e-9)
    }

    private companion object {
        const val SHUTTER = 1.0 / 30
    }

    @Test
    fun captionsRestAboveACameraThatIsInTheirWayUntilSomeoneMovesThem() {
        val portrait = StudioSize(1080.0, 1920.0)
        val project =
            StudioProject(
                id = "captions",
                title = "Captions",
                createdAt = 0,
                recording =
                    StudioRecording(
                        10.0,
                        StudioTrack(1080, 1920),
                        StudioTrack(720, 1280),
                        microphone = true,
                    ),
                clips = listOf(EditRange(0.0, 10.0)),
            )
        fun lift(project: StudioProject, output: StudioSize = portrait) =
            StudioLayout.captionLift(project, output)
        val corner = project.copy(camera = project.camera.copy(place = CameraPlace(1.0, 1.0)))
        val top = StudioLayout.camera(corner.camera, project.recording.camera!!, portrait).y
        assertTrue(portrait.height * (1 - lift(corner)) < top)
        assertEquals(
            CaptionSettings.DEFAULT_LIFT,
            lift(corner.copy(camera = corner.camera.copy(hide = true))),
            0.0,
        )
        assertEquals(
            CaptionSettings.DEFAULT_LIFT,
            lift(corner.copy(camera = corner.camera.copy(place = CameraPlace(1.0, 0.0)))),
            0.0,
        )
        assertEquals(
            CaptionSettings.DEFAULT_LIFT,
            lift(corner.copy(camera = corner.camera.copy(size = 20.0)), StudioSize(1920.0, 1080.0)),
            0.0,
        )
        assertEquals(0.3, lift(corner.copy(captions = CaptionSettings(lift = 0.3))), 0.0)
    }
}
