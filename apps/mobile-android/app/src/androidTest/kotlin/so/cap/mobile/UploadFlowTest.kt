package so.cap.mobile

import android.Manifest
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.os.Build
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.lifecycleScope
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.work.WorkInfo
import androidx.work.WorkManager
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.PendingUpload
import so.cap.mobile.app.MediaProbe
import so.cap.mobile.app.SessionHolder
import so.cap.mobile.app.UploadPhase
import so.cap.mobile.app.UploadSource
import so.cap.mobile.services.CapDeletionWorker
import so.cap.mobile.services.UploadActions
import so.cap.mobile.services.UploadWorker

@RunWith(AndroidJUnit4::class)
class UploadFlowTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private val richie = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie"
    private val shownToasts = CopyOnWriteArrayList<String>()

    private var scenario: ActivityScenario<MainActivity>? = null
    private var keyboard: KeyboardSettled? = null
    private lateinit var sessions: SessionHolder

    @Before
    fun forgetEverything() {
        app.services.vault.clear()
        app.services.pendingUploads.removeAll()
        runBlocking { app.services.cache.removeAll() }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            InstrumentationRegistry.getInstrumentation()
                .uiAutomation
                .grantRuntimePermission(app.packageName, Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    @After
    fun closeTheApp() {
        keyboard?.let(compose::unregisterIdlingResource)
        scenario?.close()
        relay.close()
        app.services.vault.clear()
        app.services.pendingUploads.removeAll()
        runBlocking { app.services.cache.removeAll() }
    }

    private fun launch() {
        scenario =
            ActivityScenario.launch<MainActivity>(
                    Intent(Intent.ACTION_MAIN)
                        .setClass(app, MainActivity::class.java)
                        .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                        .putExtra(LaunchArguments.DEBUG_SESSION, richie)
                )
                .onActivity {
                    sessions = ViewModelProvider(it)[SessionHolder::class.java]
                    keyboard = KeyboardSettled(it).also(compose::registerIdlingResource)
                }
        await { sessions.session != null }
        compose.waitForIdle()
        compose.onNode(hasContentDescription("Open the library")).performClick()
        checkNotNull(scenario).onActivity { activity ->
            val toasts = checkNotNull(sessions.session).toasts
            activity.lifecycleScope.launch {
                toasts.current.collect { toast -> if (toast != null) shownToasts += toast.message }
            }
        }
    }

    private fun await(signal: () -> Boolean) {
        val resource =
            object : IdlingResource {
                override val isIdleNow: Boolean
                    get() = signal()
            }
        compose.registerIdlingResource(resource)
        try {
            compose.waitForIdle()
        } finally {
            compose.unregisterIdlingResource(resource)
        }
    }

    private fun openLoomSheet() {
        compose.onNode(hasContentDescription("Add") and hasClickAction()).performClick()
        compose.onNode(hasText("Import from Loom") and hasClickAction()).performClick()
    }

    private fun pickedPhoto(): File =
        File(app.cacheDir, "Whiteboard.png").apply {
            val image = Bitmap.createBitmap(640, 480, Bitmap.Config.ARGB_8888)
            outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
            image.recycle()
        }

    @Test
    fun aBusyStorageKeepsTheUploadAndTriesAgain() {
        relay.storageStatus = 503
        launch()
        val picked = pickedPhoto()
        val uploads = app.services.uploadCenter
        checkNotNull(scenario).onActivity {
            uploads.enqueue(Uri.fromFile(picked), UploadSource.Files, folderId = null)
        }
        await { uploads.visibleJob?.capId != null }
        val job = checkNotNull(uploads.visibleJob)
        val capId = checkNotNull(job.capId)
        val workManager = WorkManager.getInstance(app)
        val work = UploadWorker.workName(job.id)
        fun attempt(): WorkInfo? = workManager.getWorkInfosForUniqueWork(work).get().singleOrNull()

        await {
            attempt()?.let {
                it.state.isFinished ||
                    (it.state == WorkInfo.State.ENQUEUED && it.runAttemptCount > 0)
            } == true
        }

        val tried = checkNotNull(attempt())
        workManager.cancelUniqueWork(work).result.get()
        assertEquals(WorkInfo.State.ENQUEUED, tried.state)
        assertTrue(relay.requests.toString(), "PUT /upload/$capId" in relay.requests)
        assertFalse(
            relay.requests.toString(),
            "POST /api/mobile/uploads/$capId/complete" in relay.requests,
        )
        val record = checkNotNull(app.services.pendingUploads.ofCap(capId))
        assertTrue(File(checkNotNull(record.file).path).exists())
        picked.delete()
    }

    /** What Cap leaves behind when it is closed right after [picked] was chosen. */
    private fun closedAfterPicking(picked: File): PendingUpload {
        val pick =
            PendingUpload(
                userId = richie.substringAfter(':'),
                organizationId = null,
                folderId = "folder_support",
                title = "Whiteboard",
                isImage = true,
                pickedFrom = Uri.fromFile(picked).toString(),
            )
        app.services.pendingUploads.add(pick)
        return pick
    }

    @Test
    fun aPickThatWasNotCopiedYetWhenCapClosedArrivesOnceItOpensAgain() {
        val picked = pickedPhoto()
        val pick = closedAfterPicking(picked)

        launch()

        val uploads = app.services.uploadCenter
        await { uploads.visibleJob?.phase is UploadPhase.Done }
        assertEquals(pick.id, uploads.visibleJob?.id)
        val created = checkNotNull(relay.bodies["POST /api/mobile/uploads"])
        assertTrue(created, created.contains("\"fileName\":\"Whiteboard.jpg\""))
        assertTrue(created, created.contains("\"folderId\":\"folder_support\""))
        assertTrue(app.services.pendingUploads.records.isEmpty())
        picked.delete()
    }

    @Test
    fun aCopyThatWasWaitingWhenCapClosedArrivesWithoutThePickedFile() {
        val picked = pickedPhoto()
        val pick = closedAfterPicking(picked)
        val directory = app.services.pendingUploads.directory
        val copy = MediaProbe(app, directory).prepare(Uri.fromFile(picked))
        app.services.pendingUploads.update(pick.id) { it.copy(file = copy) }
        picked.delete()

        launch()

        val uploads = app.services.uploadCenter
        await { uploads.visibleJob?.phase is UploadPhase.Done }
        val capId = checkNotNull(uploads.visibleJob?.capId)
        assertTrue(relay.requests.toString(), "PUT /upload/$capId" in relay.requests)
        assertFalse(File(copy.path).exists())
    }

    @Test
    fun aRefusedUploadKeepsItsFileAndTryAgainSendsItWithoutChoosingItAgain() {
        relay.storageStatus = 400
        launch()
        val picked = pickedPhoto()
        val uploads = app.services.uploadCenter
        checkNotNull(scenario).onActivity {
            uploads.enqueue(Uri.fromFile(picked), UploadSource.Files, folderId = null)
        }
        await { uploads.visibleJob?.phase is UploadPhase.Failed }
        picked.delete()
        val kept = app.services.pendingUploads.records.single()
        assertNull(kept.cap)
        assertTrue(File(checkNotNull(kept.file).path).exists())
        assertTrue(
            relay.requests.toString(),
            relay.requests.any { it.startsWith("DELETE /api/mobile/caps/") },
        )

        relay.storageStatus = null
        compose.onNode(hasText("Try again") and hasClickAction()).performClick()

        await { uploads.visibleJob?.phase is UploadPhase.Done }
        assertTrue(app.services.pendingUploads.records.isEmpty())
        assertEquals(2, relay.requests.count { it == "POST /api/mobile/uploads" })
    }

    private fun startAStuckUpload(): String {
        relay.storageStatus = 503
        return startAnUpload()
    }

    private fun startAnUpload(): String {
        launch()
        val uploads = app.services.uploadCenter
        val picked = pickedPhoto()
        checkNotNull(scenario).onActivity {
            uploads.enqueue(Uri.fromFile(picked), UploadSource.Files, folderId = null)
        }
        await { uploads.visibleJob?.capId != null }
        return checkNotNull(uploads.visibleJob?.capId)
    }

    private fun deletion(capId: String): WorkInfo? =
        WorkManager.getInstance(app)
            .getWorkInfosForUniqueWork(CapDeletionWorker.workName(capId))
            .get()
            .singleOrNull()

    @Test
    fun cancellingAnUploadDeletesItsCapInWorkThatOutlivesTheNotification() {
        val capId = startAStuckUpload()

        UploadActions.cancelUpload(app, capId).send()

        await { deletion(capId)?.state == WorkInfo.State.SUCCEEDED }
        assertTrue(relay.requests.toString(), "DELETE /api/mobile/caps/$capId" in relay.requests)
        assertNull(app.services.pendingUploads.ofCap(capId))
    }

    @Test
    fun aStoppedUploadGoesOnWithUndo() {
        relay.storageHold = FixtureRelay.Hold()
        startAnUpload()
        val uploads = app.services.uploadCenter

        compose.onNode(hasContentDescription("Stop upload")).performClick()
        compose.onNode(hasText("Upload stopped")).assertIsDisplayed()
        compose.onAllNodes(hasContentDescription("Stop upload")).assertCountEquals(0)

        relay.storageHold = null
        compose.onNode(hasText("Undo") and hasClickAction()).performClick()

        await { uploads.visibleJob?.phase is UploadPhase.Done }
        assertTrue(app.services.pendingUploads.records.isEmpty())
    }

    @Test
    fun aStoppedUploadIsGivenUpOnceTheOfferHasGone() {
        relay.storageHold = FixtureRelay.Hold()
        val capId = startAnUpload()

        compose.onNode(hasContentDescription("Stop upload")).performClick()
        await { "Upload stopped" in shownToasts }
        assertNull(deletion(capId))

        await { deletion(capId)?.state == WorkInfo.State.SUCCEEDED }
        assertTrue(relay.requests.toString(), "DELETE /api/mobile/caps/$capId" in relay.requests)
        assertTrue(app.services.pendingUploads.records.isEmpty())
    }

    @Test
    fun cancellingWhenTheQueueCannotBeSavedKeepsCapRunningAndTheDeletionQueued() {
        val capId = startAStuckUpload()
        val queue = app.services.pendingUploads.directory
        queue.setWritable(false, false)
        try {
            UploadActions.cancelUpload(app, capId).send()

            await { deletion(capId) != null }
        } finally {
            queue.setWritable(true, false)
        }
        WorkManager.getInstance(app)
            .cancelUniqueWork(CapDeletionWorker.workName(capId))
            .result
            .get()
    }

    @Test
    fun aPickedPhotoUploadsAndTheBannerSaysUploaded() {
        launch()
        val picked = pickedPhoto()
        val uploads = app.services.uploadCenter
        checkNotNull(scenario).onActivity {
            uploads.enqueue(Uri.fromFile(picked), UploadSource.Files, folderId = null)
        }

        await { uploads.visibleJob?.phase is UploadPhase.Done }

        compose.onNode(hasText("Uploaded")).assertIsDisplayed()
        val capId = checkNotNull(uploads.visibleJob?.capId)
        val created = checkNotNull(relay.bodies["POST /api/mobile/uploads"])
        assertTrue(created, created.contains("\"fileName\":\"Whiteboard.jpg\""))
        assertTrue(created, created.contains("\"contentType\":\"image/jpeg\""))
        assertTrue(relay.requests.toString(), "PUT /upload/$capId" in relay.requests)
        assertTrue(
            relay.requests.toString(),
            "POST /api/mobile/uploads/$capId/complete" in relay.requests,
        )
        assertFalse(
            relay.requests.toString(),
            "POST /api/mobile/uploads/$capId/progress" in relay.requests,
        )
        assertTrue(app.services.pendingUploads.records.isEmpty())
        picked.delete()
    }

    @Test
    fun aPhotoFromPhotosIsTitledPhotoAndNotByThePickersMediaId() {
        launch()
        val picked =
            File(app.cacheDir, "31.png").apply {
                val image = Bitmap.createBitmap(640, 480, Bitmap.Config.ARGB_8888)
                outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
                image.recycle()
            }
        val uploads = app.services.uploadCenter
        checkNotNull(scenario).onActivity {
            uploads.enqueue(Uri.fromFile(picked), UploadSource.Photos, folderId = null)
        }

        await { uploads.visibleJob?.phase is UploadPhase.Done }

        val created = checkNotNull(relay.bodies["POST /api/mobile/uploads"])
        assertTrue(created, created.contains("\"fileName\":\"Photo.jpg\""))
        assertEquals("Photo", uploads.visibleJob?.fileName)
        picked.delete()
    }

    @Test
    fun aLoomLinkStartsAnImport() {
        launch()
        openLoomSheet()
        compose
            .onNode(hasContentDescription("Loom share link") and hasSetTextAction())
            .performTextInput("https://www.loom.com/share/abc123")
        compose.onNode(hasText("Import") and hasClickAction()).performClick()

        await { "Importing from Loom" in shownToasts }

        val asked = checkNotNull(relay.bodies["POST /api/mobile/imports/loom"])
        assertTrue(asked, asked.contains("https://www.loom.com/share/abc123"))
    }

    @Test
    fun theLoomSheetOnlyTakesLoomLinks() {
        launch()
        openLoomSheet()
        compose
            .onNode(hasContentDescription("Loom share link") and hasSetTextAction())
            .performTextInput("https://example.com/share/abc123")

        compose.onNode(hasText("Import") and hasClickAction()).assertIsNotEnabled()
        assertFalse("POST /api/mobile/imports/loom" in relay.requests)
    }
}
