package so.cap.mobile

import android.Manifest
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Color
import android.net.Uri
import android.view.View
import android.view.ViewGroup
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotDisplayed
import androidx.compose.ui.test.click
import androidx.compose.ui.test.getBoundsInRoot
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isEnabled
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.DpRect
import androidx.compose.ui.unit.dp
import androidx.core.graphics.createBitmap
import androidx.core.net.toUri
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.UiDevice
import kotlinx.coroutines.Job
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.PendingUpload
import so.cap.kit.StagedFile
import so.cap.kit.UploadCreated
import so.cap.kit.UploadTarget
import so.cap.mobile.app.SessionHolder
import so.cap.mobile.features.cap.CapDetailModel
import so.cap.mobile.features.cap.CapDetailModels
import so.cap.mobile.features.cap.CapPlayer
import so.cap.mobile.features.cap.WatchedCache
import so.cap.mobile.services.ScreenshotService
import so.cap.mobile.services.ScreenshotState

@RunWith(AndroidJUnit4::class)
class CapDetailTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private val richie = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie"

    private var scenario: ActivityScenario<MainActivity>? = null
    private lateinit var models: CapDetailModels
    private lateinit var sessions: SessionHolder

    @Before
    fun forgetEverything() {
        recordWithoutTheOverlay(app)
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
        WatchedCache.clear(app)
    }

    @After
    fun closeTheApp() {
        scenario?.close()
        relay.close()
        runBlocking { app.services.discardUnfinishedRecordings() }
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
        WatchedCache.clear(app)
    }

    private fun open(link: String) {
        scenario?.close()
        scenario =
            ActivityScenario.launch<MainActivity>(
                    Intent(Intent.ACTION_VIEW, Uri.parse(link))
                        .setClass(app, MainActivity::class.java)
                        .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                        .putExtra(LaunchArguments.DEBUG_SESSION, richie)
                )
                .onActivity {
                    models = ViewModelProvider(it)[CapDetailModels::class.java]
                    sessions = ViewModelProvider(it)[SessionHolder::class.java]
                }
        compose.waitForIdle()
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

    private fun model(route: Route.Cap): CapDetailModel {
        await { sessions.session != null }
        lateinit var model: CapDetailModel
        checkNotNull(scenario).onActivity {
            model = models.model(route, checkNotNull(sessions.session))
        }
        return model
    }

    private fun player(route: Route.Cap): CapPlayer {
        await { models.player(route)?.duration != null }
        return checkNotNull(models.player(route))
    }

    private fun pause(player: CapPlayer) {
        checkNotNull(scenario).onActivity { player.controls.show() }
        compose.onNode(hasContentDescription("Pause")).performClick()
        await { !player.isPlaying }
    }

    @Test
    fun aLinkOpensItsCapAheadOfACaptureThatFinishedWhileCapWasAway() {
        open("cap://s/cap_demo")
        UiDevice.getInstance(InstrumentationRegistry.getInstrumentation()).pressHome()
        val projects = app.services.screenshotProjects
        val shot =
            projects.create(40, 80, session = projects.session()) {
                createBitmap(40, 80).compress(Bitmap.CompressFormat.PNG, 100, it)
            }
        ScreenshotService.reopen(shot.id)
        try {
            app.startActivity(
                Intent(Intent.ACTION_VIEW, "cap://s/cap_stress".toUri())
                    .setClass(app, MainActivity::class.java)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
            player(Route.Cap("cap_stress"))

            compose.onNode(hasTestTag("screenshot-editor")).assertDoesNotExist()
            assertEquals(ScreenshotState.Idle, ScreenshotService.current.value)
            assertNotNull(projects.load(shot.id))
        } finally {
            projects.removeAll()
        }
    }

    @Test
    fun aCapPlaysAsSoonAsItOpensAndPausesOnATap() {
        open("cap://s/cap_stress")
        val player = player(Route.Cap("cap_stress"))
        await { player.isPlaying }
        await { !player.controls.visible }

        compose.onNode(hasContentDescription("Video")).performTouchInput { click(topCenter) }
        await { player.controls.visible }
        compose.onNode(hasContentDescription("Pause")).performClick()
        await { !player.isPlaying }

        compose.onNode(hasContentDescription("Play")).performClick()
        await { player.isPlaying }
    }

    @Test
    fun theDesignedPlaybackChromeIsVisible() {
        open("cap://s/cap_stress")
        val player = player(Route.Cap("cap_stress"))
        await { player.isPlaying }
        pause(player)

        compose.onNode(hasContentDescription("Play")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Playback speed 1×")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Playback options")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Full screen")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Playback position")).assertIsDisplayed()
    }

    @Test
    fun aTallVideoLeavesWholeTabsAndTheFirstCommentBeforeAndAfterAReaction() {
        relay.clip =
            InstrumentationRegistry.getInstrumentation()
                .context
                .assets
                .open("studio/interior-holds.mp4")
                .use { it.readBytes() }
        open("cap://s/cap_london")
        val route = Route.Cap("cap_london")
        val player = player(route)
        await { player.knowsAspect && player.videoAspect < 1f }
        val model = model(route)
        checkNotNull(scenario).onActivity {
            model.reactions.filter(model::isMine).forEach { model.removeReaction(it) }
        }
        await { model.reactions.none(model::isMine) }
        val opening = hasText(model.orderedThreads.first().root.content)
        fun place(what: SemanticsMatcher) =
            compose.onNode(what, useUnmergedTree = true).assertIsDisplayed().getBoundsInRoot()
        fun tabs(): DpRect {
            val tabs = place(hasText("Transcript"))
            val comment = place(opening)
            assertTrue(tabs.bottom < comment.top)
            assertTrue(comment.top + 20.dp < place(hasText("Comment")).top)
            return tabs
        }

        val before = tabs()
        checkNotNull(scenario).onActivity { model.react("😍", 0.0) }
        compose.waitForIdle()

        assertTrue(model.reactions.any(model::isMine))
        assertEquals(before, tabs())
    }

    @Test
    fun aShortScrollTucksTheVideoAwayAndATapOnItsStripBringsItBack() {
        open("cap://s/cap_london")
        pause(player(Route.Cap("cap_london")))
        val step = with(compose.density) { 48.dp.toPx() }

        compose.onNode(hasScrollToNodeAction()).performSemanticsAction(SemanticsActions.ScrollBy) {
            it(0f, step)
        }

        val opensTheVideo =
            SemanticsMatcher("opens the video") {
                it.config.getOrNull(SemanticsActions.OnClick)?.label ==
                    app.getString(R.string.viewer_open_video)
            }
        compose.onNode(opensTheVideo).assertIsDisplayed()

        val before = player(Route.Cap("cap_london")).currentTime
        compose.onNode(opensTheVideo).performTouchInput {
            click(Offset(width * 0.6f, height * 0.6f))
        }
        compose.onNode(opensTheVideo).assertIsNotDisplayed()
        assertEquals(before, player(Route.Cap("cap_london")).currentTime, 0.0)
    }

    @Test
    fun backStillLeavesTheCapWhileTheVideoIsSmall() {
        open("cap://s/cap_london")
        pause(player(Route.Cap("cap_london")))
        val step = with(compose.density) { 48.dp.toPx() }
        compose.onNode(hasScrollToNodeAction()).performSemanticsAction(SemanticsActions.ScrollBy) {
            it(0f, step)
        }

        compose
            .onNode(hasContentDescription(app.getString(R.string.navigate_back)))
            .performTouchInput { click() }

        compose.onNode(hasText("Transcript")).assertDoesNotExist()
    }

    @Test
    fun aChosenSpeedIsKeptAfterTheAppIsOpenedAgain() {
        val route = Route.Cap("cap_stress")
        open("cap://s/cap_stress")
        val player = player(route)
        await { player.isPlaying }
        pause(player)

        compose.onNode(hasContentDescription("Playback speed 1×")).performClick()
        await { player.rate != 1f }
        val chosen = player.rate
        await { runBlocking { app.services.playback.speed() } == chosen }
        open("cap://s/cap_stress")

        assertEquals(chosen, player(route).rate)
    }

    @Test
    fun aCapIsPickedUpWhereItWasLeft() {
        val route = Route.Cap("cap_stress")
        open("cap://s/cap_stress")
        val player = player(route)
        await { player.isPlaying }
        checkNotNull(scenario).onActivity { player.seek(60.0, play = true) }
        pause(player)
        await { runBlocking { (app.services.playback.position("cap_stress") ?: 0.0) >= 60.0 } }

        open("cap://s/cap_stress")

        val reopened = player(route)
        await { reopened.currentTime >= 58.0 }
        assertTrue(reopened.currentTime < 70.0)
    }

    @Test
    fun aWrongPasswordSaysSoAndTheRightOneUnlocks() {
        open("cap://s/cap_locked")
        val model = model(Route.Cap("cap_locked"))
        await { model.content == CapDetailModel.Content.Locked }
        val field = compose.onNode(hasContentDescription("Password") and hasSetTextAction())

        field.performTextInput("nope")
        compose.onNode(hasText("Watch Cap")).performClick()
        await { !model.isUnlocking }
        compose
            .onNode(hasContentDescription("Error: That password didn't work."))
            .assertIsDisplayed()

        field.performTextReplacement("letmein")
        compose.onNode(hasText("Watch Cap")).performClick()
        await { model.content is CapDetailModel.Content.Loaded }

        compose.onNode(hasText("Board update (password protected)")).assertIsDisplayed()
    }

    private fun screenKeptOn(): Boolean {
        compose.waitForIdle()
        var on = false
        checkNotNull(scenario).onActivity { on = it.window.decorView.keepsScreenOn() }
        return on
    }

    private fun View.keepsScreenOn(): Boolean =
        keepScreenOn ||
            (this is ViewGroup && (0 until childCount).any { getChildAt(it).keepsScreenOn() })

    @Test
    fun theScreenStaysOnOnlyWhileAVideoPlays() {
        open("cap://s/cap_stress")
        val player = player(Route.Cap("cap_stress"))
        await { player.isPlaying }
        assertTrue(screenKeptOn())

        pause(player)
        assertFalse(screenKeptOn())

        compose.onNode(hasContentDescription("Play")).performClick()
        await { player.isPlaying }
        assertTrue(screenKeptOn())
        compose.onNode(hasContentDescription("Back")).performClick()
        await { models.player(Route.Cap("cap_stress")) == null }

        assertFalse(screenKeptOn())
    }

    @Test
    fun aVideoThatStopsUnderTheRecorderLeavesTheScreenOnForTheRecording() {
        app.preselectCameraSource()
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        automation.grantRuntimePermission(app.packageName, Manifest.permission.CAMERA)
        automation.grantRuntimePermission(app.packageName, Manifest.permission.RECORD_AUDIO)
        relay.createsRecordings = true
        open("cap://s/cap_stress")
        val player = player(Route.Cap("cap_stress"))
        await { player.isPlaying }

        Espresso.pressBack()
        val start = hasContentDescription("Start recording") and isEnabled()
        compose.waitUntil(RECORDER_TIMEOUT) {
            compose.onAllNodes(start).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNode(start).performClick()
        await { app.services.recordingUploads.jobs.any { (it.recordedDuration ?: 0.0) > 0.0 } }
        checkNotNull(scenario).onActivity { player.togglePlay() }
        await { !player.isPlaying }

        assertTrue(screenKeptOn())
    }

    @Test
    fun aRefreshAfterTheVideoFailsPlaysItAgain() {
        val route = Route.Cap("cap_stress")
        open("cap://s/cap_stress")
        val failed = player(route)
        val model = model(route)
        checkNotNull(scenario).onActivity { model.reportPlaybackFailure() }
        compose.onNode(hasText("This video can't play right now.")).assertIsDisplayed()

        lateinit var refresh: Job
        checkNotNull(scenario).onActivity { refresh = model.refresh() }
        runBlocking { refresh.join() }
        assertFalse(model.playbackFailed)
        await { models.player(route).let { it != null && it !== failed && it.duration != null } }

        await { checkNotNull(models.player(route)).isPlaying }
        compose.onNode(hasText("This video can't play right now.")).assertDoesNotExist()
    }

    @Test
    fun aCapStillUploadingPlaysFromThisPhoneUntilTheServerHasIt() {
        open("cap://s/cap_stress")
        player(Route.Cap("cap_stress"))
        val video = solidVideo(app, "own.mp4", 360, 640, listOf(Color.RED to 3_000L))
        val uploads = app.services.pendingUploads
        val pending =
            PendingUpload(
                userId = "user_richie",
                organizationId = null,
                folderId = null,
                title = "Uploading from Photos",
                isImage = false,
                pickedFrom = "content://media/picked/1",
                file = StagedFile(video.path, "Video.mp4", "video/mp4", video.length()),
                cap =
                    UploadCreated(
                        "cap_miami",
                        "https://cap.so/s/cap_miami",
                        "user_richie/cap_miami/raw-upload.mp4",
                        UploadTarget.Put("https://cap.so/none", emptyMap()),
                    ),
            )
        uploads.add(pending)
        val route = Route.Cap("cap_miami")
        try {
            app.startActivity(
                Intent(Intent.ACTION_VIEW, "cap://s/cap_miami".toUri())
                    .setClass(app, MainActivity::class.java)
                    .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
            val own = player(route)
            val model = model(route)

            assertTrue(model.playsOwnFilm)
            assertEquals(3.0, checkNotNull(own.duration), 0.2)
            await { own.hasFrame }
            compose.onNode(hasText("Processing video")).assertDoesNotExist()
            assertFalse("GET /api/mobile/caps/cap_miami/playback" in relay.requests)

            uploads.remove(pending.id)
            checkNotNull(scenario).onActivity { model.reportPlaybackFailure() }
            await { models.player(route).let { it != null && it !== own && it.duration != null } }

            assertFalse(model.playsOwnFilm)
            assertFalse(model.playbackFailed)
            assertTrue("GET /api/mobile/caps/cap_miami/playback" in relay.requests)
        } finally {
            uploads.removeAll()
        }
    }

    @Test
    fun aNewVersionReplacesPlaybackOnEveryRetainedLinkToTheCap() {
        val current = Route.Cap("cap_london")
        val linked = current.copy(startTime = 8.0)
        open("cap://s/cap_london")
        val original = player(current)
        val linkedPage = model(linked)
        checkNotNull(scenario).onActivity {
            linkedPage.draft = "Keep this comment"
            linkedPage.load()
        }
        val previous = player(linked)

        checkNotNull(scenario).onActivity { models.newVersion(current) }

        assertNull(models.player(linked))
        val edited = player(current)
        assertNotSame(original, edited)
        assertSame(edited, app.nowPlaying.player)
        assertEquals("Keep this comment", model(linked).draft)
        assertNotSame(previous, player(linked))
    }

    @Test
    fun aShareLinkWithATimeOpensTheCapThere() {
        open("cap://s/cap_stress?t=30")
        val player = player(Route.Cap("cap_stress", startTime = 30.0))

        await { player.currentTime >= 30.0 }

        assertTrue(player.currentTime < 40.0)
    }

    private companion object {
        const val RECORDER_TIMEOUT = 15_000L
    }
}
