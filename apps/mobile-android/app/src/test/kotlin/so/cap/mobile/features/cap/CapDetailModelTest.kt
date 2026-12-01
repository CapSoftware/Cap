package so.cap.mobile.features.cap

import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapId
import so.cap.kit.ShareTarget
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.LibraryKey
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.RecordedRequest
import so.cap.mobile.app.Reply
import so.cap.mobile.app.Samples
import so.cap.mobile.app.SessionModel
import so.cap.mobile.features.cap.CapDetailModel.Content

class CapDetailModelTest {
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
        return CapDetailModel(target, api, session, clock.scope)
    }

    private fun requests(method: String, path: String) = checkNotNull(server).count(method, path)

    @Test
    fun loadingShowsTheCap() = runBlocking {
        val model = model { json(detail(Samples.cap("cap_a", title = "Walkthrough"))) }

        model.load().join()

        assertEquals("Walkthrough", model.detail?.cap?.title)
        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a"))
    }

    @Test
    fun aForbiddenCapWithAPasswordIsLocked() = runBlocking {
        val model = model { request ->
            if (request.path.endsWith("/access")) json("""{"status":"password_required"}""")
            else json("{}", status = 403)
        }

        model.load().join()

        assertSame(Content.Locked, model.content)
        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a/access"))
    }

    @Test
    fun aForbiddenCapWithoutAPasswordIsRestricted() = runBlocking {
        val model = model { request ->
            if (request.path.endsWith("/access")) json("""{"status":"restricted"}""")
            else json("{}", status = 403)
        }

        model.load().join()

        assertSame(Content.Restricted, model.content)
    }

    @Test
    fun aFailedAccessCheckReadsAsRestricted() = runBlocking {
        val model = model { request ->
            json("{}", status = if (request.path.endsWith("/access")) 500 else 403)
        }

        model.load().join()

        assertSame(Content.Restricted, model.content)
    }

    @Test
    fun aMissingCapIsUnavailableWithoutAnAccessCheck() = runBlocking {
        val model = model { json("{}", status = 404) }

        model.load().join()

        assertEquals(Content.Unavailable(CapApiError.NotFound), model.content)
        assertEquals(0, requests("GET", "/api/mobile/caps/cap_a/access"))
    }

    @Test
    fun tryAgainLoadsAgainAfterAFailure() = runBlocking {
        var failing = true
        val model = model {
            if (failing) json("{}", status = 500) else json(detail(Samples.cap("cap_a")))
        }
        model.load().join()
        assertEquals(Content.Unavailable(CapApiError.Server(500)), model.content)

        failing = false
        model.retry().join()

        assertEquals("cap_a", model.detail?.cap?.id)
        assertEquals(2, requests("GET", "/api/mobile/caps/cap_a"))
    }

    @Test
    fun aLoadedCapIsNotFetchedAgainByLoad() = runBlocking {
        val model = model { json(detail(Samples.cap("cap_a"))) }

        model.load().join()
        model.load().join()

        assertEquals(1, requests("GET", "/api/mobile/caps/cap_a"))
    }

    @Test
    fun loadingAnOwnedCapUpdatesItsLibraryCard() = runBlocking {
        val model = model { request ->
            if (request.path.startsWith("/api/mobile/caps?")) {
                json(Samples.page(listOf(Samples.cap("cap_a", title = "Old title"))))
            } else {
                json(detail(Samples.cap("cap_a", title = "New title")))
            }
        }
        val library = session.library(LibraryKey("org_cap", LibraryScope.Personal, null))
        library.refresh().join()

        model.load().join()

        assertEquals(listOf("New title"), library.caps.map { it.title })
    }

    @Test
    fun aCapSomeoneElseOwnsLeavesTheLibraryAlone() = runBlocking {
        val model = model { request ->
            if (request.path.startsWith("/api/mobile/caps?")) {
                json(Samples.page(listOf(Samples.cap("cap_a", title = "Old title"))))
            } else {
                json(detail(Samples.cap("cap_a", owned = false, title = "New title")))
            }
        }
        val library = session.library(LibraryKey("org_cap", LibraryScope.Personal, null))
        library.refresh().join()

        model.load().join()

        assertEquals(listOf("Old title"), library.caps.map { it.title })
    }

    @Test
    fun refreshingShowsAFailureAsAToastAndKeepsTheCap() = runBlocking {
        var failing = false
        val model = model {
            if (failing) json("{}", status = 500) else json(detail(Samples.cap("cap_a")))
        }
        model.load().join()

        failing = true
        model.refresh().join()

        assertEquals("cap_a", model.detail?.cap?.id)
        assertEquals(CapApiError.Server(500).description, session.toasts.current.value?.message)
    }

    companion object {
        fun detail(
            cap: String,
            viewer: String = "{}",
            transcriptionStatus: String? = null,
            chapters: String = "[]",
        ): String =
            """{"cap":$cap,"summary":null,"chapters":$chapters,""" +
                """"transcriptionStatus":${transcriptionStatus?.let { "\"$it\"" }},""" +
                """"comments":[],"shareUrl":"https://cap.so/s/cap_a","viewer":$viewer}"""
    }
}
