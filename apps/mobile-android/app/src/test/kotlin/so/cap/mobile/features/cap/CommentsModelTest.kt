package so.cap.mobile.features.cap

import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CapId
import so.cap.kit.ShareTarget
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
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

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun model(
        target: ShareTarget = ShareTarget(checkNotNull(CapId.parse("cap_a"))),
        handler: (RecordedRequest) -> Reply,
    ): CapDetailModel {
        val started = ApiServer(handler)
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        session = SessionModel(api, SnapshotCache(folder.root), Samples.richie, clock.scope)
        return CapDetailModel(target, api, OkHttpClient(), session, clock.scope)
    }

    private fun serving(
        comments: List<String>,
        viewer: String = "{}",
    ): (RecordedRequest) -> Reply = { request ->
        when {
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
        assertEquals(listOf(Section.Comments), open.sections)
        server?.close()

        val closed =
            model(
                handler = serving(emptyList(), viewer = """{"settings":{"disableComments":true}}""")
            )
        closed.load().join()
        assertTrue(closed.sections.isEmpty())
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
