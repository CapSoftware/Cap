package so.cap.mobile

import android.content.Intent
import android.net.Uri
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsFocused
import androidx.compose.ui.test.assertIsNotFocused
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasScrollToNodeAction
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createEmptyComposeRule
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeRight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.espresso.Espresso
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.util.UUID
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
import so.cap.mobile.app.SessionHolder
import so.cap.mobile.features.cap.CapDetailModel
import so.cap.mobile.features.cap.CapDetailModels

@RunWith(AndroidJUnit4::class)
class CapSocialTest {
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
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
    }

    @After
    fun closeTheApp() {
        scenario?.close()
        relay.close()
        app.services.vault.clear()
        runBlocking { app.services.cache.removeAll() }
    }

    private fun open(id: String, commentId: String? = null): CapDetailModel {
        val link = Uri.parse("cap://s/$id").buildUpon()
        if (commentId != null) link.appendQueryParameter("comment", commentId)
        scenario =
            ActivityScenario.launch<MainActivity>(
                    Intent(Intent.ACTION_VIEW, link.build())
                        .setClass(app, MainActivity::class.java)
                        .putExtra(LaunchArguments.API_BASE_URL, relay.origin)
                        .putExtra(LaunchArguments.DEBUG_SESSION, richie)
                )
                .onActivity {
                    models = ViewModelProvider(it)[CapDetailModels::class.java]
                    sessions = ViewModelProvider(it)[SessionHolder::class.java]
                }
        await { sessions.session != null }
        lateinit var model: CapDetailModel
        checkNotNull(scenario).onActivity {
            model =
                models.model(Route.Cap(id, commentId = commentId), checkNotNull(sessions.session))
        }
        await { model.detail != null }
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

    private val isPlaced = SemanticsMatcher("is placed") { it.layoutInfo.isPlaced }

    /**
     * Brings a row out whole: clear of the tabs that stay at the top of the list, and of its end.
     */
    private fun reveal(matcher: SemanticsMatcher) {
        val list = compose.onNode(hasScrollToNodeAction())
        list.performScrollToNode(matcher and isPlaced)
        val row = compose.onAllNodes(matcher and isPlaced).onFirst().fetchSemanticsNode()
        val frame = list.fetchSemanticsNode().boundsInRoot
        val top = row.positionInRoot.y - frame.top - with(compose.density) { 72.dp.toPx() }
        val bottom = row.positionInRoot.y + row.size.height - frame.bottom
        val by = if (top < 0) top else maxOf(bottom, 0f)
        list.performSemanticsAction(SemanticsActions.ScrollBy) { it(0f, by) }
    }

    private fun newestFirst() {
        reveal(hasContentDescription("Sort comments, Video order"))
        compose.onNode(hasContentDescription("Sort comments, Video order")).performClick()
        compose.onNode(hasText("Newest first")).performClick()
    }

    private fun send(text: String) {
        compose.onNode(hasSetTextAction()).performTextInput(text)
        Espresso.closeSoftKeyboard()
        compose.onNode(hasContentDescription("Send comment")).performClick()
    }

    @Test
    fun aPostedCommentShowsAsSendingUntilTheServerHasIt() {
        val hold = FixtureRelay.Hold()
        relay.commentHold = hold
        val model = open("cap_london")
        newestFirst()
        val text = "Posted from the device test ${UUID.randomUUID()}"

        send(text)
        await { hold.isHolding }
        reveal(hasText(text) and hasText("Sending…"))
        compose.onNode(hasText(text) and hasText("Sending…")).assertIsDisplayed()

        hold.release()
        await { model.pendingCommentIds.isEmpty() }
        reveal(hasText(text) and hasText("Just now"))
        compose.onNode(hasText(text) and hasText("Just now")).assertIsDisplayed()
        assertTrue(relay.bodies.values.any { text in it })
    }

    @Test
    fun aReplyJoinsTheThreadItAnswers() {
        val model = open("cap_london")
        val text = "Reply from the device test ${UUID.randomUUID()}"

        reveal(hasContentDescription("Reply to Ana Ortiz"))
        compose.onNode(hasContentDescription("Reply to Ana Ortiz")).performClick()
        compose.onNode(hasText("Replying to Ana Ortiz")).assertIsDisplayed()
        compose.onNode(hasSetTextAction()).performTextInput(text)
        Espresso.closeSoftKeyboard()
        compose.onNode(hasContentDescription("Send reply")).performClick()
        await { model.pendingCommentIds.isEmpty() }

        val thread = model.threads.single { it.id == "c3" }
        assertTrue(thread.replies.any { it.content == text })
        assertTrue(relay.bodies.values.any { text in it && "\"parentCommentId\":\"c3\"" in it })
        val more = compose.onAllNodes(hasText("more repl", substring = true)).fetchSemanticsNodes()
        if (more.isNotEmpty()) {
            reveal(hasText("more repl", substring = true))
            compose.onNode(hasText("more repl", substring = true)).performClick()
        }
        reveal(hasText(text))
        compose.onNode(hasText(text)).assertIsDisplayed()
    }

    @Test
    fun comingBackToCommentsAfterAReplyDoesNotAskForAnother() {
        val model = open("cap_london")
        reveal(hasContentDescription("Reply to Ana Ortiz"))
        compose.onNode(hasContentDescription("Reply to Ana Ortiz")).performClick()
        compose.onNode(hasSetTextAction()).assertIsFocused()
        compose.onNode(hasSetTextAction()).performTextInput("Once ${UUID.randomUUID()}")
        compose.onNode(hasContentDescription("Send reply")).performClick()
        await { model.pendingCommentIds.isEmpty() }

        checkNotNull(scenario).onActivity { model.section = CapDetailModel.Section.Transcript }
        compose.waitForIdle()
        checkNotNull(scenario).onActivity { model.section = CapDetailModel.Section.Comments }

        compose.onNode(hasSetTextAction()).assertIsNotFocused()
    }

    @Test
    fun aSentCommentIsInViewWithoutLookingForIt() {
        open("cap_london")
        val text = "Seen ${UUID.randomUUID()}"

        compose.onNode(hasSetTextAction()).performTextInput(text)
        compose.onNode(hasContentDescription("Send comment")).performClick()

        compose.onNode(hasText(text)).assertIsDisplayed()
    }

    @Test
    fun aCommentPastTheEndOpensPausedAndPinsTheDraftInsideTheVideo() {
        val route = Route.Cap("cap_london", commentId = "c3")
        val model = open(route.id, route.commentId)
        await {
            models.player(route)?.let { it.mediaDuration != null && it.currentTime > 0.0 } == true
        }
        val player = checkNotNull(models.player(route))
        checkNotNull(scenario).onActivity { assertFalse(player.player.playWhenReady) }
        val end = checkNotNull(player.mediaDuration)
        assertTrue(player.currentTime in end - 1..end)
        assertEquals(72.0, checkNotNull(model.threads.single { it.id == "c3" }.root.timestamp), 0.0)

        compose.onNode(hasSetTextAction()).performTextInput("At the end")
        assertTrue(checkNotNull(model.composerTimestamp) in end - 1..end)
    }

    @Test
    fun aRestoredDraftCannotKeepAnInvalidPinOrRegainARemovedOne() {
        val route = Route.Cap("cap_london")
        val model = open(route.id)
        await { models.player(route)?.mediaDuration != null }
        val end = checkNotNull(checkNotNull(models.player(route)).mediaDuration)
        checkNotNull(scenario).onActivity {
            model.draft = "Keep this draft"
            model.composerTimestamp = end + 60
        }
        compose.waitForIdle()
        assertEquals(end, checkNotNull(model.composerTimestamp), 0.0)
        compose.onNode(hasContentDescription("Pinned to", substring = true)).performClick()
        checkNotNull(scenario).onActivity {
            checkNotNull(models.player(route)).seek(4.0, play = false)
        }
        compose.waitForIdle()
        assertNull(model.composerTimestamp)
        assertEquals("Keep this draft", model.draft)
    }

    @Test
    fun aLinkToALateReplyShowsItAndKeepsItsThreadOpen() {
        relay.extraReplies = mapOf("c3" to 8)
        val model = open("cap_london")
        await { model.threads.single { it.id == "c3" }.replies.any { it.id == "relay_reply_8" } }

        checkNotNull(scenario).onActivity { model.highlightedCommentId = "relay_reply_8" }
        compose.mainClock.advanceTimeUntil(HIGHLIGHT_TIMEOUT_MILLIS) {
            model.highlightedCommentId == null
        }

        compose.onNode(hasText("Relay reply 8")).assertIsDisplayed()
    }

    @Test
    fun aDeletedCommentGoesAtOnceAndCanBeBroughtBack() {
        val model = open("cap_london")
        newestFirst()
        val text = "Delete me ${UUID.randomUUID()}"
        send(text)
        await { model.pendingCommentIds.isEmpty() }

        reveal(hasText(text))
        compose.onNode(hasText(text)).performTouchInput {
            longClick(bottomCenter - Offset(0f, 12.dp.toPx()))
        }
        compose.onNode(hasText("Delete")).performClick()
        compose.onNode(hasText(text)).assertDoesNotExist()
        compose.onNode(hasText("Undo") and hasClickAction()).performClick()

        reveal(hasText(text))
        compose.onNode(hasText(text)).assertIsDisplayed()
        assertTrue(relay.requests.none { it.startsWith("DELETE /api/mobile/comments/") })
    }

    @Test
    fun aSentCommentCanBeTakenBack() {
        val model = open("cap_london")
        newestFirst()
        val text = "Too soon ${UUID.randomUUID()}"
        send(text)
        await { model.pendingCommentIds.isEmpty() }

        reveal(hasText("Undo"))
        compose.onNode(hasText("Undo") and hasClickAction()).performClick()
        await { relay.requests.any { it.startsWith("DELETE /api/mobile/comments/") } }

        assertTrue(model.threads.none { it.root.content == text })
        compose.onNode(hasSetTextAction() and hasText(text)).assertIsDisplayed()
    }

    @Test
    fun swipingACommentRepliesToIt() {
        val model = open("cap_london")
        val comment = model.threads.single { it.id == "c3" }.root

        reveal(hasText(comment.content))
        compose.onNode(hasText(comment.content)).performTouchInput { swipeRight() }

        compose.waitForIdle()
        assertEquals("c3", model.replyingTo?.id)
        compose.onNode(hasText("Replying to Ana Ortiz")).assertIsDisplayed()
    }

    @Test
    fun oneTapReactsAndHoldingOffersTheRest() {
        val model = open("cap_london")
        fun count(emoji: String) =
            model.reactionCounts.firstOrNull { it.emoji == emoji }?.count ?: 0
        val usual = model.favouriteReaction
        val other = if (usual == "😮") "🙌" else "😮"
        val usuals = count(usual)
        val others = count(other)

        compose.onNode(hasContentDescription("React with $usual")).performClick()
        await { model.pendingCommentIds.isEmpty() }
        assertEquals(usuals + 1, count(usual))

        compose.onNode(hasContentDescription("React with $usual")).performTouchInput { longClick() }
        compose.onNode(hasContentDescription("React with $other")).performClick()
        await { model.pendingCommentIds.isEmpty() }

        assertEquals(others + 1, count(other))
        assertEquals(other, model.favouriteReaction)
        assertTrue(
            relay.requests.any { it.startsWith("POST /api/mobile/caps/cap_london/reactions") }
        )
        assertTrue(relay.bodies.values.any { other in it })
    }

    private fun openTranscript(id: String): CapDetailModel {
        val model = open(id)
        reveal(hasText("Transcript") and hasClickAction())
        compose.onNode(hasText("Transcript") and hasClickAction()).performClick()
        await { model.transcript is CapDetailModel.Transcript.Loaded }
        return model
    }

    @Test
    fun searchingTheTranscriptKeepsOnlyMatchingSentences() {
        openTranscript("cap_london")
        val opening = "The first thing you'll notice is the timeline."
        reveal(hasText(opening, substring = true))

        compose.onNode(hasSetTextAction()).performTextInput("ZOOM handles")
        Espresso.closeSoftKeyboard()

        compose.onNode(hasText("1 match")).assertIsDisplayed()
        compose.onNode(hasText("Next up are the new zoom handles.")).assertIsDisplayed()
        compose.onNode(hasText(opening, substring = true)).assertDoesNotExist()
    }

    @Test
    fun holdingASentenceSelectsItAndOffersToCopy() {
        openTranscript("cap_london")
        val opening = "The first thing you'll notice is the timeline."
        reveal(hasText(opening, substring = true))

        compose.onNode(hasText(opening, substring = true)).performTouchInput { longClick() }

        compose.onNode(hasText("1 sentence")).assertIsDisplayed()
        compose.onNode(hasText("Copy with times")).assertIsDisplayed()
        compose.onNode(hasContentDescription("Clear selection")).performClick()
        compose.onNode(hasText("1 sentence")).assertDoesNotExist()
    }

    @Test
    fun tappingAChapterPlaysFromIt() {
        open("cap_stress")
        val route = Route.Cap("cap_stress")
        await { models.player(route)?.mediaDuration != null }
        val player = checkNotNull(models.player(route))

        reveal(hasText("Summary") and hasClickAction())
        compose.onNode(hasText("Summary") and hasClickAction()).performClick()
        reveal(hasContentDescription("Billing, at 0:48"))
        compose.onNode(hasContentDescription("Billing, at 0:48")).performClick()

        await { player.currentTime >= 48.0 }
        assertTrue(player.currentTime < 50.0)
    }

    @Test
    fun aFailedSendStaysInPlaceWithAWayToTryAgain() {
        relay.refusesComments = true
        val model = open("cap_london")
        val text = "Not yet ${UUID.randomUUID()}"

        send(text)
        await { CapDetailModel.Delivery.Failed in model.deliveries.values }
        reveal(hasText(text))
        compose.onNode(hasText(text) and hasText("Not sent")).assertIsDisplayed()

        relay.refusesComments = false
        compose.onNode(hasText("Try again")).performClick()
        await { model.deliveries.isEmpty() }
        assertTrue(model.threads.any { it.root.content == text })
    }
}

private const val HIGHLIGHT_TIMEOUT_MILLIS = 10_000L
