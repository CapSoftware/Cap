package so.cap.kit

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class ReframeTest {
    private val phone = StudioTrack(1080, 2400)
    private val landscape = StudioTrack(2400, 1080)
    private val foldable = StudioTrack(1812, 2176)
    private val cameraTrack = StudioTrack(720, 1280)

    private fun project(
        screen: StudioTrack = phone,
        background: BackgroundConfiguration = BackgroundConfiguration(),
        camera: CameraConfiguration = CameraConfiguration(),
    ) =
        StudioProject(
            id = "p",
            title = "t",
            createdAt = 0,
            recording = StudioRecording(10.0, screen, cameraTrack, true),
            background = background,
            camera = camera,
            zoomSegments = listOf(ZoomSegment(1.0, 3.0, 2.0, 0.25, 0.75)),
        )

    private fun frameOf(project: StudioProject): StudioFrame {
        val (width, height) = StudioLayout.exportSize(StudioLayout.baseSize(project), 1920, 1080)
        return StudioLayout.frame(project, StudioSize(width.toDouble(), height.toDouble()))
    }

    private fun StudioRect.overlaps(other: StudioRect): Boolean =
        x < other.right && other.x < right && y < other.bottom && other.y < bottom

    private fun StudioRect.inside(output: StudioSize): Boolean =
        x >= -1e-6 && y >= -1e-6 && right <= output.width + 1e-6 && bottom <= output.height + 1e-6

    private fun assertCentred(frame: StudioFrame) {
        val display = frame.device?.body ?: frame.display
        assertEquals(frame.output.width / 2, display.x + display.width / 2, 1.0)
        assertEquals(frame.output.height / 2, display.y + display.height / 2, 1.0)
    }

    @Test
    fun everyAspectExportsAtItsOwnShapeWithinTheQualityEdges() {
        val source = project()
        assertEquals(
            1080 to 1920,
            StudioLayout.exportSize(
                StudioLayout.baseSize(source.reframed(SocialAspect.VERTICAL)),
                1920,
                1080,
            ),
        )
        assertEquals(
            1080 to 1080,
            StudioLayout.exportSize(
                StudioLayout.baseSize(source.reframed(SocialAspect.SQUARE)),
                1920,
                1080,
            ),
        )
        assertEquals(
            1920 to 1080,
            StudioLayout.exportSize(
                StudioLayout.baseSize(source.reframed(SocialAspect.WIDE)),
                1920,
                1080,
            ),
        )
        assertEquals(
            1280 to 720,
            StudioLayout.exportSize(
                StudioLayout.baseSize(source.reframed(SocialAspect.WIDE)),
                1280,
                720,
            ),
        )
    }

    @Test
    fun theOriginalIsTheProjectItself() {
        val source = project()
        assertSame(source, source.reframed(null))
        assertEquals(AspectRatio.AUTO, source.aspectRatio)
    }

    @Test
    fun aPortraitPhoneGoesWideWithTheContentCentredAndTheCameraBesideIt() {
        val framed =
            project(
                background =
                    BackgroundConfiguration(device = DeviceStyle(frame = true), padding = 8.0)
            )
        for (source in listOf(project(), framed)) {
            val wide = source.reframed(SocialAspect.WIDE)
            assertEquals(AspectRatio.WIDE, wide.aspectRatio)
            assertEquals(source.background.padding, wide.background.padding, 1e-9)
            val frame = frameOf(wide)
            assertCentred(frame)
            assertEquals(source.background.device.frame, frame.device != null)
            val camera = checkNotNull(frame.camera)
            val content = frame.device?.body ?: frame.display
            assertFalse(camera.overlaps(content))
            assertTrue(camera.x > content.right)
            assertTrue(camera.inside(frame.output))
            assertEquals(source.camera.size, wide.camera.size, 1e-9)
        }
        val left =
            project(
                camera =
                    CameraConfiguration(
                        position = CameraPosition(CameraXPosition.LEFT, CameraYPosition.TOP)
                    )
            )
        val frame = frameOf(left.reframed(SocialAspect.WIDE))
        assertTrue(checkNotNull(frame.camera).right < frame.display.x)
        assertEquals(CameraYPosition.TOP, left.reframed(SocialAspect.WIDE).camera.position.y)
        val centred =
            project(
                camera =
                    CameraConfiguration(
                        position = CameraPosition(CameraXPosition.CENTER, CameraYPosition.BOTTOM)
                    )
            )
        assertEquals(CameraXPosition.RIGHT, centred.reframed(SocialAspect.WIDE).camera.position.x)
    }

    @Test
    fun squareFitsTheContentAndPutsASmallerCameraInACorner() {
        for (screen in listOf(phone, landscape, foldable)) {
            val source =
                project(
                    screen,
                    camera =
                        CameraConfiguration(
                            position = CameraPosition(CameraXPosition.CENTER, CameraYPosition.TOP),
                            size = 40.0,
                        ),
                )
            val square = source.reframed(SocialAspect.SQUARE)
            val frame = frameOf(square)
            assertEquals(frame.output.width, frame.output.height, 1e-9)
            assertCentred(frame)
            assertTrue(frame.display.inside(frame.output))
            assertEquals(
                CameraPosition(CameraXPosition.RIGHT, CameraYPosition.TOP),
                square.camera.position,
            )
            assertEquals(Reframe.CORNER_CAMERA_SIZE, square.camera.size, 1e-9)
            val camera = checkNotNull(frame.camera)
            assertTrue(camera.inside(frame.output))
            assertTrue(
                camera.right > frame.output.width * 0.9 && camera.y < frame.output.height * 0.1
            )
        }
        val small = project(camera = CameraConfiguration(size = 10.0)).reframed(SocialAspect.SQUARE)
        assertEquals(10.0, small.camera.size, 1e-9)
        assertEquals(CameraPosition(), small.camera.position)
    }

    @Test
    fun verticalIsNativeForAPhoneAndPutsTheCameraUnderWideContent() {
        val source =
            project(
                camera =
                    CameraConfiguration(
                        position = CameraPosition(CameraXPosition.LEFT, CameraYPosition.TOP),
                        size = 35.0,
                    )
            )
        val vertical = source.reframed(SocialAspect.VERTICAL)
        assertEquals(source.camera, vertical.camera)
        assertEquals(source.background, vertical.background)
        assertCentred(frameOf(vertical))

        for (screen in listOf(landscape, StudioTrack(2176, 1812))) {
            val wide = project(screen).reframed(SocialAspect.VERTICAL)
            assertEquals(
                CameraPosition(CameraXPosition.CENTER, CameraYPosition.BOTTOM),
                wide.camera.position,
            )
            val frame = frameOf(wide)
            assertEquals(1080.0, frame.output.width, 1e-9)
            assertEquals(1920.0, frame.output.height, 1e-9)
            val camera = checkNotNull(frame.camera)
            assertFalse(camera.overlaps(frame.display))
            assertTrue(camera.y > frame.display.bottom)
        }
    }

    @Test
    fun aFoldableInnerScreenGetsTheSameTreatmentAsAPhone() {
        val source = project(foldable)
        val wide = frameOf(source.reframed(SocialAspect.WIDE))
        assertCentred(wide)
        assertFalse(checkNotNull(wide.camera).overlaps(wide.display))
        assertEquals(source.camera.position, source.reframed(SocialAspect.VERTICAL).camera.position)
    }

    @Test
    fun zoomsAndEverythingElseCarryAcross() {
        val source = project()
        for (aspect in SocialAspect.entries) {
            val reframed = source.reframed(aspect)
            assertEquals(source.zoomSegments, reframed.zoomSegments)
            assertEquals(source.clips, reframed.clips)
            assertEquals(source.background.source, reframed.background.source)
            assertEquals(source.camera.shape, reframed.camera.shape)
            assertEquals(source.camera.mirror, reframed.camera.mirror)
        }
    }

    @Test
    fun anOverrideChangesOnlyItsOwnAspect() {
        val source = project()
        val before = SocialAspect.entries.associateWith { frameOf(source.reframed(it)) }
        val shown = source.reframed(SocialAspect.WIDE)
        val moved =
            source.editingReframe(
                SocialAspect.WIDE,
                shown.copy(
                    camera =
                        shown.camera.copy(
                            position = CameraPosition(CameraXPosition.LEFT, CameraYPosition.TOP),
                            size = 20.0,
                        ),
                    background = shown.background.copy(padding = 30.0),
                ),
            )
        assertEquals(source.camera, moved.camera)
        assertEquals(source.background, moved.background)
        assertEquals(AspectRatio.AUTO, moved.aspectRatio)
        assertEquals(
            ReframeOverride(30.0, CameraPosition(CameraXPosition.LEFT, CameraYPosition.TOP), 20.0),
            moved.reframes[SocialAspect.WIDE],
        )
        assertEquals(setOf(SocialAspect.WIDE), moved.reframes.keys)
        assertEquals(before[SocialAspect.VERTICAL], frameOf(moved.reframed(SocialAspect.VERTICAL)))
        assertEquals(before[SocialAspect.SQUARE], frameOf(moved.reframed(SocialAspect.SQUARE)))
        assertEquals(frameOf(source), frameOf(moved))
        val wide = moved.reframed(SocialAspect.WIDE)
        assertEquals(
            CameraPosition(CameraXPosition.LEFT, CameraYPosition.TOP),
            wide.camera.position,
        )
        assertEquals(20.0, wide.camera.size, 1e-9)
        assertEquals(30.0, wide.background.padding, 1e-9)
        assertNotEquals(before[SocialAspect.WIDE], frameOf(wide))
    }

    @Test
    fun sharedEditsMadeWhileReframedReachEveryAspectWithoutPinningThePreset() {
        val source = project()
        val shown = source.reframed(SocialAspect.SQUARE)
        val gradient = Studio.GRADIENT_PRESETS[0]
        val edited =
            source.editingReframe(
                SocialAspect.SQUARE,
                shown.copy(
                    background = shown.background.copy(source = gradient, rounding = 40.0),
                    camera = shown.camera.copy(mirror = true, shape = CameraShape.SOURCE),
                ),
            )
        assertTrue(edited.reframes.isEmpty())
        assertEquals(gradient, edited.background.source)
        assertEquals(40.0, edited.background.rounding, 1e-9)
        assertTrue(edited.camera.mirror)
        assertEquals(source.camera.position, edited.camera.position)
        for (aspect in SocialAspect.entries) {
            assertEquals(gradient, edited.reframed(aspect).background.source)
            assertEquals(CameraShape.SOURCE, edited.reframed(aspect).camera.shape)
        }
        val padded = edited.copy(background = edited.background.copy(padding = 25.0))
        assertEquals(25.0, padded.reframed(SocialAspect.SQUARE).background.padding, 1e-9)
        assertEquals(source, source.editingReframe(null, source))
        val original =
            source.editingReframe(null, source.copy(camera = source.camera.copy(size = 50.0)))
        assertEquals(50.0, original.camera.size, 1e-9)
        assertTrue(original.reframes.isEmpty())
    }

    @Test
    fun overridesSurviveSavingAndOlderProjectsStillLoad() {
        val shown = project().reframed(SocialAspect.VERTICAL)
        val saved =
            project()
                .editingReframe(
                    SocialAspect.VERTICAL,
                    shown.copy(camera = shown.camera.copy(size = 45.0)),
                )
        val json = CapJson.json.encodeToString(saved)
        assertTrue(json.contains("\"reframes\":{\"vertical\":{\"cameraSize\":45.0}}"))
        assertEquals(saved, CapJson.json.decodeFromString<StudioProject>(json))
        val older = json.replace(Regex(",\"reframes\":\\{[^}]*\\}\\}"), "")
        assertFalse(older.contains("reframes"))
        assertTrue(CapJson.json.decodeFromString<StudioProject>(older).reframes.isEmpty())
    }
}
