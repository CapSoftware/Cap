package so.cap.mobile.app

import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.runBlocking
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
import so.cap.kit.CapsPage
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ApiServer.Companion.json

class CapDeletionsTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val cache by lazy { SnapshotCache(folder.root) }
    private val root = LibraryKey("org_cap", LibraryScope.Personal, folderId = null)
    private var server: ApiServer? = null
    private val refused = mutableMapOf<String, Int>()
    private val forgotten = mutableListOf<String>()

    @After
    fun stopTheServer() {
        server?.close()
    }

    private suspend fun session(): SessionModel {
        val started = ApiServer { request ->
            when {
                request.method == "DELETE" ->
                    json(
                        """{"success":true}""",
                        refused[request.path.substringAfterLast('/')] ?: 200,
                    )
                request.path == "/api/mobile/bootstrap" -> json(Samples.bootstrap())
                request.path == "/api/desktop/plan" -> json(Samples.plan(upgraded = true))
                else -> json(Samples.page(listOf("a", "b", "c").map { Samples.cap(it) }))
            }
        }
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        val session =
            SessionModel(
                api,
                cache,
                Samples.richie,
                clock.scope,
                onDeleted = { forgotten += it },
            )
        session.start()?.join()
        session.library(root).loadIfNeeded().join()
        return session
    }

    private fun SessionModel.delete(vararg ids: String) =
        deletions.delete(library(root).caps.filter { it.id in ids })

    private val SessionModel.ids
        get() = library(root).caps.map { it.id }

    private fun deletes() =
        checkNotNull(server)
            .requests
            .filter { it.method == "DELETE" }
            .map { it.path.substringAfterLast('/') }

    private suspend fun savedIds() =
        cache.read(CapsPage.serializer(), Samples.richie.userId, root.cacheKey)?.caps?.map { it.id }

    @Test
    fun aDeletedCapLeavesAtOnceAndTheServerHearsNothingYet() = runBlocking {
        val session = session()

        assertTrue(session.delete("b"))
        clock.advance(CapDeletions.UNDO_WINDOW - 1.milliseconds)

        assertEquals(listOf("a", "c"), session.ids)
        assertEquals(2, session.library(root).total)
        assertEquals(emptyList<String>(), deletes())
        assertEquals(listOf("a", "b", "c"), savedIds())
    }

    @Test
    fun whatThePhoneKeptOfACapGoesOnceTheServerHasDeletedIt() = runBlocking {
        refused["c"] = 500
        val session = session()

        session.delete("b", "c")
        assertEquals(emptyList<String>(), forgotten)
        checkNotNull(session.deletions.finish()).join()

        assertEquals(listOf("b"), forgotten)
        val last = session.library(root).caps.first { it.id == "a" }
        assertTrue(checkNotNull(session.delete(last)).await())
        assertEquals(listOf("b", "a"), forgotten)
    }

    @Test
    fun undoPutsEveryCapBackWhereItWas() = runBlocking {
        val session = session()
        session.delete("a", "c")

        session.deletions.undo()
        clock.advance(CapDeletions.UNDO_WINDOW * 2)

        assertEquals(listOf("a", "b", "c"), session.ids.sorted())
        assertEquals(3, session.library(root).total)
        assertEquals(emptyList<String>(), deletes())
    }

    @Test
    fun aRefreshWhileUndoIsOfferedDoesNotBringTheCapBack() = runBlocking {
        val session = session()
        session.delete("b")
        session.library(root).refresh().join()
        assertEquals(listOf("a", "c"), session.ids)
        assertEquals(2, session.library(root).total)

        session.deletions.undo()

        assertEquals(listOf("a", "b", "c"), session.ids.sorted())
        assertEquals(3, session.library(root).total)
    }

    @Test
    fun undoAlsoReachesALibraryOpenedAfterTheDelete() = runBlocking {
        val session = session()
        session.delete("b")
        val inFolder = session.library(root.copy(folderId = "folder_launch"))
        inFolder.loadIfNeeded().join()
        assertEquals(listOf("a", "c"), inFolder.caps.map { it.id })

        session.deletions.undo()

        assertEquals(listOf("a", "b", "c"), inFolder.caps.map { it.id }.sorted())
    }

    @Test
    fun whenTheChanceToUndoPassesTheServerIsTold() = runBlocking {
        val session = session()
        session.delete("a", "b")

        checkNotNull(session.deletions.finish()).join()

        assertEquals(listOf("a", "b"), deletes().sorted())
        assertEquals(listOf("c"), session.ids)
        assertEquals(1, session.library(root).total)
        assertEquals(listOf("c"), savedIds())
        assertNull(session.deletions.finish())
        assertNull(session.toasts.current.value)
    }

    @Test
    fun onlyTheCapsTheServerRefusedComeBackAndTheCountIsHonest() = runBlocking {
        val session = session()
        refused["b"] = 500
        session.delete("a", "b")

        checkNotNull(session.deletions.finish()).join()

        assertEquals(listOf("b", "c"), session.ids.sorted())
        assertEquals(
            "1 Cap wasn't deleted. ${CapApiError.Server(500).description}",
            session.toasts.current.value?.message,
        )
        refused.clear()
        assertTrue(session.delete("b"))
    }

    @Test
    fun aCapThatWasAlreadyGoneIsNotAFailure() = runBlocking {
        val session = session()
        refused["b"] = 404
        session.delete("b")

        checkNotNull(session.deletions.finish()).join()

        assertEquals(listOf("a", "c"), session.ids)
        assertNull(session.toasts.current.value)
    }

    @Test
    fun aSecondDeleteSendsTheFirstOne() = runBlocking {
        val session = session()
        session.delete("a")
        session.delete("b")

        session.deletions.undo()

        assertEquals(listOf("b", "c"), session.ids.sorted())
        assertFalse(session.deletions.delete(emptyList()))
    }
}
