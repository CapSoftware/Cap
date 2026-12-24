package so.cap.mobile

import android.app.Notification
import android.app.NotificationManager
import android.content.ContentValues
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.provider.MediaStore
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.mobile.app.SessionHolder
import so.cap.mobile.features.sharein.ShareInActivity

@RunWith(AndroidJUnit4::class)
class ShareInTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private lateinit var photo: Uri
    private val photos = mutableListOf<Uri>()
    private var sheet: ActivityScenario<ShareInActivity>? = null
    private var keyboard: KeyboardSettled? = null

    @Before
    fun addAPhoto() {
        app.services.pendingUploads.removeAll()
        runBlocking { app.services.cache.removeAll() }
        photo = photo("IMG_20261223_101500.png")
    }

    @After
    fun removeThePhoto() {
        keyboard?.let(compose::unregisterIdlingResource)
        sheet?.close()
        relay.close()
        for (added in photos) app.contentResolver.delete(added, null, null)
        app.services.vault.clear()
        app.services.pendingUploads.removeAll()
        runBlocking { app.services.cache.removeAll() }
    }

    @Test
    fun aSharedPhotoUploadsToTheChosenFolderAndItsLinkIsCopied() {
        signIn()
        app.services.firstRun.setRecorded(false)
        share(photo)

        compose.onNode(hasText("Photo")).assertIsDisplayed().performTextReplacement("Whiteboard")
        compose.onNode(hasText("Folder")).performClick()
        compose.onNode(hasText(FOLDER)).performClick()
        compose.onNode(hasText("Upload and copy link")).performClick()

        compose.waitUntil(UI_TIMEOUT) { checkNotNull(sheet).state == Lifecycle.State.DESTROYED }
        val created = checkNotNull(relay.bodies["POST /api/mobile/uploads"])
        assertTrue(created, "\"fileName\":\"Whiteboard.jpg\"" in created)
        assertTrue(created, "\"folderId\":\"folder_support\"" in created)
        val upload = app.services.uploadCenter.jobs.single()
        assertEquals("Whiteboard", upload.fileName)
        assertTrue(app.services.uploadCenter.visibleJob?.shareUrl.orEmpty().startsWith("https://"))
    }

    @Test
    fun everyPhotoOfSeveralSaysItsLinkWasCopied() {
        signIn()
        app.services.firstRun.setRecorded(false)
        share(photo("Whiteboard.png"), photo("Sketch.png"))

        compose.onNode(hasText("Upload 2 and copy links")).performClick()

        for (name in listOf("Whiteboard", "Sketch")) {
            compose.waitUntil(UI_TIMEOUT) { said(name) == "Link copied" }
        }
    }

    @Test
    fun aPhotoSharedWhileSignedOutSaysToSignIn() {
        share(photo)

        compose.onNode(hasText("Sign in to Cap, then share this again.")).assertIsDisplayed()
        compose.onNode(hasText("Open Cap")).assertIsDisplayed()
    }

    @Test
    fun capsOwnFilesCannotBeSharedBackIntoItByAnotherApp() {
        signIn()
        share(Uri.parse("content://${app.packageName}.files/exports/private.mp4"))

        compose.onNode(hasText("Cap can't read this file.", substring = true)).assertIsDisplayed()
        assertTrue("POST /api/mobile/uploads" !in relay.requests)
    }

    private fun signIn() {
        lateinit var sessions: SessionHolder
        val main =
            ActivityScenario.launch<MainActivity>(
                    Intent(app, MainActivity::class.java)
                        .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                        .putExtra(
                            LaunchArguments.DEBUG_SESSION,
                            "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie",
                        )
                )
                .onActivity { sessions = ViewModelProvider(it)[SessionHolder::class.java] }
        await { sessions.session?.bootstrap != null }
        compose.waitUntil(UI_TIMEOUT) {
            compose
                .onAllNodes(hasContentDescription("Open the library"))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        main.close()
    }

    private fun photo(name: String): Uri {
        val values =
            ContentValues().apply {
                put(MediaStore.Images.Media.DISPLAY_NAME, name)
                put(MediaStore.Images.Media.MIME_TYPE, "image/png")
            }
        val resolver = app.contentResolver
        val uri =
            checkNotNull(resolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values))
        photos += uri
        val image = Bitmap.createBitmap(640, 480, Bitmap.Config.ARGB_8888)
        checkNotNull(resolver.openOutputStream(uri)).use {
            image.compress(Bitmap.CompressFormat.PNG, 100, it)
        }
        image.recycle()
        return uri
    }

    /** What the notice of a finished Cap says, on a locked phone too. */
    private fun said(title: String): String? =
        app.getSystemService(NotificationManager::class.java)
            .activeNotifications
            .map { it.notification }
            .firstOrNull {
                it.extras.getCharSequence(Notification.EXTRA_TITLE)?.toString() == title
            }
            ?.publicVersion
            ?.extras
            ?.getCharSequence(Notification.EXTRA_TEXT)
            ?.toString()

    private fun share(vararg uris: Uri) {
        val intent = Intent(app, ShareInActivity::class.java).setType("image/png")
        if (uris.size == 1) {
            intent.setAction(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, uris.single())
        } else {
            intent
                .setAction(Intent.ACTION_SEND_MULTIPLE)
                .putParcelableArrayListExtra(Intent.EXTRA_STREAM, arrayListOf(*uris))
        }
        sheet = ActivityScenario.launch(intent)
        // The sheet rides up on the keyboard, and a tap on its way there meets another button.
        sheet?.onActivity { keyboard = KeyboardSettled(it) }
        keyboard?.let(compose::registerIdlingResource)
        compose.waitUntil(UI_TIMEOUT) {
            compose.onAllNodes(hasText("Upload to Cap")).fetchSemanticsNodes().isNotEmpty()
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

    private companion object {
        const val FOLDER = "Support replies"
        const val UI_TIMEOUT = 15_000L
    }
}
