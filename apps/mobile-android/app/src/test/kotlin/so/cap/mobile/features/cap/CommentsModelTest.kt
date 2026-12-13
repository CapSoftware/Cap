package so.cap.mobile.features.cap

import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapId
import so.cap.kit.ShareTarget
import so.cap.kit.SnapshotCache
import so.cap.kit.TimelineMarkers
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.HeldReply
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.RecordedRequest
import so.cap.mobile.app.Reply
import so.cap.mobile.app.Samples
import so.cap.mobile.app.SessionModel
import so.cap.mobile.features.cap.CapDetailModel.CommentOrder
import so.cap.mobile.features.cap.CapDetailModel.Section
import so.cap.mobile.features.cap.CapDetailModelTest.Companion.detail

class CommentsModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private var server: ApiServer? = null
    private lateinit var session: SessionModel
    private lateinit var api: CapApi

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun model(
        target: ShareTarget = ShareTarget(checkNotNull(CapId.parse("cap_a"))),
        page: CoroutineScope = clock.scope,
        edits: CommentEdits = CommentEdits(),
        handler: (RecordedRequest) -> Reply,
    ): CapDetailModel {
        val started = ApiServer(handler)
        server = started
        api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        session = SessionModel(api, SnapshotCache(folder.root), Samples.richie, clock.scope)
        return CapDetailModel(target, api, OkHttpClient(), session, page, edits)
    }

    private fun reopened(edits: CommentEdits): CapDetailModel {
        val target = ShareTarget(checkNotNull(CapId.parse("cap_a")))
        return CapDetailModel(target, api, OkHttpClient(), session, clock.scope, edits)
    }

    private fun serving(
        comments: List<String> = emptyList(),
        viewer: String = "{}",
        post: (RecordedRequest) -> Reply = { json("{}", status = 500) },
    ): (RecordedRequest) -> Reply = { request ->
        when {
            request.method == "POST" -> post(request)
            request.path.endsWith("/playback") -> json("{}", status = 404)
            else ->
                json(
                    detail(
                        Samples.cap("cap_a"),
                        viewer = viewer,
                        comments = comments.joinToString(",", "[", "]"),
                    )
                )
        }
    }

    @Test
    fun commentsSortOldestNewestOrByTheirMoment() = runBlocking {
        val model =
            model(
                handler =
                    serving(
                        listOf(
                            comment("early", minute = 1, at = 40.0),
                            comment("middle", minute = 2),
                            comment("late", minute = 3, at = 5.0),
                            comment("reply", minute = 4, parent = "early"),
                        )
                    )
            )
        model.load().join()

        assertEquals(4, model.threadedCommentCount)
        assertEquals(listOf("early", "middle", "late"), model.orderedThreads.map { it.id })
        model.commentOrder = CommentOrder.Newest
        assertEquals(listOf("late", "middle", "early"), model.orderedThreads.map { it.id })
        model.commentOrder = CommentOrder.Video
        assertEquals(listOf("late", "early", "middle"), model.orderedThreads.map { it.id })
    }

    @Test
    fun commentsTurnedOffByTheOwnerLeaveNoCommentsSection() = runBlocking {
        val open = model(handler = serving(emptyList()))
        open.load().join()
        assertTrue(Section.Comments in open.sections)
        server?.close()

        val closed =
            model(
                handler = serving(emptyList(), viewer = """{"settings":{"disableComments":true}}""")
            )
        closed.load().join()
        assertTrue(Section.Comments !in closed.sections)
    }

    private fun posts() = checkNotNull(server).requests.filter { it.method == "POST" }

    @Test
    fun aSentCommentShowsAsSendingUntilTheServerHasIt() = runBlocking {
        val held =
            HeldReply(json(comment("c_new", content = "Hello", at = 12.5, author = "user_richie")))
        val model = model(handler = serving(post = { held.answer() }))
        model.load().join()
        model.draft = "  Hello \n"
        model.composerTimestamp = 12.5

        val send = checkNotNull(model.sendComment())
        held.arrived.await()
        val local = model.threads.single().root
        assertTrue(local.id.startsWith("local-"))
        assertEquals("Hello", local.content)
        assertEquals("user_richie", local.author.id)
        assertEquals(setOf(local.id), model.pendingCommentIds)
        assertTrue(model.isSendingComment)
        assertEquals("", model.draft)
        assertNull(model.composerTimestamp)
        assertNull(model.sendComment())

        held.release.complete(Unit)
        send.join()
        assertEquals(listOf("c_new"), model.threads.map { it.id })
        assertTrue(model.pendingCommentIds.isEmpty())
        assertFalse(model.isSendingComment)
        assertEquals("/api/mobile/caps/cap_a/comments", posts().single().path)
        assertEquals("""{"content":"Hello","timestamp":12.5}""", posts().single().body)
    }

    @Test
    fun aFailedSendPutsTheDraftAndItsMomentBack() = runBlocking {
        val model = model(handler = serving())
        model.load().join()
        model.draft = "Hello"
        model.composerTimestamp = 12.5

        checkNotNull(model.sendComment()).join()

        assertEquals("Hello", model.draft)
        assertEquals(12.5, checkNotNull(model.composerTimestamp), 0.0)
        assertTrue(model.threads.isEmpty())
        assertTrue(model.pendingCommentIds.isEmpty())
        assertEquals(CapApiError.Server(500).description, session.toasts.current.value?.message)
    }

    @Test
    fun aFailedSendKeepsWhatWasTypedWhileItWasSending() = runBlocking {
        val held = HeldReply(json("{}", status = 500))
        val model = model(handler = serving(listOf(comment("c1")), post = { held.answer() }))
        model.load().join()
        model.draft = "First"
        model.composerTimestamp = 12.5

        val send = checkNotNull(model.sendComment())
        held.arrived.await()
        val parent = model.threads.first { it.id == "c1" }.root
        model.startReply(parent)
        model.draft = "Second"
        held.release.complete(Unit)
        send.join()

        assertEquals("Second", model.draft)
        assertEquals(parent, model.replyingTo)
        assertNull(model.composerTimestamp)
        assertEquals(listOf("c1"), model.threads.map { it.id })
        assertEquals(CapApiError.Server(500).description, session.toasts.current.value?.message)
    }

    @Test
    fun aFailedReplyDoesNotReplaceANewPin() = runBlocking {
        val held = HeldReply(json("{}", status = 500))
        val model = model(handler = serving(listOf(comment("c1")), post = { held.answer() }))
        model.load().join()
        model.startReply(model.threads.single().root)
        model.draft = "Thanks"
        val send = checkNotNull(model.sendComment())
        held.arrived.await()
        model.beginComposing(23.5)
        held.release.complete(Unit)
        send.join()

        assertEquals("", model.draft)
        assertNull(model.replyingTo)
        assertEquals(23.5, checkNotNull(model.composerTimestamp), 0.0)
    }

    @Test
    fun switchingDraftsKeepsTheNewReplyAndOnlySendsTheChosenComment() = runBlocking {
        val held = HeldReply(json("{}", status = 500))
        val first = AtomicBoolean(true)
        val model =
            model(
                handler =
                    serving(listOf(comment("c1"))) {
                        if (first.getAndSet(false)) held.answer()
                        else json(comment("created", content = "First", at = 12.5))
                    }
            )
        model.load().join()
        val parent = model.threads.single().root
        model.draft = "First"
        model.composerTimestamp = 12.5
        val send = checkNotNull(model.sendComment())
        held.arrived.await()
        model.beginComposing(30.0)
        model.startReply(parent)
        model.draft = "Second"
        held.release.complete(Unit)
        send.join()

        assertTrue(model.hasOtherDraft)
        assertEquals(1, commentThreadIndex(model, "c1"))
        model.switchDraft()
        assertEquals("First", model.draft)
        assertNull(model.replyingTo)
        assertEquals(12.5, checkNotNull(model.composerTimestamp), 0.0)
        assertEquals(1, posts().size)

        checkNotNull(model.sendComment()).join()
        assertEquals(2, posts().size)
        assertEquals("""{"content":"First","timestamp":12.5}""", posts().last().body)
        model.switchDraft()
        assertEquals("Second", model.draft)
        assertEquals(parent, model.replyingTo)
        assertEquals(30.0, checkNotNull(model.composerTimestamp), 0.0)
        assertFalse(model.hasOtherDraft)
        assertEquals(0, commentThreadIndex(model, "c1"))
        assertEquals(2, posts().size)
    }

    @Test
    fun twoFailuresKeepBothDraftsAndTheNewReplySelection() = runBlocking {
        val first = HeldReply(json("{}", status = 500))
        val second = HeldReply(json("{}", status = 500))
        val sendingFirst = AtomicBoolean(true)
        val model =
            model(
                handler =
                    serving(listOf(comment("c1"), comment("c2"))) {
                        if (sendingFirst.getAndSet(false)) first.answer() else second.answer()
                    }
            )
        model.load().join()
        model.startReply(model.threads.first { it.id == "c1" }.root)
        model.draft = "First"
        val reply = checkNotNull(model.sendComment())
        first.arrived.await()
        model.draft = "Second"
        first.release.complete(Unit)
        reply.join()

        val send = checkNotNull(model.sendComment())
        second.arrived.await()
        model.startReply(model.threads.first { it.id == "c2" }.root)
        model.switchDraft()
        second.release.complete(Unit)
        send.join()

        assertEquals("", model.draft)
        assertEquals("c2", model.replyingTo?.id)
        model.switchDraft()
        assertEquals("First", model.draft)
        assertEquals("c1", model.replyingTo?.id)
        assertNull(model.composerTimestamp)
        model.switchDraft()
        assertEquals("Second", model.draft)
        assertNull(model.replyingTo)
        model.switchDraft()
        assertEquals("", model.draft)
        assertEquals("c2", model.replyingTo?.id)
        assertEquals(2, posts().size)

        model.switchDraft()
        checkNotNull(model.sendComment()).join()
        assertEquals(3, posts().size)
        assertEquals(
            """{"content":"First","timestamp":null,"parentCommentId":"c1"}""",
            posts().last().body,
        )
        assertEquals("First", model.draft)
        assertEquals("c1", model.replyingTo?.id)
    }

    @Test
    fun aRefreshThatAlreadyHasTheSentCommentShowsItOnce() = runBlocking {
        val sent = comment("c_new", content = "Hello", author = "user_richie")
        val served = CopyOnWriteArrayList<String>()
        val held = HeldReply(json(sent))
        val model =
            model(
                handler = { request ->
                    if (request.method == "POST") held.answer() else serving(served)(request)
                }
            )
        model.load().join()
        model.draft = "Hello"

        val send = checkNotNull(model.sendComment())
        held.arrived.await()
        served += sent
        model.refresh().join()
        held.release.complete(Unit)
        send.join()

        assertEquals(listOf("c_new"), checkNotNull(model.detail).comments.map { it.id })
        assertTrue(model.pendingCommentIds.isEmpty())
    }

    @Test
    fun aBlankDraftIsNotSentAndALongOneIsCut() = runBlocking {
        val model = model(handler = serving(post = { json(comment("c_new")) }))
        model.load().join()
        model.draft = " \n "
        assertNull(model.sendComment())

        model.draft = "x".repeat(2100)
        checkNotNull(model.sendComment()).join()
        assertEquals(
            """{"content":"${"x".repeat(2000)}","timestamp":null}""",
            posts().single().body,
        )
    }

    @Test
    fun cuttingALongCommentNeverSplitsAnEmoji() = runBlocking {
        val model = model(handler = serving(post = { json(comment("c_new")) }))
        model.load().join()
        model.draft = "x".repeat(1999) + "\uD83D\uDE00"

        checkNotNull(model.sendComment()).join()

        assertEquals(
            """{"content":"${"x".repeat(1999)}","timestamp":null}""",
            posts().single().body,
        )
    }

    @Test
    fun composingPinsTheMomentOnceAndNeverTheVeryStart() = runBlocking {
        val model = model(handler = serving())
        model.load().join()

        model.beginComposing(0.3)
        assertNull(model.composerTimestamp)
        model.beginComposing(10.0)
        assertEquals(10.0, checkNotNull(model.composerTimestamp), 0.0)
        model.beginComposing(20.0)
        assertEquals(10.0, checkNotNull(model.composerTimestamp), 0.0)
        assertNull(model.feedbackTimestamp(0.5))
    }

    @Test
    fun aScreenshotIsNeverPinnedToAMoment() = runBlocking {
        val model = model(handler = serving(viewer = """{"isScreenshot":true}"""))
        model.load().join()

        model.beginComposing(10.0)

        assertNull(model.composerTimestamp)
    }

    @Test
    fun aReplyNamesItsParentHasNoMomentAndHighlightsTheReply() = runBlocking {
        val model =
            model(
                handler =
                    serving(
                        listOf(comment("c1", at = 30.0)),
                        post = { json(comment("c_new", content = "Thanks", parent = "c1")) },
                    )
            )
        model.load().join()
        model.startReply(model.threads.single().root)
        model.composerTimestamp = 12.5
        model.draft = "Thanks"

        checkNotNull(model.sendComment()).join()

        assertEquals(
            """{"content":"Thanks","timestamp":null,"parentCommentId":"c1"}""",
            posts().single().body,
        )
        assertEquals(listOf("c_new"), model.threads.single().replies.map { it.id })
        assertEquals("c_new", model.highlightedCommentId)
        assertNull(model.replyingTo)
        assertNull(model.composerTimestamp)
    }

    @Test
    fun aFailedReplyStillAnswersTheSameComment() = runBlocking {
        val model = model(handler = serving(listOf(comment("c1"))))
        model.load().join()
        val parent = model.threads.single().root
        model.startReply(parent)
        model.draft = "Thanks"

        checkNotNull(model.sendComment()).join()

        assertEquals(parent, model.replyingTo)
        assertEquals("Thanks", model.draft)
        assertTrue(model.threads.single().replies.isEmpty())
    }

    @Test
    fun cancellingAReplyMakesTheNextCommentTopLevel() = runBlocking {
        val model = model(handler = serving(listOf(comment("c1"))))
        model.load().join()
        model.startReply(model.threads.single().root)

        model.cancelReply()

        assertNull(model.replyingTo)
    }

    @Test
    fun aLinkToACommentHighlightsIt() = runBlocking {
        val model =
            model(target = ShareTarget(checkNotNull(CapId.parse("cap_a")), commentId = "c1")) {
                json("{}", status = 404)
            }

        assertEquals("c1", model.highlightedCommentId)
    }

    @Test
    fun deletingACommentTakesItsRepliesWithIt() = runBlocking {
        val model = model { request ->
            if (request.method == "DELETE") json("""{"success":true}""")
            else
                serving(
                    listOf(
                        comment("c1", author = "user_richie"),
                        comment("c1r", parent = "c1", minute = 1),
                        comment("c2", minute = 2),
                    )
                )(request)
        }
        model.load().join()

        checkNotNull(model.deleteComment(model.threads.first().root)).join()

        assertEquals(listOf("c2"), model.detail?.comments?.map { it.id })
        assertEquals(1, checkNotNull(server).count("DELETE", "/api/mobile/comments/c1"))
        assertEquals("Comment deleted", session.toasts.current.value?.message)
    }

    @Test
    fun aRefreshFromBeforeADeleteDoesNotBringTheCommentBack() = runBlocking {
        val comments = listOf(comment("c1", author = "user_richie"), comment("c2", minute = 2))
        val stale =
            HeldReply(
                json(detail(Samples.cap("cap_a"), comments = comments.joinToString(",", "[", "]")))
            )
        val holding = AtomicBoolean(false)
        val model = model { request ->
            when {
                request.method == "DELETE" -> json("""{"success":true}""")
                holding.get() && request.path == "/api/mobile/caps/cap_a" -> stale.answer()
                else -> serving(comments)(request)
            }
        }
        model.load().join()
        holding.set(true)

        val refresh = model.refresh()
        stale.arrived.await()
        checkNotNull(model.deleteComment(model.threads.first().root)).join()
        stale.release.complete(Unit)
        refresh.join()

        assertEquals(listOf("c2"), model.detail?.comments?.map { it.id })
    }

    @Test
    fun aRefreshFromBeforeASendKeepsTheSentComment() = runBlocking {
        val stale = HeldReply(json(detail(Samples.cap("cap_a"), comments = "[]")))
        val holding = AtomicBoolean(false)
        val model = model { request ->
            when {
                request.method == "POST" ->
                    json(comment("c_new", content = "Hello", author = "user_richie"))
                holding.get() && request.path == "/api/mobile/caps/cap_a" -> stale.answer()
                else -> serving()(request)
            }
        }
        model.load().join()
        holding.set(true)

        val refresh = model.refresh()
        stale.arrived.await()
        model.draft = "Hello"
        checkNotNull(model.sendComment()).join()
        stale.release.complete(Unit)
        refresh.join()

        assertEquals(listOf("c_new"), model.detail?.comments?.map { it.id })
    }

    @Test
    fun aRefreshWhileACommentSendsKeepsItsPlaceholder() = runBlocking {
        val held = HeldReply(json(comment("c_new", content = "Hello", author = "user_richie")))
        val model = model(handler = serving(post = { held.answer() }))
        model.load().join()
        model.draft = "Hello"
        val send = checkNotNull(model.sendComment())
        held.arrived.await()

        model.refresh().join()
        assertEquals(model.pendingCommentIds, model.threads.map { it.id }.toSet())
        assertEquals(1, model.pendingCommentIds.size)

        held.release.complete(Unit)
        send.join()
        assertEquals(listOf("c_new"), model.threads.map { it.id })
    }

    private fun leavablePage() = CoroutineScope(clock.scope.coroutineContext + SupervisorJob())

    @Test
    fun aCommentSentJustBeforeLeavingTheCapStillSends() = runBlocking {
        val held = HeldReply(json(comment("c_new", content = "Hello", author = "user_richie")))
        val page = leavablePage()
        val model = model(page = page, handler = serving(post = { held.answer() }))
        model.load().join()
        model.draft = "Hello"
        val send = checkNotNull(model.sendComment())
        held.arrived.await()

        page.cancel()
        held.release.complete(Unit)
        send.join()

        assertFalse(send.isCancelled)
        assertEquals(1, posts().size)
        assertNull(session.toasts.current.value)
    }

    @Test
    fun aRefusedCommentSentJustBeforeLeavingTheCapStillSaysSo() = runBlocking {
        val held = HeldReply(json("{}", status = 500))
        val page = leavablePage()
        val model = model(page = page, handler = serving(post = { held.answer() }))
        model.load().join()
        model.draft = "Hello"
        val send = checkNotNull(model.sendComment())
        held.arrived.await()

        page.cancel()
        held.release.complete(Unit)
        send.join()

        assertEquals(CapApiError.Server(500).description, session.toasts.current.value?.message)
    }

    @Test
    fun aReactionJustBeforeLeavingTheCapStillSends() = runBlocking {
        val held = HeldReply(json(comment("r_new", type = "emoji", content = "😂", at = 20.0)))
        val page = leavablePage()
        val model = model(page = page, handler = serving(post = { held.answer() }))
        model.load().join()
        val react = checkNotNull(model.react("😂", 20.0))
        held.arrived.await()

        page.cancel()
        held.release.complete(Unit)
        react.join()

        assertFalse(react.isCancelled)
        assertNull(session.toasts.current.value)
    }

    @Test
    fun aDeleteJustBeforeLeavingTheCapStillFinishes() = runBlocking {
        val held = HeldReply(json("""{"success":true}"""))
        val page = leavablePage()
        val model =
            model(page = page) { request ->
                if (request.method == "DELETE") held.answer()
                else serving(listOf(comment("c1", author = "user_richie")))(request)
            }
        model.load().join()
        val delete = checkNotNull(model.deleteComment(model.threads.single().root))
        held.arrived.await()

        page.cancel()
        held.release.complete(Unit)
        delete.join()

        assertFalse(delete.isCancelled)
        assertEquals("Comment deleted", session.toasts.current.value?.message)
    }

    @Test
    fun aCommentSentBeforeReopeningTheCapShowsOnTheReopenedPage() = runBlocking {
        val held = HeldReply(json(comment("c_new", content = "Hello", author = "user_richie")))
        val edits = CommentEdits()
        val page = leavablePage()
        val model = model(page = page, edits = edits, handler = serving(post = { held.answer() }))
        model.load().join()
        model.draft = "Hello"
        val send = checkNotNull(model.sendComment())
        held.arrived.await()
        page.cancel()

        val reopened = reopened(edits)
        reopened.load().join()
        assertTrue(reopened.threads.isEmpty())
        held.release.complete(Unit)
        send.join()

        assertEquals(listOf("c_new"), reopened.detail?.comments?.map { it.id })
    }

    @Test
    fun aDeleteFinishingAfterReopeningTheCapRemovesTheCommentThere() = runBlocking {
        val held = HeldReply(json("""{"success":true}"""))
        val edits = CommentEdits()
        val page = leavablePage()
        val comments = listOf(comment("c1", author = "user_richie"), comment("c2", minute = 2))
        val model =
            model(page = page, edits = edits) { request ->
                if (request.method == "DELETE") held.answer() else serving(comments)(request)
            }
        model.load().join()
        val delete = checkNotNull(model.deleteComment(model.threads.first().root))
        held.arrived.await()
        page.cancel()

        val reopened = reopened(edits)
        reopened.load().join()
        held.release.complete(Unit)
        delete.join()

        assertEquals(listOf("c2"), reopened.detail?.comments?.map { it.id })
    }

    @Test
    fun aCommentDeletedOnTheReopenedPageStaysGoneWhenItsSendAnswers() = runBlocking {
        val held = HeldReply(json(comment("c_new", content = "Hello", author = "user_richie")))
        val edits = CommentEdits()
        val page = leavablePage()
        val saved = listOf(comment("c_new", content = "Hello", author = "user_richie"))
        val model =
            model(page = page, edits = edits) { request ->
                when (request.method) {
                    "POST" -> held.answer()
                    "DELETE" -> json("""{"success":true}""")
                    else -> serving(saved)(request)
                }
            }
        model.load().join()
        model.draft = "Hello"
        val send = checkNotNull(model.sendComment())
        held.arrived.await()
        page.cancel()

        val reopened = reopened(edits)
        reopened.load().join()
        checkNotNull(reopened.deleteComment(reopened.threads.single().root)).join()
        held.release.complete(Unit)
        send.join()

        assertTrue(checkNotNull(reopened.detail).comments.isEmpty())
    }

    @Test
    fun aReplyAnsweringAfterItsParentIsDeletedStaysHidden() = runBlocking {
        val held = HeldReply(json(comment("c_reply", content = "Thanks", parent = "c1")))
        val model = model { request ->
            when (request.method) {
                "POST" -> held.answer()
                "DELETE" -> json("""{"success":true}""")
                else -> serving(listOf(comment("c1", author = "user_richie")))(request)
            }
        }
        model.load().join()
        val parent = model.threads.single().root
        model.startReply(parent)
        model.draft = "Thanks"
        val send = checkNotNull(model.sendComment())
        held.arrived.await()

        checkNotNull(model.deleteComment(parent)).join()
        held.release.complete(Unit)
        send.join()

        assertTrue(checkNotNull(model.detail).comments.isEmpty())
        assertTrue(model.pendingCommentIds.isEmpty())
    }

    @Test
    fun aFailedDeleteKeepsTheComment() = runBlocking {
        val model = model { request ->
            if (request.method == "DELETE") json("{}", status = 500)
            else serving(listOf(comment("c1", author = "user_richie")))(request)
        }
        model.load().join()

        checkNotNull(model.deleteComment(model.threads.single().root)).join()

        assertEquals(listOf("c1"), model.threads.map { it.id })
        assertEquals(CapApiError.Server(500).description, session.toasts.current.value?.message)
    }

    @Test
    fun onlyYourOwnCommentsAreYoursToDelete() = runBlocking {
        val model =
            model(
                handler =
                    serving(listOf(comment("mine", author = "user_richie"), comment("theirs")))
            )
        model.load().join()

        assertEquals(listOf(true, false), model.threads.map { model.isMine(it.root) })
    }

    @Test
    fun aReactionShowsAtOnceAtTheMomentAndBursts() = runBlocking {
        val held = HeldReply(json(comment("r_new", type = "emoji", content = "😂", at = 20.0)))
        val model = model(handler = serving(post = { held.answer() }))
        model.load().join()

        val react = checkNotNull(model.react("😂", 20.0))
        held.arrived.await()
        val local = checkNotNull(model.detail).comments.single()
        assertEquals(setOf(local.id), model.pendingCommentIds)
        assertEquals(listOf("😂"), model.bursts.map { it.emoji })
        assertEquals(listOf(CapDetailModel.ReactionCount("😂", 1, 20.0)), model.reactionCounts)

        held.release.complete(Unit)
        react.join()
        assertEquals(listOf("r_new"), checkNotNull(model.detail).comments.map { it.id })
        assertTrue(model.pendingCommentIds.isEmpty())
        assertEquals("/api/mobile/caps/cap_a/reactions", posts().single().path)
        assertEquals("""{"content":"😂","timestamp":20.0}""", posts().single().body)
    }

    @Test
    fun aRefusedReactionIsTakenBack() = runBlocking {
        val model = model(handler = serving())
        model.load().join()

        checkNotNull(model.react("👍", 0.2)).join()

        assertTrue(checkNotNull(model.detail).comments.isEmpty())
        assertEquals("""{"content":"👍","timestamp":null}""", posts().single().body)
        assertEquals(CapApiError.Server(500).description, session.toasts.current.value?.message)
    }

    @Test
    fun reactionsTurnedOffSendNothing() = runBlocking {
        val model = model(handler = serving(viewer = """{"settings":{"disableReactions":true}}"""))
        model.load().join()

        assertNull(model.react("👍", 10.0))
        model.reactionsPassed(9.0, 9.5, playing = true)

        assertTrue(model.bursts.isEmpty())
        assertTrue(posts().isEmpty())
    }

    @Test
    fun reactionsBurstAsPlaybackPassesThemButNotOnAJumpOrWhilePaused() = runBlocking {
        val model =
            model(
                handler = serving(listOf(comment("r1", type = "emoji", content = "🙌", at = 10.2)))
            )
        model.load().join()

        model.reactionsPassed(9.0, 12.0, playing = true)
        model.reactionsPassed(10.0, 10.25, playing = false)
        assertTrue(model.bursts.isEmpty())

        model.reactionsPassed(10.0, 10.25, playing = true)
        assertEquals(listOf("🙌"), model.bursts.map { it.emoji })

        model.finishBurst(model.bursts.single().id)
        assertTrue(model.bursts.isEmpty())
    }

    @Test
    fun reactionCountsGoByCountThenEmojiFromTheirFirstMoment() = runBlocking {
        val model =
            model(
                handler =
                    serving(
                        listOf(
                            comment("a", type = "emoji", content = "👍", at = 30.0),
                            comment("b", type = "emoji", content = "😂", at = 50.0),
                            comment("c", type = "emoji", content = "😂", at = 12.0),
                            comment("d", type = "emoji", content = "🙌"),
                        )
                    )
            )
        model.load().join()

        assertEquals(
            listOf(
                CapDetailModel.ReactionCount("😂", 2, 12.0),
                CapDetailModel.ReactionCount("👍", 1, 30.0),
                CapDetailModel.ReactionCount("🙌", 1, null),
            ),
            model.reactionCounts,
        )
    }

    @Test
    fun choosingAMarkerHighlightsItsFirstComment() = runBlocking {
        val model =
            model(
                handler =
                    serving(
                        listOf(
                            comment("r1", type = "emoji", content = "🙌", at = 10.0),
                            comment("c1", at = 11.0),
                        )
                    )
            )
        model.load().join()
        val markers = TimelineMarkers.build(checkNotNull(model.detail).comments, 60.0, 6)

        model.markerSelected(markers.single())

        assertEquals("c1", model.highlightedCommentId)
        assertEquals(Section.Comments, model.section)
    }

    @Test
    fun aMarkerOfOnlyReactionsHighlightsNothing() = runBlocking {
        val model =
            model(
                handler = serving(listOf(comment("r1", type = "emoji", content = "🙌", at = 10.0)))
            )
        model.load().join()

        model.markerSelected(
            TimelineMarkers.build(checkNotNull(model.detail).comments, 60.0, 6).single()
        )

        assertNull(model.highlightedCommentId)
    }

    @Test
    fun theTranscriptSectionFollowsTheOwnersSettings() = runBlocking {
        val open = model(handler = serving())
        open.load().join()
        assertEquals(listOf(Section.Comments, Section.Summary, Section.Transcript), open.sections)
        server?.close()

        val off = model(handler = serving(viewer = """{"settings":{"disableTranscript":true}}"""))
        off.load().join()
        assertEquals(listOf(Section.Comments, Section.Summary), off.sections)
        server?.close()

        val screenshot = model(handler = serving(viewer = """{"isScreenshot":true}"""))
        screenshot.load().join()
        assertEquals(listOf(Section.Comments), screenshot.sections)
    }

    @Test
    fun theSummarySectionHidesOnlyWhenSummaryAndChaptersAreBothOff() = runBlocking {
        val chaptersOnly =
            model(handler = serving(viewer = """{"settings":{"disableSummary":true}}"""))
        chaptersOnly.load().join()
        assertTrue(Section.Summary in chaptersOnly.sections)
        server?.close()

        val off =
            model(
                handler =
                    serving(
                        viewer = """{"settings":{"disableSummary":true,"disableChapters":true}}"""
                    )
            )
        off.load().join()
        assertEquals(listOf(Section.Comments, Section.Transcript), off.sections)
        server?.close()

        val generating =
            model(handler = serving(viewer = """{"aiGenerationStatus":"PROCESSING"}"""))
        generating.load().join()
        assertTrue(generating.isGeneratingSummary)
    }

    companion object {
        fun comment(
            id: String,
            type: String = "text",
            content: String = "Comment $id",
            at: Double? = null,
            parent: String? = null,
            author: String = "user_sam",
            minute: Int = 0,
        ): String {
            val created = "2026-10-29T14:%02d:00.000Z".format(minute)
            return """{"id":"$id","videoId":"cap_a","type":"$type","content":"$content",""" +
                """"timestamp":$at,"parentCommentId":${parent?.let { "\"$it\"" }},""" +
                """"createdAt":"$created","updatedAt":"$created",""" +
                """"author":{"id":"$author","name":"Sam","imageUrl":null}}"""
        }
    }
}
