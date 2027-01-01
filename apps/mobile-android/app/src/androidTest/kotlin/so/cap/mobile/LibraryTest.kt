package so.cap.mobile

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.net.Uri
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasAnySibling
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollToIndexAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasStateDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isHeading
import androidx.compose.ui.test.isSelectable
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performImeAction
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModelProvider
import androidx.lifecycle.lifecycleScope
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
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
import so.cap.mobile.app.LibraryKey
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionHolder
import so.cap.mobile.app.UploadPhase
import so.cap.mobile.app.UploadSource
import so.cap.mobile.features.cap.CapDetailModel
import so.cap.mobile.features.cap.CapDetailModels

@RunWith(AndroidJUnit4::class)
class LibraryTest {
    @get:Rule(order = FreshAppState.OUTERMOST) val fresh = FreshAppState()
    @get:Rule val compose = createEmptyComposeRule()

    private val app = ApplicationProvider.getApplicationContext<CapApplication>()
    private val relay =
        FixtureRelay(
            InstrumentationRegistry.getArguments().getString("capFixtureUrl")
                ?: "http://localhost:4310"
        )
    private val richie = "0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie"
    private val nobody = "1f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie"
    private val refused = CapApiError.Server(500).description

    private lateinit var scenario: ActivityScenario<MainActivity>
    private lateinit var sessions: SessionHolder
    private lateinit var keyboard: KeyboardSettled
    private var folder: LibraryKey? = null
    private val shownToasts = CopyOnWriteArrayList<String>()
    private var seenToasts = 0

    private val loaded =
        object : IdlingResource {
            override val isIdleNow: Boolean
                get() {
                    val session = sessions.session ?: return false
                    if (session.bootstrap == null && session.bootstrapError == null) return false
                    if (session.isSwitchingOrganization) return false
                    val saving = session.folderDraft?.isSaving == true
                    if (saving && relay.folderHold?.isHolding != true) return false
                    val key = folder ?: session.currentLibraryKey ?: return true
                    val library = session.library(key)
                    return library.status != LibraryModel.Status.Idle &&
                        library.status != LibraryModel.Status.Loading &&
                        !library.isLoadingMore
                }
        }

    @Before
    fun forgetEverything() {
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
    }

    @After
    fun closeTheApp() {
        compose.unregisterIdlingResource(loaded)
        compose.unregisterIdlingResource(keyboard)
        scenario.close()
        relay.close()
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
    }

    private fun launch(session: String = richie) {
        scenario =
            ActivityScenario.launch(
                Intent(app, MainActivity::class.java)
                    .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                    .putExtra(LaunchArguments.DEBUG_SESSION, session)
            )
        compose.waitForIdle()
        scenario.onActivity {
            sessions = ViewModelProvider(it)[SessionHolder::class.java]
            keyboard = KeyboardSettled(it)
        }
        compose.registerIdlingResource(keyboard)
        scenario.onActivity { activity ->
            val toasts = sessions.session?.toasts ?: return@onActivity
            activity.lifecycleScope.launch {
                toasts.current.collect { toast -> if (toast != null) shownToasts += toast.message }
            }
        }
        compose.onNode(hasContentDescription("Open the library")).performClick()
        compose.registerIdlingResource(loaded)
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

    private fun awaitToast(message: String) {
        await { shownToasts.drop(seenToasts).contains(message) }
        seenToasts = (seenToasts until shownToasts.size).first { shownToasts[it] == message } + 1
    }

    private val list =
        hasScrollToIndexAction() and
            SemanticsMatcher.keyIsDefined(SemanticsProperties.VerticalScrollAxisRange)

    private fun card(title: String) = hasText(title) and hasClickAction()

    private fun heading(title: String) = compose.onNode(hasText(title) and isHeading())

    private fun chip(title: String) = compose.onNode(hasText(title) and isSelectable())

    private fun assertWholeLabel(title: String) {
        val node =
            compose
                .onNode(hasText(title), useUnmergedTree = true)
                .assertIsDisplayed()
                .fetchSemanticsNode()
        val layouts = mutableListOf<TextLayoutResult>()
        node.config[SemanticsActions.GetTextLayoutResult].action?.invoke(layouts)
        val layout = layouts.single()
        assertEquals("$title split across lines", 1, layout.lineCount)
        assertFalse("$title was truncated", layout.isLineEllipsized(0))
    }

    private fun scopeChoice(title: String): SemanticsNodeInteraction {
        val picker = hasContentDescription("Choose space")
        if (compose.onAllNodes(picker).fetchSemanticsNodes().isNotEmpty()) {
            compose.onNode(picker).performClick()
            return chip(title).performScrollTo()
        }
        return chip(title)
    }

    private fun sent(part: String) = relay.requests.any { part in it }

    private fun isPublic(title: String) =
        compose
            .onAllNodes(card(title) and hasStateDescription("Public"))
            .fetchSemanticsNodes()
            .isNotEmpty()

    private fun visibility(isPublic: Boolean) = if (isPublic) "Public" else "Private"

    private fun field() = compose.onNode(hasSetTextAction())

    private fun button(label: String) =
        compose.onNode(hasContentDescription(label) and hasClickAction())

    private fun openFromTheAddMenu(entry: String) {
        compose.onNode(hasContentDescription("Add")).performClick()
        compose.onNode(hasText(entry)).performClick()
        field().assertIsDisplayed().assertIsFocused()
    }

    private fun pressAndHold(title: String) {
        compose.onNode(card(title)).performTouchInput { longClick() }
    }

    @Test
    fun theListShowsTheFoldersAndTheCaps() {
        launch()

        chip("My Caps").assertIsDisplayed()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).assertIsDisplayed()
        heading("Caps").assertIsDisplayed()
        compose.onNode(hasText(relay.capTitles.size.toString())).assertIsDisplayed()
        compose.onNode(card(relay.capTitles.first())).assertIsDisplayed()
        assertTrue(sent("GET /api/mobile/caps?"))
    }

    @Test
    fun aSearchStaysInTheListUntilAnotherPageIsRequested() {
        relay.pageSize = 14
        relay.refusesLaterPages = true
        launch()
        val title = relay.capTitles.last()
        compose.onNode(hasContentDescription("Search this list")).performClick()
        field().assertIsFocused().performTextInput(title.take(6))
        field().performImeAction()
        compose.onNode(hasText("No matches yet")).assertIsDisplayed()
        compose.onNode(hasText("My Caps · Titles and folders loaded so far")).assertIsDisplayed()
        assertFalse(sent("page=2"))

        compose.onNode(hasText("Load more")).performClick()
        val retry = compose.onNode(hasText("Couldn't load more. Tap to retry.")).assertIsDisplayed()
        relay.refusesLaterPages = false
        retry.performClick()
        compose.onNode(card(title)).assertIsDisplayed()
        assertEquals(2, relay.requests.count { "page=2&" in it })
        assertFalse(sent("page=3"))

        compose.onNode(hasContentDescription("Clear search")).performClick()
        field().assertIsFocused().performTextInput("does not exist")
        compose.onNode(hasText("No matches")).assertIsDisplayed()
        field().performImeAction()
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        chip("My Caps").assertIsDisplayed()
        field().assertDoesNotExist()
    }

    @Test
    fun theSelectedResultStaysInViewAfterOpeningACap() {
        launch()
        val title = relay.capTitles.last { it.contains("e", ignoreCase = true) }
        compose.onNode(hasContentDescription("Search this list")).performClick()
        field().performTextInput("e")
        field().performImeAction()
        compose.onNode(list).performScrollToNode(card(title))
        compose.onNode(card(title)).performClick()
        compose.onNode(hasContentDescription("Back")).performClick()
        compose.onNode(hasText("e") and hasSetTextAction()).assertIsDisplayed()
        compose.onNode(card(title)).assertIsDisplayed()
    }

    @Test
    fun openingAFolderKeepsTheParentSearchAndTheFolderGetsItsOwnSearch() {
        launch()
        compose.onNode(hasContentDescription("Search this list")).performClick()
        field().performTextInput("LaUnCh")
        field().performImeAction()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).performClick()
        folder = LibraryKey("org_cap", LibraryScope.Personal, "folder_launch")
        heading("Launch").assertIsDisplayed()
        compose.onNode(hasContentDescription("Search this folder")).performClick()
        field().performTextInput("no such title")
        compose.onNode(hasText("No matches")).assertIsDisplayed()
        compose.onNode(hasText("Launch · Titles in this folder")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Close search")).performClick()
        heading("Launch").assertIsDisplayed()

        folder = null
        compose.onNode(hasContentDescription("Back")).performClick()
        compose.onNode(hasText("LaUnCh") and hasSetTextAction()).assertIsDisplayed()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Close search")).performClick()
        scopeChoice("Design").performClick()
        compose.onNode(hasContentDescription("Search this list")).performClick()
        compose.onNode(hasText("LaUnCh")).assertDoesNotExist()
    }

    @Test
    fun scrollingTowardsTheEndLoadsTheNextPage() {
        relay.pageSize = 14
        launch()
        val titles = relay.capTitles
        assertTrue(titles.size > 14)
        assertFalse(sent("page=2"))

        compose.onNode(list).performScrollToIndex(3 + 13)
        compose.waitForIdle()
        assertTrue(sent("page=2"))

        compose.onNode(list).performScrollToNode(card(titles[10]))
        compose.onNode(card(titles[10])).assertIsDisplayed()
        compose.onNode(list).performScrollToNode(card(titles.last()))
        compose.onNode(card(titles.last())).assertIsDisplayed()
        assertFalse(sent("page=3"))
    }

    @Test
    fun aRefreshAtTheTopLoadsTheNextPageAgain() {
        relay.pageSize = 3
        launch()
        val secondPages = { relay.requests.count { "page=2&" in it && "folderId=" !in it } }
        val before = secondPages()

        compose.onNode(list).performTouchInput { swipeDown() }
        await { secondPages() > before }
    }

    @Test
    fun aFailedPageAfterAnEmptyFirstPageOffersARetry() {
        relay.emptyFirstPage = true
        relay.refusesLaterPages = true
        launch()

        compose.onNode(hasText("Couldn't load more. Tap to retry.")).assertIsDisplayed()
        compose.onNode(hasText("No Caps yet.")).assertDoesNotExist()
    }

    @Test
    fun choosingASpaceShowsItsCapsAndChoosingMyCapsComesBack() {
        launch()

        scopeChoice("Design").performClick()
        chip("Design").assertIsDisplayed()
        chip("Design").assertIsSelected()
        assertTrue(sent("spaceId=space_design"))

        scopeChoice("My Caps").performClick()
        chip("My Caps").assertIsDisplayed()
        chip("My Caps").assertIsSelected()
    }

    @Test
    fun choosingTheLastSpaceKeepsSortAndSelectionIndependent() {
        launch()
        scopeChoice("Engineering").assertIsDisplayed().performClick()
        chip("Engineering").assertIsDisplayed().assertIsSelected()
        assertWholeLabel("Engineering")
        assertTrue(sent("spaceId=space_eng"))
        compose.onNode(hasContentDescription("Sort Caps")).performClick()
        chip("Most viewed").performClick()
        compose.onNode(hasText("Most viewed") and hasClickAction()).assertIsDisplayed()
        chip("Engineering").assertIsDisplayed().assertIsSelected()
        assertWholeLabel("Engineering")
        assertWholeLabel("Most viewed")
        scopeChoice("My Caps").performClick()
        chip("My Caps").assertIsDisplayed().assertIsSelected()
    }

    @Test
    fun anEmptySpaceStillShowsTheScopeBar() {
        relay.emptySpaceId = "space_design"
        launch()

        scopeChoice("Design").performClick()
        chip("Design").assertIsDisplayed().assertIsSelected()
        scopeChoice("My Caps").assertIsDisplayed().performClick()
        compose.onNode(card(relay.capTitles.first())).assertIsDisplayed()
    }

    @Test
    fun anEmptySpaceKeepsItsEmptyStateInTheLibraryList() {
        relay.emptySpaceId = "space_design"
        launch()

        val spaceRequests = { relay.requests.count { "spaceId=space_design" in it } }
        val before = spaceRequests()
        scopeChoice("Design").performClick()
        await { spaceRequests() > before }

        compose.onNode(list).performScrollToNode(hasText("No Caps yet."))
        compose.onNode(hasText("Caps shared to this space will appear here.")).assertIsDisplayed()
        chip("Design").assertIsSelected()
        button("Add").assertIsDisplayed()
    }

    @Test
    fun aFailedFirstUploadStillShowsItsBanner() {
        launch(nobody)
        val empty = File(app.cacheDir, "empty-upload.mp4").apply { writeBytes(ByteArray(0)) }
        val uploads = app.services.uploadCenter

        scenario.onActivity { uploads.enqueue(Uri.fromFile(empty), UploadSource.Files, null) }

        await { uploads.visibleJob?.phase is UploadPhase.Failed }
        compose.onNode(hasText("Upload failed")).assertIsDisplayed()
        compose.onNode(hasText("No Caps yet.")).assertIsDisplayed()
        app.services.pendingUploads.removeAll()
        empty.delete()
    }

    @Test
    fun aFolderOpensWithItsCapsAndBackReturnsToTheList() {
        launch()

        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).performClick()
        folder = LibraryKey("org_cap", LibraryScope.Personal, "folder_launch")
        heading("Launch").assertIsDisplayed()
        assertTrue(sent("folderId=folder_launch"))

        folder = null
        compose.onNode(hasContentDescription("Back")).performClick()
        chip("My Caps").assertIsDisplayed()
    }

    @Test
    fun aChangeOfWhoCanViewShowsAtOnceAndIsUndoneWhenTheServerRefuses() {
        val refusal = FixtureRelay.Hold()
        relay.refusal = refusal
        launch()
        val title = relay.capTitles.first()
        val before = isPublic(title)

        pressAndHold(title)
        compose.onNode(hasText(if (before) "Make private" else "Make public")).performClick()
        await { refusal.arrived }
        compose.onNode(card(title) and hasStateDescription(visibility(!before))).assertIsDisplayed()

        refusal.release()
        awaitToast(refused)
        compose.onNode(card(title) and hasStateDescription(visibility(before))).assertIsDisplayed()
    }

    @Test
    fun aChangeOfWhoCanViewThatIsSavedStays() {
        launch()
        val title = relay.capTitles.first()
        val before = isPublic(title)
        val toasts =
            mapOf(
                true to "Anyone with the link can view",
                false to "Only you and your team can view",
            )

        pressAndHold(title)
        compose.onNode(hasText(if (before) "Make private" else "Make public")).performClick()
        awaitToast(toasts.getValue(!before))
        compose.onNode(card(title) and hasStateDescription(visibility(!before))).assertIsDisplayed()

        pressAndHold(title)
        compose.onNode(hasText(if (before) "Make public" else "Make private")).performClick()
        awaitToast(toasts.getValue(before))
        compose.onNode(card(title) and hasStateDescription(visibility(before))).assertIsDisplayed()
    }

    @Test
    fun deleteAsksFirstAndRemovesTheCapOnceTheServerHasDeletedIt() {
        launch()
        val title = relay.capTitles.first()
        val question =
            "\u201C$title\u201D will be permanently deleted for everyone, " +
                "including its link, comments and analytics."

        pressAndHold(title)
        compose.onNode(hasText("Delete")).performClick()
        compose.onNode(hasText("Delete this Cap?")).assertIsDisplayed()
        compose.onNode(hasText(question)).assertIsDisplayed()
        compose.onNode(hasText("Delete Cap")).assertIsDisplayed()
        compose.onNode(hasText("Cancel")).performClick()
        compose.onNode(hasText("Delete this Cap?")).assertDoesNotExist()
        compose.onNode(card(title)).assertIsDisplayed()
        assertFalse(sent("DELETE "))

        pressAndHold(title)
        compose.onNode(hasText("Delete")).performClick()
        compose.onNode(hasText("Delete Cap")).performClick()
        awaitToast("Cap deleted")
        compose.onNode(card(title)).assertDoesNotExist()
        assertEquals(1, relay.requests.count { it.startsWith("DELETE /api/mobile/caps/") })
    }

    @Test
    fun theAddMenuListsWhatCanBeAddedAndOpensTheLoomSheet() {
        launch()

        compose.onNode(hasContentDescription("Add")).performClick()
        for (entry in
            listOf(
                "Record",
                "Upload from Photos",
                "Upload from Files",
                "Import from Loom",
                "New folder",
                "Open a Cap link",
            )) {
            compose
                .onNode(hasText(entry) and hasClickAction() and !isSelectable())
                .assertIsDisplayed()
        }

        compose.onNode(hasText("Import from Loom")).performClick()
        heading("Import from Loom").assertIsDisplayed()
        button("Cancel").performClick()
        chip("My Caps").assertIsDisplayed()
        heading("Import from Loom").assertDoesNotExist()
    }

    @Test
    fun aNewFolderIsNamedGivenAColourAndPutFirst() {
        relay.createsFolders = true
        launch()

        openFromTheAddMenu("New folder")
        compose.onNode(hasText("New folder") and isHeading()).assertIsDisplayed()
        button("Create").assertIsDisplayed().assertIsNotEnabled()
        field().performTextInput("Launch plans")
        compose
            .onNode(hasContentDescription("Red"))
            .performScrollTo()
            .assertIsDisplayed()
            .performClick()
            .assertIsSelected()
        button("Create").assertIsDisplayed().performClick()

        awaitToast("Folder created")
        compose.onNode(hasContentDescription("Launch plans folder, 0 Caps")).assertIsDisplayed()
        assertEquals(
            """{"name":"Launch plans","color":"red"}""",
            relay.bodies["POST /api/mobile/folders"],
        )
    }

    @Test
    fun aNewFolderShowsAtOnceInALibraryThatHadNone() {
        relay.listsFolders = false
        relay.createsFolders = true
        launch()
        compose.onNode(card(relay.capTitles.first())).assertIsDisplayed()

        openFromTheAddMenu("New folder")
        field().performTextInput("Launch plans")
        button("Create").assertIsDisplayed().performClick()

        awaitToast("Folder created")
        compose.onNode(hasContentDescription("Launch plans folder, 0 Caps")).assertIsDisplayed()
    }

    @Test
    fun cancellingWhileSavingKeepsTheCreatedFolderAndTheNextDraft() {
        val hold = FixtureRelay.Hold()
        relay.folderHold = hold
        relay.createsFolders = true
        launch()

        try {
            openFromTheAddMenu("New folder")
            field().performTextInput("Launch plans")
            button("Create").assertIsDisplayed().performClick()
            await { hold.arrived }
            button("Cancel").assertIsDisplayed().assertIsEnabled().performClick()
            heading("New folder").assertDoesNotExist()

            openFromTheAddMenu("New folder")
            field().performTextInput("Next draft")
            assertTrue(hold.isHolding)
        } finally {
            hold.release()
        }

        awaitToast("Folder created")
        compose.onNode(hasSetTextAction() and hasText("Next draft")).assertIsDisplayed()
        button("Cancel").performClick()
        compose.onNode(hasContentDescription("Launch plans folder, 0 Caps")).assertIsDisplayed()
    }

    @Test
    fun aFolderTheServerRefusesKeepsTheSheetAndSaysWhy() {
        val hold = FixtureRelay.Hold()
        relay.folderHold = hold
        launch()

        openFromTheAddMenu("New folder")
        field().performTextInput("Launch plans")
        button("Create").assertIsDisplayed().performClick()
        await { hold.arrived }
        val saving =
            SemanticsMatcher.keyIsDefined(SemanticsProperties.ProgressBarRangeInfo) and
                hasAnySibling(hasContentDescription("Cancel"))
        val heldName =
            compose.onNode(
                hasContentDescription("Folder name") and
                    hasText("Launch plans") and
                    !hasSetTextAction()
            )
        button("Create").assertDoesNotExist()
        compose.onNode(saving).assertIsDisplayed()
        heldName.assertIsDisplayed().assertIsFocused()
        heading("New folder").performTouchInput {
            swipeDown(startY = centerY, endY = centerY + 300.dp.toPx())
        }
        heldName.assertIsDisplayed().assertIsFocused()
        compose.onNode(saving).assertIsDisplayed()

        hold.release()
        compose
            .onNode(hasContentDescription("Error: " + CapApiError.NotFound.description))
            .assertIsDisplayed()
        assertTrue(sent("POST /api/mobile/folders"))
        button("Create").assertIsDisplayed()
        field().assertIsFocused()
        button("Cancel").assertIsDisplayed().performClick()
        chip("My Caps").assertIsDisplayed()
        compose.onNode(hasSetTextAction()).assertDoesNotExist()
    }

    @Test
    fun sortingByNamePutsTheAlphabeticallyFirstCapAtTheTop() {
        launch()
        val alphabetic = relay.capTitles.first { it.startsWith("An extremely long") }

        compose.onNode(hasText("Newest")).performClick()
        heading("Sort by").assertIsDisplayed()
        chip("Name, A to Z").performClick()

        compose.onNode(hasText("Sort by")).assertDoesNotExist()
        compose.onNode(hasText("Name, A to Z")).assertIsDisplayed()
        compose.onNode(card(alphabetic)).assertIsDisplayed()
    }

    @Test
    fun aCapLinkOpensTheCapAndAnythingElseIsRefused() {
        launch()

        openFromTheAddMenu("Open a Cap link")
        button("Open").assertIsDisplayed().assertIsNotEnabled()
        field().performTextInput("not a link")
        button("Open").assertIsDisplayed().performClick()
        compose
            .onNode(hasContentDescription("Error: That doesn't look like a Cap link."))
            .assertIsDisplayed()

        field().performTextReplacement("https://cap.so/s/cap_london")
        button("Open").assertIsDisplayed().performClick()
        lateinit var cap: CapDetailModel
        scenario.onActivity {
            cap =
                ViewModelProvider(it)[CapDetailModels::class.java].model(
                    Route.Cap("cap_london"),
                    checkNotNull(sessions.session),
                )
        }
        await { cap.content is CapDetailModel.Content.Loaded }
        compose.onNode(hasText("Walkthrough: the new Cap 0.6.2 editor")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Back")).performClick()
        chip("My Caps").assertIsDisplayed()
    }

    @Test
    fun pastingATimedReplyOpensThePlayerAndBackReturnsToTheFolder() {
        launch()
        compose.onNode(hasContentDescription("Launch folder, 4 Caps")).performClick()
        heading("Launch").assertIsDisplayed()
        openFromTheAddMenu("Open a Cap link")
        lateinit var models: CapDetailModels
        scenario.onActivity {
            models = ViewModelProvider(it)[CapDetailModels::class.java]
            it.getSystemService(ClipboardManager::class.java)
                .setPrimaryClip(
                    ClipData.newPlainText("Cap", "https://cap.so/s/cap_stress?t=8&reply=r2")
                )
        }
        compose.onNode(hasText("Paste")).performClick()
        val route = Route.Cap("cap_stress", startTime = 8.0, commentId = "r2")
        await { (models.player(route)?.currentTime ?: 0.0) >= 8.0 }
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        heading("Launch").assertIsDisplayed()
    }

    @Test
    fun aTimedIntentReplacesTheOpenLinkSheetWithoutSubmittingItsDraft() {
        launch()
        openFromTheAddMenu("Open a Cap link")
        field().performTextReplacement("cap_stress")
        lateinit var models: CapDetailModels
        scenario.onActivity {
            models = ViewModelProvider(it)[CapDetailModels::class.java]
            it.startActivity(
                Intent(
                    Intent.ACTION_VIEW,
                    Uri.parse("cap://s/cap_stress?t=8"),
                    it,
                    MainActivity::class.java,
                )
            )
        }
        val route = Route.Cap("cap_stress", startTime = 8.0)
        await { (models.player(route)?.currentTime ?: 0.0) >= 8.0 }
        compose.onNode(hasText("Paste")).assertDoesNotExist()
        assertTrue(models.player(Route.Cap("cap_stress")) == null)
        scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        chip("My Caps").assertIsDisplayed()
    }

    @Test
    fun anAccountWithNoCapsSaysSoAndOffersToAddAVideo() {
        launch(nobody)

        compose.onNode(hasText("No Caps yet.")).assertIsDisplayed()
        compose.onNode(hasText("Use Add to record or upload your first Cap.")).assertIsDisplayed()
        button("Add").assertIsDisplayed().performClick()
        compose
            .onNode(hasText("Record") and hasClickAction() and !isSelectable())
            .assertIsDisplayed()
        compose.onNode(hasText("Upload from Files")).assertIsDisplayed()
    }
}
