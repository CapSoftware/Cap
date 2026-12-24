package so.cap.mobile

import android.Manifest
import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.hardware.display.DisplayManager
import android.net.Uri
import android.os.Build
import android.provider.MediaStore
import android.view.Display
import android.view.Surface
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.CanvasDrawScope
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.core.content.FileProvider
import androidx.core.graphics.createBitmap
import androidx.core.graphics.get
import androidx.core.graphics.set
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.Until
import java.io.File
import java.io.FileNotFoundException
import java.util.regex.Pattern
import kotlin.math.abs
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.Annotation
import so.cap.kit.AnnotationType
import so.cap.kit.BackgroundConfiguration
import so.cap.kit.BackgroundSource
import so.cap.kit.DeviceStyle
import so.cap.kit.InsetRect
import so.cap.kit.MaskType
import so.cap.kit.Rgb
import so.cap.kit.ScreenInsets
import so.cap.kit.ScreenshotProject
import so.cap.kit.StatusBars
import so.cap.kit.StudioSize
import so.cap.kit.StudioTrack
import so.cap.mobile.app.LiveKind
import so.cap.mobile.app.LivePhase
import so.cap.mobile.app.LiveState
import so.cap.mobile.app.MadeKind
import so.cap.mobile.app.madeTitle
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.features.screenshot.MarkSize
import so.cap.mobile.features.screenshot.ScreenshotGeometry
import so.cap.mobile.features.screenshot.ScreenshotImages
import so.cap.mobile.features.screenshot.importScreenshot
import so.cap.mobile.features.screenshot.renderScreenshot
import so.cap.mobile.features.studio.drawStatusBar
import so.cap.mobile.features.studio.exportTextMeasurer
import so.cap.mobile.services.ScreenshotService
import so.cap.mobile.services.ScreenshotState

@RunWith(AndroidJUnit4::class)
class ScreenshotTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val device = UiDevice.getInstance(InstrumentationRegistry.getInstrumentation())
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private val shots = File(app.noBackupFilesDir, "screenshots")
    private lateinit var scenario: ActivityScenario<MainActivity>

    @Before
    fun openScreenshotMode() {
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            automation.grantRuntimePermission(
                app.packageName,
                Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        app.getSystemService(NotificationManager::class.java).cancelAll()
        app.services.screenshotProjects.removeAll()
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                    .putExtra(
                        LaunchArguments.DEBUG_SESSION,
                        "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                    )
            )
        compose.onNode(hasContentDescription("Screenshot Mode")).performClick()
    }

    @After
    fun signOut() {
        app.services.capture.setMode("INSTANT")
        scenario.close()
        relay.close()
        app.services.vault.clear()
        app.services.screenshotProjects.removeAll()
    }

    @Test
    fun aScreenshotTakenAfterTheDelayOpensTheEditorAndUploadsItsExport() {
        compose.onNode(hasContentDescription("Take a screenshot")).performClick()
        acceptCaptureConsent()
        runBlocking {
            val counting =
                ScreenshotService.current.first { it is ScreenshotState.Counting }
                    as ScreenshotState.Counting
            assertTrue(counting.captureAt - System.currentTimeMillis() > 500)
            ScreenshotService.current.first {
                it !is ScreenshotState.Counting && it !is ScreenshotState.Capturing
            }
        }
        val folder = checkNotNull(shots.listFiles()).single()
        val source = checkNotNull(BitmapFactory.decodeFile(File(folder, "source.png").path))
        assertEquals(screenSize(), source.width to source.height)
        assertTrue(colours(source) > 1)
        val insets = checkNotNull(app.services.screenshotProjects.load(folder.name)?.insets)
        assertTrue(insets.statusBar > 0)
        assertEquals(
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE,
            insets.statusBarMayBeAbsent,
        )
        assertEquals(
            source.width.toDouble() / source.height,
            insets.width.toDouble() / insets.height,
            0.01,
        )

        device.openNotification()
        val ready = device.wait(Until.findObject(By.text("Your screenshot is ready")), WAIT_MILLIS)
        assertNotNull(ready)
        ready.click()
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasTestTag("screenshot-editor")).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(hasTestTag("apply-status-bar")).assertDoesNotExist()
        uploadFromTheEditor()
        compose.waitUntil(UPLOAD_MILLIS) { "POST /api/mobile/uploads" in relay.requests }

        val created = checkNotNull(relay.bodies["POST /api/mobile/uploads"])
        assertTrue(created, "image/jpeg" in created)
        val export =
            File(app.cacheDir, "exports/screenshots/${folder.name}").walk().single { it.isFile }
        assertArrayEquals(File(folder, "source.png").readBytes(), export.readBytes())
        compose.waitUntil(UPLOAD_MILLIS) {
            app.getSystemService(ClipboardManager::class.java)
                .primaryClip
                ?.getItemAt(0)
                ?.text
                ?.startsWith("https://cap.so/s/cap_up") == true
        }
    }

    @Test
    fun capsOwnIconsLeaveTheStatusBarBeforeThePictureIsTaken() {
        val manager = app.getSystemService(NotificationManager::class.java)
        fun icons() = manager.activeNotifications.map { it.notification.smallIcon.resId }
        app.services.captureNotices.said(R.string.screenshot_copied)
        compose.onNode(hasContentDescription("Take a screenshot")).performClick()
        acceptCaptureConsent()
        compose.waitUntil(WAIT_MILLIS) { CapIcons.Timer in icons() }

        compose.waitUntil(WAIT_MILLIS) { icons() == listOf(R.drawable.ic_blank) }

        assertTrue(ScreenshotService.current.value is ScreenshotState.Counting)
        runBlocking { ScreenshotService.discard(app) }
    }

    @Test
    fun cancelOnTheCountdownNoticeTakesNothing() {
        compose.runOnIdle { app.services.settings.setRecordingCountdownSeconds(10) }
        compose.onNode(hasContentDescription("Take a screenshot")).performClick()
        acceptCaptureConsent()
        runBlocking { ScreenshotService.current.first { it is ScreenshotState.Counting } }
        val manager = app.getSystemService(NotificationManager::class.java)
        fun counting() =
            manager.activeNotifications.firstOrNull {
                it.notification.extras.getCharSequence(Notification.EXTRA_TITLE) ==
                    "Taking a screenshot"
            }
        compose.waitUntil(WAIT_MILLIS) { counting() != null }

        val cancel = checkNotNull(counting()).notification.actions.single()
        assertEquals("Cancel", cancel.title)
        cancel.actionIntent.send()

        compose.waitUntil(WAIT_MILLIS) {
            ScreenshotService.current.value == ScreenshotState.Idle &&
                manager.activeNotifications.isEmpty()
        }
        assertEquals(emptyList<File>(), shots.listFiles().orEmpty().toList())
    }

    @Test
    fun aMarkedScreenshotIsCarriedOnFromHomeAndOutlivesTheNextOne() {
        val projects = app.services.screenshotProjects
        fun taken() =
            projects.create(1080, 2400) { out ->
                createBitmap(1080, 2400)
                    .apply { eraseColor(Color.WHITE) }
                    .compress(Bitmap.CompressFormat.PNG, 100, out)
            }
        compose.onNode(hasTestTag("screenshot-resume")).assertDoesNotExist()
        val first = taken()
        fun carryOn() {
            compose.waitUntil(WAIT_MILLIS) {
                compose
                    .onAllNodes(hasTestTag("screenshot-resume"))
                    .fetchSemanticsNodes()
                    .isNotEmpty()
            }
            compose.onNode(hasTestTag("screenshot-resume")).performClick()
            awaitEditor()
        }

        carryOn()
        swipeCanvas(0.2f, 0.25f, 0.7f, 0.5f)
        closeEditor()
        compose.waitUntil(WAIT_MILLIS) {
            projects.all().single().picture != projects.source(first.id)
        }
        carryOn()
        compose.onNode(hasContentDescription("Arrow") and hasClickAction()).assertExists()
        closeEditor()

        val second = taken()

        val kept = projects.all()
        assertEquals(listOf(second.id, first.id), kept.map { it.id })
        assertEquals(1, kept.last().project.annotations.size)
        val cover = checkNotNull(BitmapFactory.decodeFile(kept.last().picture.path))
        assertEquals(540 to 1200, cover.width to cover.height)
        assertTrue(colours(cover) > 1)
    }

    @Test
    fun anArrowAndALookAreKeptInTheProjectAndUploaded() {
        compose.onNode(hasContentDescription("Take a screenshot")).performClick()
        acceptCaptureConsent()
        awaitCapture()
        returnToCap()
        awaitEditor()
        val id = checkNotNull(shots.listFiles()).single().name

        swipeCanvas(0.2f, 0.25f, 0.7f, 0.5f)
        compose.onNode(hasContentDescription("Orange")).performClick()
        compose.onNode(hasTestTag("screenshot-size")).performTouchInput {
            down(centerLeft)
            moveTo(center)
            moveTo(centerRight)
            up()
        }
        compose.onNode(hasTestTag("screenshot-tool-frame")).performClick()
        compose.onNode(hasTestTag("screenshot-look-ink")).performScrollTo().performClick()
        uploadFromTheEditor()
        compose.waitUntil(UPLOAD_MILLIS) { "POST /api/mobile/uploads" in relay.requests }

        val created = checkNotNull(relay.bodies["POST /api/mobile/uploads"])
        val title = app.madeTitle(MadeKind.Screenshot, app.services.screenshotProjects.takenAt(id))
        assertTrue("$title in $created", title.startsWith("Screenshot ") && title in created)
        compose.waitUntil(WAIT_MILLIS) { app.services.screenshotProjects.all().single().uploaded }
        val project = checkNotNull(app.services.screenshotProjects.load(id))
        val arrow = checkNotNull(project.annotations.singleOrNull())
        assertEquals(AnnotationType.ARROW, arrow.type)
        assertEquals(Rgb(0xFF, 0x8A, 0x00), arrow.strokeColor)
        assertEquals(1.0, MarkSize.STROKE.place(arrow.strokeWidth, project.unit), 0.01)
        assertEquals(BackgroundSource.Wallpaper("design/ink"), project.background.source)
    }

    @Test
    fun anExportFramesTheScreenshotDrawsItsMarksAndHidesWhatIsMasked() {
        val stripes = createBitmap(400, 800)
        for (y in 0 until 800) for (x in 0 until 400) {
            stripes[x, y] = if (x % 2 == 0) Color.BLACK else Color.WHITE
        }
        val red = Rgb(0xFF, 0x00, 0x00)
        val project =
            ScreenshotProject(
                "render",
                400,
                800,
                background =
                    BackgroundConfiguration(
                        source = BackgroundSource.Color(Rgb(0x00, 0x00, 0xFF)),
                        padding = 10.0,
                        rounding = 0.0,
                        shadow = 0.0,
                    ),
                annotations =
                    listOf(
                        Annotation(
                            "mask",
                            AnnotationType.MASK,
                            0.0,
                            0.0,
                            200.0,
                            400.0,
                            maskType = MaskType.BLUR,
                        ),
                        Annotation(
                            "box",
                            AnnotationType.RECTANGLE,
                            220.0,
                            600.0,
                            160.0,
                            160.0,
                            strokeColor = red,
                            strokeWidth = 12.0,
                        ),
                    ),
            )

        val output = renderScreenshot(app, project, ScreenshotImages.of(stripes))

        val geometry = ScreenshotGeometry.exact(project)
        assertEquals(1.0, geometry.scale, 0.0)
        assertEquals(StudioSize(output.width.toDouble(), output.height.toDouble()), geometry.output)
        fun at(x: Double, y: Double): Int =
            geometry.toCanvas(x, y).let { output[it.x.roundToInt(), it.y.roundToInt()] }
        assertEquals(Color.BLUE, output[2, 2])
        assertTrue(Color.red(at(100.0, 200.0)) in 40..215)
        assertEquals(setOf(Color.BLACK, Color.WHITE), setOf(at(300.0, 200.0), at(301.0, 200.0)))
        val edge = at(220.0, 680.0)
        assertTrue(Color.red(edge) > 200 && Color.green(edge) < 60 && Color.blue(edge) < 60)
    }

    @Test
    fun aCleanStatusBarReplacesTheCapturedOneInTheExport() {
        val captured = Color.rgb(200, 0, 0)
        val content = Color.rgb(20, 40, 200)
        val pixels =
            IntArray(1080 * 2400) {
                val x = it % 1080
                when {
                    it / 1080 >= 72 -> content
                    x % 40 < 12 -> Color.WHITE
                    else -> captured
                }
            }
        val source = createBitmap(1080, 2400).apply { setPixels(pixels, 0, 1080, 0, 0, 1080, 2400) }
        val insets = ScreenInsets(1080, 2400, 72, listOf(InsetRect(510, 18, 570, 78)))
        val barColor = Rgb(20, 40, 200)
        val project =
            ScreenshotProject(
                "bar",
                1080,
                2400,
                background =
                    BackgroundConfiguration(
                        source = BackgroundSource.Color(Rgb(0, 0, 0)),
                        padding = 0.0,
                        rounding = 0.0,
                        shadow = 0.0,
                        device = DeviceStyle(cleanStatusBar = true),
                    ),
                insets = insets,
                barColor = barColor,
            )

        val output = renderScreenshot(app, project, ScreenshotImages.of(source))

        val expected = createBitmap(1080, 72)
        CanvasDrawScope().draw(
            Density(1f),
            LayoutDirection.Ltr,
            androidx.compose.ui.graphics.Canvas(expected.asImageBitmap()),
            Size(1080f, 72f),
        ) {
            drawStatusBar(
                StatusBars.layout(
                    checkNotNull(StatusBars.geometry(insets, StudioTrack(1080, 2400)))
                ),
                barColor,
                exportTextMeasurer(app),
            )
        }
        assertEquals(1080 to 2400, output.width to output.height)
        val different =
            (0 until 72).sumOf { y ->
                (0 until 1080).count { x ->
                    val a = output[x, y]
                    val b = expected[x, y]
                    listOf(16, 8, 0).any { abs((a shr it and 0xFF) - (b shr it and 0xFF)) > 16 }
                }
            }
        assertTrue("$different pixels differ", different <= 1080 * 72 / 500)
        assertEquals(content, output[680, 6])
        assertEquals(content, output[540, 40])
        assertEquals(content, output[680, 200])
    }

    @Test
    fun aMaskOverTheStatusBarLeavesTheCleanBarOnTop() {
        val pixels =
            IntArray(1080 * 2400) {
                when {
                    it / 1080 >= 72 -> Color.rgb(20, 40, 200)
                    it % 1080 % 40 < 12 -> Color.WHITE
                    else -> Color.rgb(200, 0, 0)
                }
            }
        val source = createBitmap(1080, 2400).apply { setPixels(pixels, 0, 1080, 0, 0, 1080, 2400) }
        val insets = ScreenInsets(1080, 2400, 72, listOf(InsetRect(510, 18, 570, 78)))
        val barColor = Rgb(240, 240, 240)
        val project =
            ScreenshotProject(
                "masked",
                1080,
                2400,
                background =
                    BackgroundConfiguration(
                        source = BackgroundSource.Color(Rgb(0, 0, 0)),
                        padding = 0.0,
                        rounding = 0.0,
                        shadow = 0.0,
                        device = DeviceStyle(cleanStatusBar = true),
                    ),
                annotations =
                    listOf(
                        Annotation(
                            "mask",
                            AnnotationType.MASK,
                            0.0,
                            0.0,
                            1080.0,
                            300.0,
                            maskType = MaskType.PIXELATE,
                        )
                    ),
                insets = insets,
                barColor = barColor,
            )

        val output = renderScreenshot(app, project, ScreenshotImages.of(source))

        val expected = createBitmap(1080, 72)
        CanvasDrawScope().draw(
            Density(1f),
            LayoutDirection.Ltr,
            androidx.compose.ui.graphics.Canvas(expected.asImageBitmap()),
            Size(1080f, 72f),
        ) {
            drawStatusBar(
                StatusBars.layout(
                    checkNotNull(StatusBars.geometry(insets, StudioTrack(1080, 2400)))
                ),
                barColor,
                exportTextMeasurer(app),
            )
        }
        val different =
            (0 until 72).sumOf { y ->
                (0 until 1080).count { x ->
                    val a = output[x, y]
                    val b = expected[x, y]
                    listOf(16, 8, 0).any { abs((a shr it and 0xFF) - (b shr it and 0xFF)) > 16 }
                }
            }
        assertTrue("$different pixels differ", different <= 1080 * 72 / 500)
    }

    @Test
    fun anImportedImageIsKeptAtMostFourThousandPixelsLong() {
        val file = File(app.cacheDir, "import.png")
        file.outputStream().use {
            createBitmap(5000, 1000).compress(Bitmap.CompressFormat.PNG, 100, it)
        }

        val id =
            importScreenshot(
                app.contentResolver,
                app.services.screenshotProjects,
                Uri.fromFile(file),
                app.services.screenshotProjects.session(),
            )

        val project = checkNotNull(app.services.screenshotProjects.load(checkNotNull(id)))
        assertEquals(4096 to 819, project.width to project.height)
        file.writeText("not an image")
        assertNull(
            importScreenshot(
                app.contentResolver,
                app.services.screenshotProjects,
                Uri.fromFile(file),
                app.services.screenshotProjects.session(),
            )
        )
        assertNotEquals(null, app.services.screenshotProjects.load(id))
        file.delete()
    }

    @Test
    fun aLongPageIsImportedAtItsOwnWidth() {
        val file = File(app.cacheDir, "page.png")
        file.outputStream().use {
            createBitmap(1080, 9000).compress(Bitmap.CompressFormat.PNG, 100, it)
        }

        val id =
            importScreenshot(
                app.contentResolver,
                app.services.screenshotProjects,
                Uri.fromFile(file),
                app.services.screenshotProjects.session(),
            )
        file.delete()

        val project = checkNotNull(app.services.screenshotProjects.load(checkNotNull(id)))
        assertEquals(1080 to 9000, project.width to project.height)
    }

    @Test
    fun signingOutDeletesTheScreenshotItsExportAndWhatWasCopiedFromIt() {
        val published = publicImages()
        val external = externalFiles()
        compose.onNode(hasContentDescription("Take a screenshot")).performClick()
        acceptCaptureConsent()
        awaitCapture()
        returnToCap()
        awaitEditor()
        val clipboard = app.getSystemService(ClipboardManager::class.java)
        clipboard.setPrimaryClip(ClipData.newPlainText("test", ""))
        compose.onNode(hasTestTag("screenshot-copy")).performClick()
        compose.waitUntil(WAIT_MILLIS) { clipboard.primaryClip?.getItemAt(0)?.uri != null }
        val exports = File(app.cacheDir, "exports/screenshots")
        val export = exports.walk().single { it.isFile }
        val shared = FileProvider.getUriForFile(app, app.packageName + ".files", export)
        assertEquals(shared, clipboard.primaryClip?.getItemAt(0)?.uri)
        assertNotNull(app.contentResolver.openInputStream(shared)?.use { it.read() })
        assertEquals(published, publicImages())
        assertEquals(external, externalFiles())

        runBlocking { app.services.removeLocalData() }

        assertFalse(shots.exists())
        assertFalse(exports.exists())
        assertThrows(FileNotFoundException::class.java) {
            app.contentResolver.openInputStream(shared)?.close()
        }
        assertEquals(published, publicImages())
    }

    @Test
    fun closingTheEditorStillCopiesTheLinkAndOnlyAFinishedUploadCounts() {
        compose.onNode(hasContentDescription("Take a screenshot")).performClick()
        acceptCaptureConsent()
        awaitCapture()
        returnToCap()
        awaitEditor()
        val clipboard = app.getSystemService(ClipboardManager::class.java)
        clipboard.setPrimaryClip(ClipData.newPlainText("test", ""))
        val hold = FixtureRelay.Hold()
        relay.uploadHold = hold
        try {
            uploadFromTheEditor()
            compose.waitUntil(WAIT_MILLIS) { hold.arrived }

            closeEditor()
            val kept = { app.services.screenshotProjects.all().single() }
            assertFalse(kept().uploaded)

            hold.release()
            compose.waitUntil(UPLOAD_MILLIS) {
                clipboard.primaryClip?.getItemAt(0)?.text?.startsWith("https://cap.so/s/cap_up") ==
                    true
            }
            compose.waitUntil(UPLOAD_MILLIS) { kept().uploaded }
        } finally {
            hold.release()
            relay.uploadHold = null
        }
    }

    @Test
    fun theReadyNotificationReopensTheScreenshotAfterTheEditorWasClosed() {
        captureAndCloseTheEditor()

        tapTheReadyNotification()

        awaitEditor()
    }

    @Test
    fun theReadyNotificationReopensTheScreenshotAlongsideUploadUpdates() {
        val notifications = app.services.notifications
        for (tag in listOf("other-1", "other-2", "other-3")) {
            notifications.post(
                tag,
                notifications.upload(tag, LiveKind.Video, LiveState(LivePhase.Done), stale = false),
            )
        }
        captureAndCloseTheEditor()

        tapTheReadyNotification()

        awaitEditor()
    }

    @Test
    fun theReadyNotificationKeepsItsScreenshotWhenPlaybackPointsAtCap() {
        captureAndCloseTheEditor()
        PendingIntent.getActivity(
            app,
            0,
            Intent(app, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

        tapTheReadyNotification()

        awaitEditor()
    }

    private fun uploadFromTheEditor() {
        compose.onNode(hasTestTag("screenshot-more")).performClick()
        compose.onNode(hasText("Upload and copy link")).performClick()
    }

    private fun captureAndCloseTheEditor() {
        compose.onNode(hasContentDescription("Take a screenshot")).performClick()
        acceptCaptureConsent()
        awaitCapture()
        returnToCap()
        awaitEditor()
        closeEditor()
        assertEquals(ScreenshotState.Idle, ScreenshotService.current.value)
    }

    private fun closeEditor() {
        compose
            .onNode(
                hasContentDescription("Close") and hasAnyAncestor(hasTestTag("screenshot-editor"))
            )
            .performClick()
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasTestTag("screenshot-editor")).fetchSemanticsNodes().isEmpty()
        }
    }

    private fun tapTheReadyNotification() {
        device.openNotification()
        val ready = device.wait(Until.findObject(By.text("Your screenshot is ready")), WAIT_MILLIS)
        assertNotNull(ready)
        ready.click()
    }

    private fun awaitCapture() {
        runBlocking {
            ScreenshotService.current.first { it is ScreenshotState.Counting }
            ScreenshotService.current.first {
                it !is ScreenshotState.Counting && it !is ScreenshotState.Capturing
            }
        }
    }

    private fun returnToCap() {
        app.startActivity(
            checkNotNull(app.packageManager.getLaunchIntentForPackage(app.packageName))
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
    }

    private fun awaitEditor() {
        compose.waitUntil(WAIT_MILLIS) {
            compose.onAllNodes(hasTestTag("screenshot-editor")).fetchSemanticsNodes().isNotEmpty()
        }
    }

    private fun publicImages(): Int =
        checkNotNull(
                app.contentResolver.query(
                    MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL),
                    arrayOf(MediaStore.MediaColumns._ID),
                    "${MediaStore.MediaColumns.OWNER_PACKAGE_NAME} = ?",
                    arrayOf(app.packageName),
                    null,
                )
            )
            .use { it.count }

    private fun externalFiles(): Set<File> =
        (app.getExternalFilesDirs(null) + app.externalCacheDirs)
            .filterNotNull()
            .flatMap { root -> root.walk().filter { it.isFile }.toList() }
            .toSet()

    private fun swipeCanvas(
        startX: Float,
        startY: Float,
        endX: Float,
        endY: Float,
    ) {
        val bounds =
            compose.onNode(hasTestTag("screenshot-canvas")).fetchSemanticsNode().boundsInRoot
        device.swipe(
            (bounds.left + bounds.width * startX).roundToInt(),
            (bounds.top + bounds.height * startY).roundToInt(),
            (bounds.left + bounds.width * endX).roundToInt(),
            (bounds.top + bounds.height * endY).roundToInt(),
            20,
        )
        compose.waitForIdle()
    }

    private fun screenSize(): Pair<Int, Int> {
        val display =
            app.getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY)
        val mode = display.mode
        val turned =
            display.rotation == Surface.ROTATION_90 || display.rotation == Surface.ROTATION_270
        return if (turned) mode.physicalHeight to mode.physicalWidth
        else mode.physicalWidth to mode.physicalHeight
    }

    private fun colours(bitmap: Bitmap): Int {
        val seen = mutableSetOf<Int>()
        for (y in 0 until bitmap.height step 40) for (x in 0 until bitmap.width step 40) {
            seen += bitmap[x, y]
        }
        return seen.size
    }

    private fun acceptCaptureConsent() {
        val entireScreen = By.text(ENTIRE_SCREEN)
        val singleApp = device.wait(Until.findObject(By.text(SINGLE_APP)), CHOICE_MILLIS)
        if (singleApp != null) {
            singleApp.click()
            device.wait(Until.findObject(entireScreen), WAIT_MILLIS)?.click()
        }
        val start = device.wait(Until.findObject(By.text(START)), WAIT_MILLIS)
        assertNotNull(start)
        start.click()
    }

    private companion object {
        const val WAIT_MILLIS = 10_000L
        const val UPLOAD_MILLIS = 30_000L
        const val CHOICE_MILLIS = 3_000L
        val SINGLE_APP: Pattern =
            Pattern.compile("A single app|Share one app", Pattern.CASE_INSENSITIVE)
        val ENTIRE_SCREEN: Pattern =
            Pattern.compile("(Share )?(Entire|Full) screen", Pattern.CASE_INSENSITIVE)
        val START: Pattern =
            Pattern.compile("Start( now| recording)?|Share screen", Pattern.CASE_INSENSITIVE)
    }
}
