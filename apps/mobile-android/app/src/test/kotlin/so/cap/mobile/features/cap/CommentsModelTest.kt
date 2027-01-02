package so.cap.mobile.features.cap

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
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
import so.cap.mobile.features.cap.CapDetailModel.Delivery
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
        assertEquals(listOf("late", "early", "middle"), model.orderedThreads.map { it.id })
        model.commentOrder = CommentOrder.Oldest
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

    private suspend fun finish(deletion: Job) {
        clock.advance(CapDetailModel.UNDO_WINDOW)
        deletion.join()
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
        assertEquals("", model.draft)
        assertNull(model.composerTimestamp)
        assertNull(model.sendComment())

        held.release.complete(Unit)
        send.join()
        assertEquals(listOf("c_new"), model.threads.map { it.id })
        assertTrue(model.pendingCommentIds.isEmpty())
        assertEquals(model.rowKey(local.id), model.rowKey("c_new"))
        assertEquals("/api/mobile/caps/cap_a/comments", posts().single().path)
        assertEquals("""{"content":"Hello","timestamp":12.5}""", posts().single().body)
    }

    private val CapDetailModel.failed: List<String>
        get() =
            checkNotNull(detail)
                .comments
                .filter { deliveries[it.id] == Delivery.Failed }
                .map { it.content }

    @Test
    fun aFailedSendStaysInPlaceAndCanBeTriedAgain() = runBlocking {
        val works = AtomicBoolean(false)
        val model =
            model(
                handler =
                    serving {
                        if (works.get()) json(comment("c_new", content = "Hello", at = 12.5))
                        else json("{}", status = 500)
                    }
            )
        model.load().join()
        model.draft = "Hello"
        model.composerTimestamp = 12.5

        checkNotNull(model.sendComment()).join()
        val row = model.threads.single().root
        assertEquals(listOf("Hello"), model.failed)
        assertEquals("", model.draft)
        assertTrue(model.pendingCommentIds.isEmpty())
        assertEquals(CapApiError.Server(500).description, session.toasts.current.value?.message)

        model.refresh().join()
        assertEquals(listOf("Hello"), model.failed)

        works.set(true)
        checkNotNull(model.retryComment(row)).join()
        assertEquals(listOf("c_new"), model.threads.map { it.id })
        assertTrue(model.deliveries.isEmpty())
        assertEquals(posts().first().body, posts().last().body)
        assertNull(model.retryComment(model.threads.single().root))
    }

    @Test
    fun aFailedSendLeavesTheNextDraftAlone() = runBlocking {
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
        assertEquals(listOf("First"), model.failed)
        assertFalse(model.canEdit(model.threads.first { it.id != "c1" }.root))
    }

    @Test
    fun aFailedReplyStillAnswersTheSameComment() = runBlocking {
        val model = model(handler = serving(listOf(comment("c1"))))
        model.load().join()
        val parent = model.threads.single().root
        model.startReply(parent)
        model.draft = "Thanks"

        checkNotNull(model.sendComment()).join()
        val reply = model.threads.single().replies.single()
        assertEquals(listOf("Thanks"), model.failed)

        model.startEditing(reply)
        assertEquals("Thanks", model.draft)
        assertEquals(parent, model.replyingTo)
        assertNull(model.editing)
        assertTrue(model.threads.single().replies.isEmpty())
    }

    @Test
    fun aFailedSendCanBeThrownAwayWithoutAskingTheServer() = runBlocking {
        val model = model(handler = serving())
        model.load().join()
        model.draft = "Hello"
        checkNotNull(model.sendComment()).join()

        assertNull(model.deleteComment(model.threads.single().root))

        assertTrue(model.threads.isEmpty())
        assertTrue(model.deliveries.isEmpty())
        assertEquals(0, checkNotNull(server).requests.count { it.method == "DELETE" })
    }

    @Test
    fun commentsSentOneAfterAnotherArriveInOrder() = runBlocking {
        val held = HeldReply(json(comment("c_1", content = "One", minute = 1)))
        val first = AtomicBoolean(true)
        val model =
            model(
                handler =
                    serving {
                        if (first.getAndSet(false)) held.answer()
                        else json(comment("c_2", content = "Two", minute = 2))
                    }
            )
        model.load().join()
        model.draft = "One"
        val one = checkNotNull(model.sendComment())
        held.arrived.await()
        model.draft = "Two"
        val two = checkNotNull(model.sendComment())
        assertEquals(2, model.pendingCommentIds.size)
        assertEquals(1, posts().size)

        held.release.complete(Unit)
        one.join()
        two.join()

        assertEquals(listOf("c_1", "c_2"), model.threads.map { it.id })
        assertTrue(model.deliveries.isEmpty())
    }

    @Test
    fun aFailedCommentIsStillThereWhenTheCapIsOpenedAgain() = runBlocking {
        val edits = CommentEdits()
        val page = leavablePage()
        val model = model(page = page, edits = edits, handler = serving())
        model.load().join()
        model.draft = "Hello"
        checkNotNull(model.sendComment()).join()
        model.draft = "Half a thought"
        page.cancel()

        val reopened = reopened(edits)
        reopened.load().join()
        assertEquals(listOf("Hello"), reopened.failed)
        reopened.restoreDraft()
        assertEquals("Half a thought", reopened.draft)
    }

    @Test
    fun aDraftIsKeptOnTheDeviceAndGoesWhenItIsSent() = runBlocking {
        val model =
            model(
                handler =
                    serving(listOf(comment("c1"))) { json(comment("c_new", content = "Thanks")) }
            )
        model.load().join()
        model.startReply(model.threads.single().root)
        model.draft = "Thanks"
        session.commentDrafts.write(model.id, model.currentDraft)

        val reopened = reopened(CommentEdits())
        reopened.load().join()
        reopened.restoreDraft()
        assertEquals("Thanks", reopened.draft)
        assertEquals("c1", reopened.replyingTo?.id)

        checkNotNull(reopened.sendComment()).join()
        session.commentDrafts.write(model.id, reopened.currentDraft)
        assertNull(session.commentDrafts.read(model.id))
    }

    private fun editable(
        edited: () -> Reply,
        deleted: () -> Reply = { json("""{"success":true}""") },
    ) = { request: RecordedRequest ->
        when (request.method) {
            "POST" -> edited()
            "DELETE" -> deleted()
            else ->
                serving(listOf(comment("c1", content = "Old", at = 5.0, author = "user_richie")))(
                    request
                )
        }
    }

    @Test
    fun editingYourCommentReplacesItAndKeepsItsMoment() = runBlocking {
        val model =
            model(
                handler =
                    editable({
                        json(comment("c_new", content = "New", at = 5.0, author = "user_richie"))
                    })
            )
        model.load().join()
        model.draft = "Something else"
        model.startEditing(model.threads.single().root)
        assertEquals("Old", model.draft)
        model.draft = "New"

        checkNotNull(model.sendComment()).join()

        assertEquals("Something else", model.draft)
        assertEquals(listOf("New"), model.threads.map { it.root.content })
        assertEquals("c1", model.rowKey("c_new"))
        assertEquals("""{"content":"New","timestamp":5.0}""", posts().single().body)
        assertEquals(1, checkNotNull(server).count("DELETE", "/api/mobile/comments/c1"))
        assertTrue(model.deliveries.isEmpty())
    }

    @Test
    fun anEditThatCannotBeSavedKeepsBothTheTextAndTheOriginal() = runBlocking {
        val refusals = AtomicBoolean(true)
        val model =
            model(
                handler =
                    editable(
                        {
                            json(
                                comment("c_new", content = "New", at = 5.0, author = "user_richie")
                            )
                        },
                        {
                            if (refusals.getAndSet(false)) json("{}", status = 500)
                            else json("""{"success":true}""")
                        },
                    )
            )
        model.load().join()
        model.startEditing(model.threads.single().root)
        model.draft = "New"

        checkNotNull(model.sendComment()).join()
        assertEquals(listOf("New"), model.failed)
        assertEquals("c1", model.threads.single().id)
        assertEquals(1, checkNotNull(server).count("DELETE", "/api/mobile/comments/c_new"))

        checkNotNull(model.retryComment(model.threads.single().root)).join()
        assertTrue(model.failed.isEmpty())
        assertEquals(2, checkNotNull(server).count("DELETE", "/api/mobile/comments/c1"))
    }

    @Test
    fun aReplyThatCameInWhileEditingIsKept() = runBlocking {
        val answered = AtomicBoolean(false)
        val mine = comment("c1", content = "Old", at = 5.0, author = "user_richie")
        val reply = comment("answer", parent = "c1", minute = 1)
        val model =
            model(
                handler = { request ->
                    serving(if (answered.get()) listOf(mine, reply) else listOf(mine))(request)
                }
            )
        model.load().join()
        model.startEditing(model.threads.single().root)
        model.draft = "New"
        answered.set(true)

        checkNotNull(model.sendComment()).join()

        val thread = model.threads.single()
        assertEquals("Old", thread.root.content)
        assertEquals(listOf("answer"), thread.replies.map { it.id })
        assertTrue(model.deliveries.isEmpty())
        assertTrue(posts().isEmpty())
        assertEquals(0, checkNotNull(server).count("DELETE", "/api/mobile/comments/c1"))
    }

    @Test
    fun aCommentThatCannotBeSentOfflineSaysSoOnlyInItsPlace() = runBlocking {
        val model = model(handler = serving())
        model.load().join()
        checkNotNull(server).close()
        model.draft = "Hello"

        checkNotNull(model.sendComment()).join()

        assertEquals(listOf("Hello"), model.failed)
        assertNull(session.toasts.current.value)
    }

    @Test
    fun aReactionReachesTheTimelineWhenItLands() = runBlocking {
        val model =
            model(
                handler =
                    serving {
                        json(comment("r_new", type = "emoji", content = "😂", at = 20.0))
                    }
            )
        model.load().join()
        model.flights.origin = Offset.Zero
        model.flights.timeline = Rect(0f, 0f, 100f, 50f)

        checkNotNull(model.react("😂", 20.0)).join()
        assertEquals(listOf("r_new"), checkNotNull(model.detail).comments.map { it.id })
        assertTrue(model.timelineComments.isEmpty())
        model.reactionsPassed(19.9, 20.1, playing = true)
        assertTrue(model.bursts.isEmpty())

        val flight = model.flights.flights.single()
        flight.hasLanded = true
        assertEquals(listOf("r_new"), model.timelineComments.map { it.id })
        model.flights.finish(flight.id)
        assertEquals(listOf("r_new"), model.timelineComments.map { it.id })
    }

    @Test
    fun aCommentSomebodyAnsweredCannotBeEdited() = runBlocking {
        val model =
            model(
                handler =
                    serving(
                        listOf(
                            comment("mine", author = "user_richie"),
                            comment("answer", parent = "mine", minute = 1),
                            comment("theirs", minute = 2),
                        )
                    )
            )
        model.load().join()

        assertEquals(listOf(false, false), model.threads.map { model.canEdit(it.root) })
    }

    @Test
    fun aSentCommentCanBeTakenBackForAMoment() = runBlocking {
        val model =
            model(
                handler = { request ->
                    if (request.method == "DELETE") json("""{"success":true}""")
                    else
                        serving {
                            json(comment("c_new", content = "Hello", at = 12.5))
                        }(request)
                }
            )
        model.load().join()
        model.draft = "Hello"
        model.composerTimestamp = 12.5
        checkNotNull(model.sendComment()).join()
        val sent = model.threads.single().root
        assertEquals("c_new", model.undoableCommentId)

        checkNotNull(model.undoSend(sent)).join()

        assertTrue(model.threads.isEmpty())
        assertEquals("Hello", model.draft)
        assertEquals(12.5, checkNotNull(model.composerTimestamp), 0.0)
        assertEquals(1, checkNotNull(server).count("DELETE", "/api/mobile/comments/c_new"))
        assertNull(model.undoSend(sent))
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

        val deletion = checkNotNull(model.deleteComment(model.threads.first().root))
        assertEquals(listOf("c2"), model.detail?.comments?.map { it.id })
        assertEquals("Comment deleted", session.toasts.current.value?.message)
        assertEquals(0, checkNotNull(server).count("DELETE", "/api/mobile/comments/c1"))

        clock.advance(CapDetailModel.UNDO_WINDOW)
        deletion.join()
        assertEquals(1, checkNotNull(server).count("DELETE", "/api/mobile/comments/c1"))
    }

    @Test
    fun undoingADeleteBringsBackTheWholeThreadAndTellsTheServerNothing() = runBlocking {
        val model =
            model(
                handler =
                    serving(
                        listOf(
                            comment("c1", author = "user_richie"),
                            comment("c1r", parent = "c1", minute = 1),
                            comment("c2", minute = 2),
                        )
                    )
            )
        model.load().join()
        val before = model.threads

        val deletion = checkNotNull(model.deleteComment(before.first().root))
        checkNotNull(session.toasts.current.value?.action).run()
        clock.advance(CapDetailModel.UNDO_WINDOW)
        deletion.join()

        assertEquals(before, model.threads)
        assertEquals(0, checkNotNull(server).requests.count { it.method == "DELETE" })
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
        finish(checkNotNull(model.deleteComment(model.threads.first().root)))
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
    fun aReactionThatCannotBeRemovedIsSaidWhereItWasRemoved() = runBlocking {
        val reaction = comment("r1", type = "emoji", content = "😂", author = "user_richie")
        val model = model { request ->
            if (request.method == "DELETE") json("{}", status = 500)
            else serving(listOf(reaction))(request)
        }
        model.load().join()

        model.reactionsOpened()
        model.removeReaction(model.reactions.single()).join()

        assertEquals(listOf("r1"), model.reactions.map { it.id })
        assertEquals(CapApiError.Server(500), model.reactionProblem)
        assertNull(session.toasts.current.value)

        model.reactionsClosed()
        model.removeReaction(model.reactions.single()).join()

        assertNull(model.reactionProblem)
        assertEquals(CapApiError.Server(500).description, session.toasts.current.value?.message)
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
        clock.advance(CapDetailModel.UNDO_WINDOW)
        held.arrived.await()

        page.cancel()
        held.release.complete(Unit)
        delete.join()

        assertFalse(delete.isCancelled)
        assertNull(session.toasts.current.value)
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
        clock.advance(CapDetailModel.UNDO_WINDOW)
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
        finish(checkNotNull(reopened.deleteComment(reopened.threads.single().root)))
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

        finish(checkNotNull(model.deleteComment(parent)))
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

        finish(checkNotNull(model.deleteComment(model.threads.single().root)))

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
    fun theLatestOfTwoReactionsInTheSameSecondIsTheOneOffered() = runBlocking {
        val model =
            model(
                handler =
                    serving(
                        listOf(
                            comment(
                                "r_first",
                                type = "emoji",
                                content = "👍",
                                at = 4.0,
                                author = Samples.richie.userId,
                            ),
                            comment(
                                "r_second",
                                type = "emoji",
                                content = "😮",
                                at = 4.0,
                                author = Samples.richie.userId,
                            ),
                        )
                    )
            )
        model.load().join()

        assertEquals("😮", model.favouriteReaction)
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
