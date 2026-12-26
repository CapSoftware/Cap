package so.cap.kit

import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class DeviceFrameTest {
    private val phone = StudioTrack(1000, 2000)
    private val framed = BackgroundConfiguration(padding = 0.0, device = DeviceStyle(frame = true))

    private fun assertRect(expected: StudioRect, actual: StudioRect?) {
        val rect = checkNotNull(actual)
        assertEquals(expected.x, rect.x, 1e-6)
        assertEquals(expected.y, rect.y, 1e-6)
        assertEquals(expected.width, rect.width, 1e-6)
        assertEquals(expected.height, rect.height, 1e-6)
    }

    private fun project(background: BackgroundConfiguration, aspectRatio: AspectRatio) =
        StudioProject(
            id = "p",
            title = "t",
            createdAt = 0,
            recording = StudioRecording(10.0, phone, StudioTrack(720, 1280), true),
            background = background,
            aspectRatio = aspectRatio,
        )

    @Test
    fun framingAddsAnEvenBezelThatKeepsTheScreensAspect() {
        assertEquals(StudioSize(1080.0, 2080.0), DeviceFrames.framed(phone))
        assertEquals(
            StudioSize(1080.0, 2080.0),
            StudioLayout.baseSize(phone, framed, AspectRatio.AUTO),
        )
        val output = StudioSize(1080.0, 2080.0)
        val screen = StudioLayout.display(phone, framed, AspectRatio.AUTO, output)
        assertRect(StudioRect(40.0, 40.0, 1000.0, 2000.0), screen)
        val device = DeviceFrames.geometry(screen, 120.0)
        assertRect(StudioRect(0.0, 0.0, 1080.0, 2080.0), device.body)
        assertEquals(160.0, device.bodyRadius, 1e-6)
        assertEquals(120.0, device.screenRadius, 1e-6)
    }

    @Test
    fun theFrameScalesWithTheOutputPaddingAndAspectRatio() {
        val half = StudioLayout.display(phone, framed, AspectRatio.AUTO, StudioSize(540.0, 1040.0))
        assertRect(StudioRect(20.0, 20.0, 500.0, 1000.0), half)
        assertRect(StudioRect(0.0, 0.0, 540.0, 1040.0), DeviceFrames.geometry(half, 0.0).body)

        val square = StudioLayout.baseSize(phone, framed, AspectRatio.SQUARE)
        assertEquals(StudioSize(2080.0, 2080.0), square)
        assertRect(
            StudioRect(540.0, 40.0, 1000.0, 2000.0),
            StudioLayout.display(phone, framed, AspectRatio.SQUARE, square),
        )

        val padded = framed.copy(padding = 10.0)
        val base = StudioLayout.baseSize(phone, padded, AspectRatio.AUTO)
        assertEquals(1080.0 + 2 * 83.2, base.width, 1e-6)
        assertEquals(2080.0 + 2 * 83.2, base.height, 1e-6)
        assertRect(
            StudioRect(123.2, 123.2, 1000.0, 2000.0),
            StudioLayout.display(phone, padded, AspectRatio.AUTO, base),
        )
    }

    @Test
    fun aFramedStudioFrameCastsItsShadowFromTheBodyAndKeepsTheCameraWhereItWas() {
        val background = framed.copy(shadow = 100.0)
        val plain = background.copy(device = DeviceStyle())
        val output = StudioSize(2080.0, 2080.0)
        val frame = StudioLayout.frame(project(background, AspectRatio.SQUARE), output)
        val device = checkNotNull(frame.device)
        assertRect(StudioRect(500.0, 0.0, 1080.0, 2080.0), device.body)
        assertEquals(0.12 * 1080.0, frame.shadow.blur, 1e-6)
        assertNull(StudioLayout.frame(project(plain, AspectRatio.SQUARE), output).device)
        assertEquals(
            StudioLayout.frame(project(plain, AspectRatio.SQUARE), output).camera,
            frame.camera,
        )
    }

    @Test
    fun aPunchHoleSitsOnTheRealCutoutOrCentredInTheStatusBar() {
        val screen = StudioRect(40.0, 40.0, 1000.0, 2000.0)
        val centred = DeviceFrames.punchHole(screen, null)
        assertEquals(540.0, centred.x, 1e-6)
        assertEquals(40.0 + 18.0 * 2.2, centred.y, 1e-6)
        assertEquals(18.0, centred.radius, 1e-6)

        val bar = StatusBarGeometry(StudioRect(40.0, 40.0, 1000.0, 60.0), emptyList())
        assertEquals(70.0, DeviceFrames.punchHole(screen, bar).y, 1e-6)

        val cutout = bar.copy(cutouts = listOf(StudioRect(140.0, 50.0, 40.0, 40.0)))
        assertEquals(StudioCircle(160.0, 70.0, 20.0), DeviceFrames.punchHole(screen, cutout))

        val notch = bar.copy(cutouts = listOf(StudioRect(300.0, 40.0, 400.0, 50.0)))
        assertEquals(540.0, DeviceFrames.punchHole(screen, notch).x, 1e-6)

        val turned = DeviceFrames.punchHole(StudioRect(0.0, 0.0, 2000.0, 1000.0), null)
        assertEquals(39.6, turned.x, 1e-6)
        assertEquals(500.0, turned.y, 1e-6)
        assertEquals(18.0, turned.radius, 1e-6)
    }

    @Test
    fun theStatusBarPutsTheTimeLeftAndIconsRightOnAPlainScreen() {
        val geometry =
            checkNotNull(StatusBars.geometry(ScreenInsets(1080, 2400, 72), StudioTrack(1080, 2400)))
        assertRect(StudioRect(0.0, 0.0, 1080.0, 72.0), geometry.bar)
        val layout = StatusBars.layout(geometry)
        assertRect(StudioRect(48.6, 18.0, 93.6, 36.0), layout.time)
        assertRect(StudioRect(1009.8, 18.0, 21.6, 36.0), layout.battery)
        assertRect(StudioRect(955.8, 18.0, 36.0, 36.0), layout.signal)
    }

    @Test
    fun aScreenWithItsSidesCutOffKeepsWhatIsLeftOfItsCutouts() {
        val turned =
            ScreenInsets(
                2424,
                1080,
                60,
                listOf(InsetRect(20, 500, 90, 580), InsetRect(100, 0, 400, 70)),
            )
        val kept = turned.between(142, 2424)
        assertEquals(ScreenInsets(2282, 1080, 60, listOf(InsetRect(0, 0, 258, 70))), kept)
        assertEquals(turned, turned.between(0, 2424))
    }

    @Test
    fun theStatusBarScalesWithSmallerAndLargerScreens() {
        for ((insets, track) in
            listOf(
                ScreenInsets(720, 1600, 48) to StudioTrack(720, 1600),
                ScreenInsets(1440, 3120, 145) to StudioTrack(1080, 2340),
                ScreenInsets(1080, 2400, 72) to StudioTrack(540, 1200),
            )) {
            val layout = StatusBars.layout(checkNotNull(StatusBars.geometry(insets, track)))
            val bar = layout.bar
            assertEquals(insets.statusBar * track.width.toDouble() / insets.width, bar.height, 1e-6)
            val time = checkNotNull(layout.time)
            assertEquals(bar.height / 2, time.height, 1e-6)
            assertEquals(bar.y + bar.height / 2, time.y + time.height / 2, 1e-6)
            assertTrue(checkNotNull(layout.battery).right <= bar.right - 0.6 * bar.height)
        }
    }

    @Test
    fun theStatusBarKeepsClearOfPunchHolesOnEitherSide() {
        fun layout(vararg cutouts: InsetRect) =
            StatusBars.layout(
                checkNotNull(
                    StatusBars.geometry(
                        ScreenInsets(1080, 2400, 72, cutouts.toList()),
                        StudioTrack(1080, 2400),
                    )
                )
            )
        val centre = layout(InsetRect(510, 20, 570, 80))
        assertTrue(checkNotNull(centre.time).right < 510)
        assertTrue(checkNotNull(centre.signal).x > 570)

        val left = layout(InsetRect(60, 18, 116, 74))
        assertEquals(137.6, checkNotNull(left.time).x, 1e-6)

        val right = layout(InsetRect(964, 18, 1020, 74))
        assertEquals(942.4, checkNotNull(right.battery).right, 1e-6)
        assertEquals(48.6, checkNotNull(right.time).x, 1e-6)
    }

    @Test
    fun theStatusBarUsesTheEarsBesideANotchAndDrawsNothingThatWouldNotFit() {
        val notch =
            StatusBars.layout(
                checkNotNull(
                    StatusBars.geometry(
                        ScreenInsets(1080, 2400, 90, listOf(InsetRect(300, 0, 780, 90))),
                        StudioTrack(1080, 2400),
                    )
                )
            )
        assertTrue(checkNotNull(notch.time).right <= 300)
        assertTrue(checkNotNull(notch.signal).x >= 780)

        val wide =
            StatusBars.layout(
                checkNotNull(
                    StatusBars.geometry(
                        ScreenInsets(1080, 2400, 72, listOf(InsetRect(100, 0, 980, 72))),
                        StudioTrack(1080, 2400),
                    )
                )
            )
        assertNull(wide.time)
        assertNull(wide.signal)
        assertNull(wide.battery)
    }

    @Test
    fun aLandscapeCaptureInAPortraitRecordingIsLetterboxedAndIgnoresSideCutouts() {
        val geometry =
            checkNotNull(
                StatusBars.geometry(
                    ScreenInsets(2400, 1080, 72, listOf(InsetRect(0, 500, 80, 580))),
                    StudioTrack(1080, 1920),
                )
            )
        assertRect(StudioRect(0.0, 717.0, 1080.0, 32.4), geometry.bar)
        assertTrue(geometry.cutouts.isEmpty())
        assertNull(StatusBars.geometry(ScreenInsets(1080, 2400, 0), StudioTrack(1080, 2400)))
    }

    @Test
    fun aRecordingThatRotatesSwitchesInsetsAtTheRightOutputTime() {
        val portrait = ScreenInsets(1080, 2400, 72)
        val landscape = ScreenInsets(2400, 1080, 72)
        val project =
            project(BackgroundConfiguration(), AspectRatio.AUTO)
                .copy(
                    recording =
                        StudioRecording(
                            10.0,
                            phone,
                            insets = listOf(InsetSpan(0.0, portrait), InsetSpan(4.0, landscape)),
                        ),
                    clips = listOf(EditRange(0.0, 2.0), EditRange(5.0, 8.0)),
                )
        assertEquals(portrait, project.insetsAt(1.0)?.insets)
        assertEquals(landscape, project.insetsAt(2.5)?.insets)
        assertNull(
            project.copy(recording = project.recording.copy(insets = emptyList())).insetsAt(1.0)
        )
    }

    @Test
    fun theBarTakesTheCapturedBarsColourAndPicksReadableContent() {
        val blue = Rgb(20, 40, 200).argb
        val white = Rgb(255, 255, 255).argb
        val pixels = IntArray(100) { if (it % 10 == 0) white else blue }
        assertEquals(Rgb(20, 40, 200), StatusBars.backgroundColor(pixels))
        assertFalse(StatusBars.darkContent(Rgb(20, 40, 200)))
        assertTrue(StatusBars.darkContent(Rgb(240, 240, 240)))
    }

    @Test
    fun chooserUncertaintySurvivesSavingWithoutChangingExistingInsets() {
        val old = """{"width":1080,"height":2400,"statusBar":72}"""
        val legacy = CapJson.json.decodeFromString(ScreenInsets.serializer(), old)
        assertFalse(legacy.statusBarMayBeAbsent)
        val uncertain = legacy.copy(statusBarMayBeAbsent = true)
        val span = InsetSpan(0.0, uncertain)
        val text = CapJson.json.encodeToString(InsetSpan.serializer(), span)
        assertEquals(span, CapJson.json.decodeFromString(InsetSpan.serializer(), text))
        val shot = ScreenshotProject("s", 1080, 2400, insets = uncertain)
        val saved = CapJson.json.encodeToString(ScreenshotProject.serializer(), shot)
        val opened = CapJson.json.decodeFromString(ScreenshotProject.serializer(), saved)
        assertEquals(uncertain, opened.insets)
        assertFalse(opened.background.device.cleanStatusBar)
    }

    @Test
    fun deviceStyleAndCaptureInsetsRoundTripAndOldProjectsDecode() {
        val insets = ScreenInsets(1080, 2400, 72, listOf(InsetRect(510, 20, 570, 80)))
        val studio =
            project(
                    BackgroundConfiguration(
                        device = DeviceStyle(true, DeviceFinish.LIGHT, false, true)
                    ),
                    AspectRatio.AUTO,
                )
                .let {
                    it.copy(
                        recording =
                            it.recording.copy(insets = listOf(InsetSpan(0.0, insets, Rgb(1, 2, 3))))
                    )
                }
        val text = CapJson.json.encodeToString(StudioProject.serializer(), studio)
        assertEquals(studio, CapJson.json.decodeFromString(StudioProject.serializer(), text))

        val screenshot = ScreenshotProject("s", 1080, 2400, insets = insets)
        val shot = CapJson.json.encodeToString(ScreenshotProject.serializer(), screenshot)
        assertEquals(
            screenshot,
            CapJson.json.decodeFromString(ScreenshotProject.serializer(), shot),
        )

        val old = CapJson.json.parseToJsonElement(text).jsonObject.toMutableMap()
        old["recording"] =
            kotlinx.serialization.json.JsonObject(
                old.getValue("recording").jsonObject.filterKeys { it != "insets" }
            )
        old["background"] =
            kotlinx.serialization.json.JsonObject(
                old.getValue("background").jsonObject.filterKeys { it != "device" }
            )
        val decoded =
            CapJson.json.decodeFromString(
                StudioProject.serializer(),
                kotlinx.serialization.json.JsonObject(old).toString(),
            )
        assertEquals(DeviceStyle(), decoded.background.device)
        assertTrue(decoded.recording.insets.isEmpty())
        assertNull(ScreenshotProject("i", 10, 10).insets)
    }
}
