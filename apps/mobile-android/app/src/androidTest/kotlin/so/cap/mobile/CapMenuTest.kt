package so.cap.mobile

import android.content.ContentUris
import android.content.Intent
import android.net.Uri
import android.provider.MediaStore
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isToggleable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.lifecycleScope
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import so.cap.kit.CapApiError
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.app.SessionHolder
import so.cap.mobile.features.cap.CapDetailModel
import so.cap.mobile.features.cap.CapDetailModels

@RunWith(AndroidJUnit4::class)
class CapMenuTest {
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
    private var seenToasts = 0

    private var scenario: ActivityScenario<MainActivity>? = null
    private var keyboard: KeyboardSettled? = null
    private lateinit var models: CapDetailModels
    private lateinit var sessions: SessionHolder

    @Before
    fun forgetEverything() {
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
    }

    @After
    fun closeTheApp() {
        keyboard?.let(compose::unregisterIdlingResource)
        scenario?.close()
        relay.close()
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
    }

    private fun launch(intent: Intent) {
        scenario =
            ActivityScenario.launch<MainActivity>(
                    intent
                        .setClass(app, MainActivity::class.java)
                        .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                        .putExtra(LaunchArguments.DEBUG_SESSION, richie)
                )
                .onActivity {
                    models = ViewModelProvider(it)[CapDetailModels::class.java]
                    sessions = ViewModelProvider(it)[SessionHolder::class.java]
                    keyboard = KeyboardSettled(it).also(compose::registerIdlingResource)
                }
        await { sessions.session != null }
        checkNotNull(scenario).onActivity { activity ->
            val toasts = checkNotNull(sessions.session).toasts
            activity.lifecycleScope.launch {
                toasts.current.collect { toast -> if (toast != null) shownToasts += toast.message }
            }
        }
    }

    private fun open(id: String): CapDetailModel {
        launch(Intent(Intent.ACTION_VIEW, Uri.parse("cap://s/$id")))
        return loaded(Route.Cap(id))
    }

    private fun loaded(route: Route.Cap): CapDetailModel {
        lateinit var model: CapDetailModel
        checkNotNull(scenario).onActivity {
            model = models.model(route, checkNotNull(sessions.session))
        }
        await { model.content is CapDetailModel.Content.Loaded }
        return model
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

    private fun awaitToast(message: String) {
        await { shownToasts.drop(seenToasts).contains(message) }
        seenToasts = (seenToasts until shownToasts.size).first { shownToasts[it] == message } + 1
    }

    private fun shareSheetIsOpen(): Boolean =
        compose.onAllNodes(hasText("Copy link")).fetchSemanticsNodes().isNotEmpty()

    private fun labelled(text: String) = hasText(text)

    private fun openShareSheet() {
        compose.onNode(labelled("Share") and hasClickAction()).performClick()
        compose.onNode(hasText("Copy link")).assertIsDisplayed()
    }

    private fun openMenu() {
        compose.onNode(hasContentDescription("More options")).performClick()
        compose.onNode(hasText("Open in browser")).assertIsDisplayed()
    }

    private fun chooseInMenu(item: String) {
        openMenu()
        compose.onNode(hasText(item) and hasClickAction()).performClick()
    }

    private fun choose(item: String) {
        if (!shareSheetIsOpen()) openShareSheet()
        compose.waitUntil(10_000) {
            compose
                .onAllNodes(labelled(item) and hasClickAction())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNode(labelled(item) and hasClickAction()).performClick()
    }

    private fun togglePassword() {
        if (!shareSheetIsOpen()) openShareSheet()
        compose.onNode(hasText("Password") and isToggleable()).performClick()
    }

    private fun awaitText(text: String) =
        compose.waitUntil(10_000) {
            compose.onAllNodes(hasText(text)).fetchSemanticsNodes().isNotEmpty()
        }

    private fun awaitGone(text: String) =
        compose.waitUntil(10_000) {
            compose.onAllNodes(hasText(text)).fetchSemanticsNodes().isEmpty()
        }

    private fun awaitSharing(model: CapDetailModel) = await { !model.management.updatingSharing }

    private fun body(request: String) = relay.bodies[request]

    private fun sharingAudience(restricted: Boolean, canOpenToAnyone: Boolean) =
        """{"hasOrganizationRestriction":$restricted,"canOpenToAnyone":$canOpenToAnyone}"""

    private val refused = CapApiError.Server(500).description

    private val passwordFooter =
        "Viewers will need this password to watch. " +
            "You and your organisation can still open it in Cap."

    private val CapDetailModel.cap
        get() = checkNotNull(detail).cap

    @Test
    fun changingWhoCanViewShowsInTheOpenSheet() {
        val model = open("cap_link")

        choose("Anyone with the link")
        awaitSharing(model)
        assertEquals(false, model.cap.linkRestricted)
        choose("Your organisation")
        awaitSharing(model)
        assertEquals(true, model.cap.linkRestricted)
        choose("Only you and your team")
        awaitSharing(model)
        assertFalse(model.cap.isPublic)
        choose("Your organisation")
        awaitSharing(model)

        assertTrue(model.cap.isPublic)
        assertEquals(emptyList<String>(), shownToasts.toList())
        compose.onNode(hasText("Organisation · ", substring = true)).assertIsDisplayed()
    }

    @Test
    fun withoutAnEmailRestrictionTheOrganisationChoiceIsHidden() {
        relay.sharingAudienceBody = sharingAudience(restricted = false, canOpenToAnyone = false)
        val model = open("cap_monaco")

        openShareSheet()

        choose("Anyone with the link")
        compose.onNode(hasText("Your organisation")).assertDoesNotExist()
        awaitSharing(model)
        assertEquals("""{"public":true}""", body("PATCH /api/mobile/caps/cap_monaco/sharing"))
    }

    @Test
    fun withoutPublicLinkOverrideTheAnyoneChoiceIsHidden() {
        relay.sharingAudienceBody = sharingAudience(restricted = true, canOpenToAnyone = false)
        val model = open("cap_link")

        openShareSheet()

        choose("Only you and your team")
        awaitSharing(model)
        choose("Your organisation")
        compose.onNode(hasText("Anyone with the link")).assertDoesNotExist()
        awaitSharing(model)
        assertEquals("""{"public":true}""", body("PATCH /api/mobile/caps/cap_link/sharing"))
        assertTrue(model.cap.isPublic)
        assertTrue(model.cap.linkRestricted == true)
    }

    @Test
    fun aFailedAudienceReadShowsNoChoicesUntilItIsReadAgain() {
        relay.sharingAudienceStatus = 500
        open("cap_link")

        openShareSheet()

        compose.waitUntil(10_000) {
            compose
                .onAllNodes(hasText("Sharing choices couldn't be loaded."))
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNode(hasText("Anyone with the link")).assertDoesNotExist()
        compose.onNode(hasText("Only you and your team")).assertDoesNotExist()

        relay.sharingAudienceStatus = null
        choose("Try again")

        compose.waitUntil(10_000) {
            compose
                .onAllNodes(hasText("Your organisation") and hasClickAction())
                .fetchSemanticsNodes()
                .isNotEmpty()
        }
        compose.onNode(hasText("Sharing choices couldn't be loaded.")).assertDoesNotExist()
        compose.onNode(hasText("Only you and your team") and hasClickAction()).assertIsDisplayed()
    }

    @Test
    fun renamingTrimsTheTitleAndKeepsTheFirst255Characters() {
        val model = open("cap_london")
        val original = model.cap.title
        val long = "R".repeat(300)

        chooseInMenu("Rename")
        compose.onNode(hasText("Rename Cap")).assertIsDisplayed()
        compose
            .onNode(hasContentDescription("Title") and hasSetTextAction())
            .performTextReplacement("  $long  ")
        compose.onNode(hasText("Save") and hasClickAction()).performClick()
        awaitGone("Rename Cap")

        assertEquals(
            """{"title":"${long.take(255)}"}""",
            body("PATCH /api/mobile/caps/cap_london/title"),
        )
        assertEquals(long.take(255), model.cap.title)

        chooseInMenu("Rename")
        compose
            .onNode(hasContentDescription("Title") and hasSetTextAction())
            .performTextReplacement(original)
        compose.onNode(hasText("Save") and hasClickAction()).performClick()
        awaitGone("Rename Cap")
        assertEquals(original, model.cap.title)
    }

    @Test
    fun aPasswordIsSetAndThenRemoved() {
        val model = open("cap_london")

        togglePassword()
        compose.onNode(hasText("Add password")).assertIsDisplayed()
        compose.onNode(hasText(passwordFooter)).assertIsDisplayed()
        compose
            .onNode(hasContentDescription("Password") and hasSetTextAction())
            .performTextInput("hunter2")
        compose.onNode(hasText("Save") and hasClickAction()).performClick()
        awaitGone(passwordFooter)
        assertEquals(
            """{"password":"hunter2"}""",
            body("PATCH /api/mobile/caps/cap_london/password"),
        )
        assertTrue(model.cap.isProtected)
        compose.onNode(labelled("Change password")).assertIsDisplayed()

        togglePassword()
        await { !model.management.savingPassword }
        assertFalse(model.cap.isProtected)
        assertEquals(
            """{"password":null}""",
            body("PATCH /api/mobile/caps/cap_london/password"),
        )
    }

    @Test
    fun cancelAndBackLeaveThePasswordForTheRestOfTheShareSheet() {
        open("cap_london")

        togglePassword()
        compose.onNode(hasText(passwordFooter)).assertIsDisplayed()
        assertFalse(shareSheetIsOpen())
        compose.onNode(hasText("Cancel") and hasClickAction()).performClick()
        compose.onNode(hasText("Copy link")).assertIsDisplayed()

        togglePassword()
        compose.onNode(hasText(passwordFooter)).assertIsDisplayed()
        Espresso.closeSoftKeyboard()
        Espresso.pressBack()
        compose.onNode(hasText("Copy link")).assertIsDisplayed()
        compose.onNode(hasText(passwordFooter)).assertDoesNotExist()
    }

    @Test
    fun aRefusedTitleStaysInTheSheetWithWhatWentWrong() {
        relay.refuses = setOf("PATCH /api/mobile/caps/cap_london/title")
        val model = open("cap_london")
        val original = model.cap.title
        val field = hasContentDescription("Title") and hasSetTextAction()

        chooseInMenu("Rename")
        compose.onNode(field).performTextReplacement("Roadmap")
        compose.onNode(hasText("Save") and hasClickAction()).performClick()

        awaitText(refused)
        compose.onNode(field).assertTextEquals("Roadmap")
        assertEquals(original, model.cap.title)
        assertEquals(emptyList<String>(), shownToasts.toList())

        checkNotNull(scenario).recreate()
        compose.onNode(hasText(refused)).assertIsDisplayed()
        compose.onNode(field).assertTextEquals("Roadmap")

        relay.refuses = emptySet()
        compose.onNode(hasText("Save") and hasClickAction()).performClick()
        awaitGone("Rename Cap")
        assertEquals("Roadmap", model.cap.title)

        chooseInMenu("Rename")
        compose.onNode(field).performTextReplacement(original)
        compose.onNode(hasText("Save") and hasClickAction()).performClick()
        awaitGone("Rename Cap")
    }

    @Test
    fun aRefusedPasswordStaysInTheSheetWithWhatWentWrong() {
        relay.refuses = setOf("PATCH /api/mobile/caps/cap_london/password")
        val model = open("cap_london")

        togglePassword()
        compose
            .onNode(hasContentDescription("Password") and hasSetTextAction())
            .performTextInput("hunter2")
        compose.onNode(hasText("Save") and hasClickAction()).performClick()

        awaitText(refused)
        compose.onNode(hasText("Save") and hasClickAction()).assertIsEnabled()
        assertFalse(model.cap.isProtected)
        assertEquals(emptyList<String>(), shownToasts.toList())
    }

    @Test
    fun aRefusedChangeOfWhoCanOpenItIsSaidInTheShareSheet() {
        relay.refuses = setOf("PATCH /api/mobile/caps/cap_link/sharing")
        val model = open("cap_link")

        choose("Only you and your team")

        awaitText(refused)
        assertTrue(model.cap.isPublic)
        assertTrue(shareSheetIsOpen())
        assertEquals(emptyList<String>(), shownToasts.toList())
    }

    @Test
    fun aRefusedReportOrBlockStaysInItsSheetWithWhatWentWrong() {
        relay.refuses =
            setOf("POST /api/mobile/caps/cap_stress/report", "POST /api/mobile/user/blocks")
        open("cap_stress")

        chooseInMenu("Report Cap")
        compose.onNode(hasText("Copyright infringement") and hasClickAction()).performClick()
        awaitText(refused)
        compose.onNode(hasText("Copyright infringement") and hasClickAction()).assertIsEnabled()
        compose.onNode(hasText("Cancel") and hasClickAction()).performClick()
        awaitGone("Why are you reporting this Cap?")

        chooseInMenu("Block owner")
        compose.onNode(hasText("Block") and hasClickAction()).performClick()
        awaitText(refused)
        compose.onNode(hasText("Block") and hasClickAction()).assertIsEnabled()
        assertEquals(emptyList<String>(), shownToasts.toList())
    }

    @Test
    fun aPasswordSavedWhileTheScreenIsRecreatedGoesBackToTheShareSheet() {
        val hold = FixtureRelay.Hold()
        relay.passwordHold = hold
        val model = open("cap_london")

        togglePassword()
        compose
            .onNode(hasContentDescription("Password") and hasSetTextAction())
            .performTextInput("hunter2")
        compose.onNode(hasText("Save") and hasClickAction()).performClick()
        await { hold.isHolding }
        checkNotNull(scenario).recreate()
        compose.onNode(hasText(passwordFooter)).assertExists()
        hold.release()
        await { model.cap.isProtected && !model.management.savingPassword }

        compose.onNode(hasText(passwordFooter)).assertDoesNotExist()
        compose.onNode(hasText("Change password")).assertIsDisplayed()
    }

    @Test
    fun deletingClosesThePageAndRemovesTheCapFromTheList() {
        launch(Intent(Intent.ACTION_MAIN))
        compose.onNode(hasContentDescription("Open the library")).performClick()
        val session = checkNotNull(sessions.session)
        await {
            val key = session.currentLibraryKey ?: return@await false
            session.library(key).status == LibraryModel.Status.Loaded
        }
        val title = relay.capTitles.first()
        val id = session.library(checkNotNull(session.currentLibraryKey)).caps.first().id

        compose.onNode(hasText(title) and hasClickAction()).performClick()
        loaded(Route.Cap(id))
        chooseInMenu("Delete")
        awaitToast("Cap deleted")

        compose.onNode(hasText("Share")).assertDoesNotExist()
        compose.onNode(hasText(title) and hasClickAction()).assertDoesNotExist()
        val deletion = "DELETE /api/mobile/caps/$id"
        assertFalse(deletion in relay.requests)
        checkNotNull(scenario).moveToState(Lifecycle.State.CREATED)
        checkNotNull(scenario).moveToState(Lifecycle.State.RESUMED)
        await { deletion in relay.requests }
    }

    @Test
    fun theLinkCanStartWhereTheVideoIs() {
        launch(Intent(Intent.ACTION_VIEW, Uri.parse("cap://s/cap_london?t=4")))
        val route = Route.Cap("cap_london", startTime = 4.0)
        loaded(route)
        await { (models.player(route)?.currentTime ?: 0.0) >= 4.0 }

        openShareSheet()
        compose.onNode(hasText("Start at 0:04") and isToggleable()).performClick()

        compose.onNode(hasText("t=4", substring = true)).assertIsDisplayed()
        compose.onNode(hasText("Copy link") and hasClickAction()).performClick()
        compose.waitUntil(5_000) {
            compose.onAllNodes(hasText("Copied")).fetchSemanticsNodes().isNotEmpty()
        }
    }

    @Test
    fun aTeamMemberWithDownloadPermissionKeepsDownload() {
        open("cap_stress")

        openShareSheet()

        compose.onNode(hasText("Who can open it")).assertDoesNotExist()
        compose.onNode(hasText("Save to phone") and hasClickAction()).assertIsDisplayed()
    }

    @Test
    fun aSavedCapIsAddedToTheDevicesVideos() {
        open("cap_london")
        val resolver = app.contentResolver
        val videos = MediaStore.Video.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
        val where =
            "${MediaStore.Video.Media.DISPLAY_NAME} = ? AND " +
                "${MediaStore.Video.Media.RELATIVE_PATH} LIKE ?"
        val arguments = arrayOf("cap_london.mp4", "Movies/Cap%")
        fun saved(): List<Long> =
            resolver
                .query(videos, arrayOf(MediaStore.Video.Media._ID), where, arguments, null)
                ?.use { cursor -> buildList { while (cursor.moveToNext()) add(cursor.getLong(0)) } }
                .orEmpty()
        saved().forEach { resolver.delete(ContentUris.withAppendedId(videos, it), null, null) }

        choose("Save to phone")
        awaitText("Saved to your phone")

        val added = saved()
        assertEquals(1, added.size)
        added.forEach { resolver.delete(ContentUris.withAppendedId(videos, it), null, null) }
    }

    @Test
    fun aSavedScreenshotIsAddedToThePhonesPictures() {
        open("cap_shot")
        val resolver = app.contentResolver
        val pictures = MediaStore.Images.Media.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY)
        val where =
            "${MediaStore.Images.Media.DISPLAY_NAME} LIKE ? AND " +
                "${MediaStore.Images.Media.RELATIVE_PATH} LIKE ?"
        val arguments = arrayOf("Screenshot of the pricing page%", "Pictures/Cap%")
        fun saved(): List<Long> =
            resolver
                .query(pictures, arrayOf(MediaStore.Images.Media._ID), where, arguments, null)
                ?.use { cursor -> buildList { while (cursor.moveToNext()) add(cursor.getLong(0)) } }
                .orEmpty()
        saved().forEach { resolver.delete(ContentUris.withAppendedId(pictures, it), null, null) }

        choose("Save to phone")
        awaitText("Saved to your phone")

        val added = saved()
        assertEquals(1, added.size)
        added.forEach { resolver.delete(ContentUris.withAppendedId(pictures, it), null, null) }
    }

    @Test
    fun aScreenshotOpensFullScreenAndComesBack() {
        open("cap_shot")
        val picture = hasContentDescription("Screenshot of the pricing page")
        compose.waitUntil(10_000) { compose.onAllNodes(picture).fetchSemanticsNodes().isNotEmpty() }

        compose.onNode(picture).performSemanticsAction(SemanticsActions.OnClick)
        compose
            .onNode(hasContentDescription("Close full screen"))
            .assertIsDisplayed()
            .performClick()

        compose.onNode(hasContentDescription("Close full screen")).assertDoesNotExist()
        compose.onNode(labelled("Share") and hasClickAction()).assertIsDisplayed()
    }

    @Test
    fun theVideoWaitsWhileItsCapIsRenamed() {
        open("cap_london")
        await { models.player(Route.Cap("cap_london"))?.isPlaying == true }

        chooseInMenu("Rename")
        await { models.player(Route.Cap("cap_london"))?.isPlaying == false }
        compose.onNode(hasText("Cancel") and hasClickAction()).performClick()

        await { models.player(Route.Cap("cap_london"))?.isPlaying == true }
    }

    @Test
    fun reportingSomeoneElsesCapSendsTheReason() {
        open("cap_stress")

        openMenu()
        compose.onNode(hasText("Rename")).assertDoesNotExist()
        compose.onNode(hasText("Delete")).assertDoesNotExist()
        compose.onNode(labelled("Report Cap") and hasClickAction()).performClick()
        compose.onNode(hasText("Why are you reporting this Cap?")).assertIsDisplayed()
        compose.onNode(hasText("Copyright infringement") and hasClickAction()).performClick()
        awaitToast("Thanks. Cap Support will review this.")

        assertEquals("""{"reason":"copyright"}""", body("POST /api/mobile/caps/cap_stress/report"))
    }

    @Test
    fun blockingTheOwnerClosesThePage() {
        open("cap_stress")

        chooseInMenu("Block owner")
        compose.onNode(hasText("Block Samantha Rivera-Oyelaran de la Cruz?")).assertIsDisplayed()
        compose
            .onNode(hasText("You won't see their Caps or comments in Cap for Android."))
            .assertIsDisplayed()
        compose.onNode(hasText("Block") and hasClickAction()).performClick()
        awaitToast("User blocked")

        assertEquals("""{"userId":"user_sam"}""", body("POST /api/mobile/user/blocks"))
        compose.onNode(hasText("Share")).assertDoesNotExist()
    }
}
