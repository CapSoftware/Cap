package so.cap.mobile.app

import androidx.compose.runtime.snapshots.Snapshot
import java.io.File
import java.util.concurrent.CopyOnWriteArrayList
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.builtins.serializer
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapSummary
import so.cap.kit.CapsPage
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ApiServer.Companion.json

class CapActionsTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val cache by lazy { SnapshotCache(folder.root) }
    private val root = LibraryKey("org_cap", LibraryScope.Personal, folderId = null)
    private val launch = root.copy(folderId = "folder_launch")
    private val refused = CapApiError.Server(500).description
    private var server: ApiServer? = null

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun page(vararg ids: String) = json(Samples.page(ids.map { Samples.cap(it) }))

    private fun session(handler: (RecordedRequest) -> Reply?): SessionModel {
        val started = ApiServer { request ->
            handler(request)
                ?: when (request.path.substringBefore('?')) {
                    "/api/mobile/bootstrap" -> json(Samples.bootstrap())
                    "/api/desktop/plan" -> json(Samples.plan(upgraded = true))
                    "/api/mobile/caps" -> page("a", "b", "c")
                    else -> json("{}", status = 404)
                }
        }
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        return SessionModel(api, cache, Samples.richie, clock.scope)
    }

    private suspend fun SessionModel.loaded(key: LibraryKey = root): LibraryModel {
        start()?.join()
        return library(key).also { it.loadIfNeeded().join() }
    }

    private fun sharing(id: String) = "/api/mobile/caps/$id/sharing"

    private fun isSharing(request: RecordedRequest) = request.path == sharing("b")

    private fun isDelete(request: RecordedRequest) =
        request.method == "DELETE" && request.path == "/api/mobile/caps/b"

    private fun isList(request: RecordedRequest) =
        request.method == "GET" && request.path.startsWith("/api/mobile/caps?")

    private fun count(matches: (RecordedRequest) -> Boolean) =
        checkNotNull(server).requests.count(matches)

    private fun saved(isPublic: Boolean) = json(Samples.cap("b", isPublic = isPublic))

    private fun LibraryModel.cap(id: String) = caps.first { it.id == id }

    private suspend fun savedPage() =
        cache.read(CapsPage.serializer(), Samples.richie.userId, root.cacheKey)

    private suspend fun savedIds() = savedPage()?.caps?.map { it.id }

    private val LibraryModel.ids
        get() = caps.map { it.id }

    private val LibraryModel.bIsPublic
        get() = cap("b").isPublic

    private val SessionModel.toast
        get() = toasts.current.value?.message

    @Test
    fun makingACapPrivateShowsAtOnceAndThenShowsTheServersCap() = runBlocking {
        val held = HeldReply(json(Samples.cap("b", isPublic = false, title = "From the server")))
        val session = session { if (isSharing(it)) held.answer() else null }
        val library = session.loaded()

        val change = checkNotNull(session.setPublic(library.cap("b"), isPublic = false))
        held.arrived.await()
        assertEquals(listOf(true, false, true), library.caps.map { it.isPublic })
        assertEquals("Cap b", library.cap("b").title)
        assertNull(session.toast)

        held.release.complete(Unit)
        change.join()
        val request = checkNotNull(server).requests.single(::isSharing)
        assertEquals("PATCH", request.method)
        assertEquals("""{"public":false}""", request.body)
        assertEquals(listOf(true, false, true), library.caps.map { it.isPublic })
        assertEquals("Cap b", library.cap("b").title)
        assertEquals("Only you and your team can view", session.toast)
    }

    @Test
    fun makingACapPublicSaysWhoCanView() = runBlocking {
        var reply = Samples.cap("b")
        val session = session { request ->
            when {
                isSharing(request) -> json(reply)
                isList(request) -> json(Samples.page(listOf(Samples.cap("b", isPublic = false))))
                else -> null
            }
        }
        val library = session.loaded()

        checkNotNull(session.setPublic(library.cap("b"), isPublic = true)).join()
        assertEquals("""{"public":true}""", checkNotNull(server).requests.last().body)
        assertEquals(true, library.bIsPublic)
        assertEquals("Anyone with the link can view", session.toast)

        val restricted = ""","linkAccess":"restricted","linkRestricted":true}"""
        reply = Samples.cap("b").dropLast(1) + restricted
        checkNotNull(session.setPublic(library.cap("b"), isPublic = true)).join()
        assertEquals("Only your organisation's emails can view", session.toast)

        reply = Samples.cap("b", isPublic = false).dropLast(1) + restricted
        checkNotNull(session.setPublic(library.cap("b"), isPublic = false)).join()
        assertEquals("Only you and your team can view", session.toast)
    }

    @Test
    fun aChangeTheServerRefusesIsUndoneAndNothingElseMoves() = runBlocking {
        val session = session { if (isSharing(it)) json("{}", status = 500) else null }
        val library = session.loaded()
        val before = library.caps

        checkNotNull(session.setPublic(library.cap("b"), isPublic = false)).join()

        assertEquals(before, library.caps)
        assertEquals(3, library.total)
        assertEquals(refused, session.toast)
    }

    @Test
    fun aRefusedTitleIsUndoneAndHandedBackToTheSheet() = runBlocking {
        val session = session {
            if (it.path.endsWith("/title")) json("{}", status = 500) else null
        }
        val library = session.loaded()
        val before = library.caps

        val problem = checkNotNull(session.rename(library.cap("b"), "Roadmap")).await()

        assertEquals(refused, problem?.description)
        assertEquals(before, library.caps)
        assertNull(session.toast)
    }

    @Test
    fun aChangeShowsInEveryLibraryThatHoldsTheCap() = runBlocking {
        val held = HeldReply(json("{}", status = 500))
        val session = session { if (isSharing(it)) held.answer() else null }
        val library = session.loaded()
        val inFolder = session.loaded(launch)

        val change = checkNotNull(session.setPublic(library.cap("b"), isPublic = false))
        held.arrived.await()
        assertEquals(listOf(false, false), listOf(library.bIsPublic, inFolder.bIsPublic))

        held.release.complete(Unit)
        change.join()
        assertEquals(listOf(true, true), listOf(library.bIsPublic, inFolder.bIsPublic))
    }

    @Test
    fun aPageThatArrivesWhileAChangeIsPendingKeepsTheChange() = runBlocking {
        val held = HeldReply(json("{}", status = 500))
        var listed = true
        val session = session { request ->
            when {
                isSharing(request) -> held.answer()
                isList(request) -> json(Samples.page(listOf(Samples.cap("b", isPublic = listed))))
                else -> null
            }
        }
        val library = session.loaded()
        listed = false
        library.refresh().join()

        val change = checkNotNull(session.setPublic(library.cap("b"), isPublic = true))
        held.arrived.await()
        library.refresh().join()
        assertEquals(true, library.bIsPublic)

        listed = true
        library.refresh().join()
        listed = false
        library.refresh().join()
        held.release.complete(Unit)
        change.join()
        assertEquals(false, library.bIsPublic)
    }

    @Test
    fun anOlderAnswerDoesNotOverwriteANewerOne() = runBlocking {
        val first = HeldReply(saved(isPublic = false))
        val second = HeldReply(saved(isPublic = true))
        val session = session { request ->
            if (!isSharing(request)) {
                null
            } else if (request.body.contains("false")) {
                first.answer()
            } else {
                second.answer()
            }
        }
        val library = session.loaded()

        val older = checkNotNull(session.setPublic(library.cap("b"), isPublic = false))
        first.arrived.await()
        val newer = checkNotNull(session.setPublic(library.cap("b"), isPublic = true))
        library.refresh().join()
        assertEquals(true, library.bIsPublic)

        first.release.complete(Unit)
        older.join()
        assertEquals(true, library.bIsPublic)
        assertNull(session.toast)

        second.arrived.await()
        second.release.complete(Unit)
        newer.join()
        assertEquals(true, library.bIsPublic)
        assertEquals("Anyone with the link can view", session.toast)
    }

    @Test
    fun changesOfWhoCanViewReachTheServerInTheOrderTheyWereMade() = runBlocking {
        val first = HeldReply(saved(isPublic = true))
        val second = HeldReply(saved(isPublic = false))
        val answered = CopyOnWriteArrayList<String>()
        val session = session { request ->
            if (!isSharing(request)) {
                null
            } else {
                val reply = if (request.body.contains("true")) first.answer() else second.answer()
                answered += request.body
                reply
            }
        }
        val library = session.loaded()

        val older = checkNotNull(session.setPublic(library.cap("b"), isPublic = true))
        first.arrived.await()
        val newer = checkNotNull(session.setPublic(library.cap("b"), isPublic = false))
        second.release.complete(Unit)
        library.refresh().join()
        first.release.complete(Unit)
        older.join()
        newer.join()

        assertEquals(listOf("""{"public":true}""", """{"public":false}"""), answered)
        assertEquals(false, library.bIsPublic)
        assertEquals("Only you and your team can view", session.toast)
    }

    @Test
    fun anOlderAnswerIsNotShownWhileANewerChangeIsPending() = runBlocking {
        val first = HeldReply(saved(isPublic = false))
        val second = HeldReply(json("{}", status = 500))
        val session = session { request ->
            if (!isSharing(request)) {
                null
            } else if (request.body.contains("false")) {
                first.answer()
            } else {
                second.answer()
            }
        }
        val library = session.loaded()

        val older = checkNotNull(session.setPublic(library.cap("b"), isPublic = false))
        first.arrived.await()
        val newer = checkNotNull(session.setPublic(library.cap("b"), isPublic = true))
        first.release.complete(Unit)
        second.arrived.await()
        older.join()
        assertEquals(true, library.bIsPublic)
        assertNull(session.toast)

        second.release.complete(Unit)
        newer.join()
        assertEquals(false, library.bIsPublic)
        assertEquals(refused, session.toast)
    }

    @Test
    fun anOlderFailureDoesNotUndoANewerChange() = runBlocking {
        val first = HeldReply(json("{}", status = 500))
        var changes = 0
        val session = session { request ->
            if (!isSharing(request)) {
                null
            } else {
                changes += 1
                if (changes == 1) first.answer() else saved(isPublic = changes == 2)
            }
        }
        val library = session.loaded()

        val older = checkNotNull(session.setPublic(library.cap("b"), isPublic = false))
        first.arrived.await()
        val middle = checkNotNull(session.setPublic(library.cap("b"), isPublic = true))
        val newest = checkNotNull(session.setPublic(library.cap("b"), isPublic = false))
        first.release.complete(Unit)
        older.join()
        middle.join()
        newest.join()

        assertEquals(false, library.bIsPublic)
        assertEquals("Only you and your team can view", session.toast)
    }

    @Test
    fun anOlderAnswerIsShownOnceTheNewerChangeHasFailed() = runBlocking {
        val first = HeldReply(json(Samples.cap("b", isPublic = false, title = "From the server")))
        val failure = HeldReply(json("{}", status = 500))
        val session = session { request ->
            if (!isSharing(request)) {
                null
            } else if (request.body.contains("false")) {
                first.answer()
            } else {
                failure.answer()
            }
        }
        val library = session.loaded()

        val older = checkNotNull(session.setPublic(library.cap("b"), isPublic = false))
        first.arrived.await()
        val newer = checkNotNull(session.setPublic(library.cap("b"), isPublic = true))
        assertEquals(true, library.bIsPublic)

        first.release.complete(Unit)
        older.join()
        assertEquals(true, library.bIsPublic)
        assertNull(session.toast)

        failure.release.complete(Unit)
        newer.join()
        assertEquals(false, library.bIsPublic)
        assertEquals("Cap b", library.cap("b").title)
        assertEquals(refused, session.toast)
    }

    @Test
    fun anOlderFailureIsNotShownWhileANewerChangeIsPending() = runBlocking {
        val first = HeldReply(json("{}", status = 500))
        val second = HeldReply(json("{}", status = 500))
        val session = session { request ->
            if (!isSharing(request)) {
                null
            } else if (request.body.contains("false")) {
                first.answer()
            } else {
                second.answer()
            }
        }
        val library = session.loaded()
        val before = library.caps

        val older = checkNotNull(session.setPublic(library.cap("b"), isPublic = false))
        first.arrived.await()
        val newer = checkNotNull(session.setPublic(library.cap("b"), isPublic = true))
        first.release.complete(Unit)
        second.arrived.await()
        older.join()
        assertNull(session.toast)

        second.release.complete(Unit)
        newer.join()
        assertEquals(before, library.caps)
        assertEquals(refused, session.toast)
    }

    @Test
    fun aPageRequestedBeforeAChangeDoesNotUndoIt() = runBlocking {
        val held = HeldReply(page("a", "b", "c"))
        var lists = 0
        val session = session { request ->
            when {
                isSharing(request) -> saved(isPublic = false)
                isList(request) -> {
                    lists += 1
                    if (lists == 2) held.answer() else null
                }
                else -> null
            }
        }
        val library = session.loaded()

        val refresh = library.refresh()
        held.arrived.await()
        checkNotNull(session.setPublic(library.cap("b"), isPublic = false)).join()
        held.release.complete(Unit)
        refresh.join()
        assertEquals(listOf(true, false, true), library.caps.map { it.isPublic })

        library.refresh().join()
        assertEquals(listOf(true, true, true), library.caps.map { it.isPublic })
    }

    @Test
    fun aPageRequestedWhileAChangeIsBeingSavedDoesNotUndoIt() = runBlocking {
        val change = HeldReply(saved(isPublic = false))
        val list = HeldReply(page("a", "b", "c"))
        var lists = 0
        val session = session { request ->
            when {
                isSharing(request) -> change.answer()
                isList(request) -> {
                    lists += 1
                    if (lists == 2) list.answer() else null
                }
                else -> null
            }
        }
        val library = session.loaded()

        val changing = checkNotNull(session.setPublic(library.cap("b"), isPublic = false))
        change.arrived.await()
        val refresh = library.refresh()
        list.arrived.await()
        change.release.complete(Unit)
        changing.join()
        list.release.complete(Unit)
        refresh.join()

        assertEquals(listOf(true, false, true), library.caps.map { it.isPublic })
    }

    @Test
    fun aCapWithAnIdThatIsNotACapIdIsLeftAlone() = runBlocking {
        val session = session { null }
        val library = session.loaded()
        val odd = library.cap("b").copy(id = "not a cap")

        assertNull(session.setPublic(odd, isPublic = false))
        assertNull(session.deleteNow(odd))
        assertEquals(
            1,
            checkNotNull(server).requests.count { it.path.startsWith("/api/mobile/caps") },
        )
    }

    @Test
    fun aCapThatIsBeingDeletedStaysAwayAndIsAskedForOnce() = runBlocking {
        val held = HeldReply(json("""{"success":true}"""))
        val session = session { if (isDelete(it)) held.answer() else null }
        val library = session.loaded()
        val b = library.cap("b")

        val delete = checkNotNull(session.deleteNow(b))
        held.arrived.await()
        assertEquals(listOf("a", "c"), library.ids)
        assertEquals(2, library.total)
        assertNull(session.deleteNow(b))

        held.release.complete(Unit)
        delete.join()
        assertEquals(listOf("a", "c"), library.ids)
        assertEquals(2, library.total)
        assertEquals(1, count(::isDelete))
    }

    @Test
    fun aDeletedCapIsGoneFromThePageSavedForTheNextLaunch() = runBlocking {
        val held = HeldReply(page("a", "b", "c"))
        val session = session { request ->
            when {
                isDelete(request) -> json("""{"success":true}""")
                isList(request) && count(::isList) > 1 -> held.answer()
                else -> null
            }
        }
        val library = session.loaded()
        assertEquals(listOf("a", "b", "c"), savedIds())

        val refresh = library.refresh()
        held.arrived.await()
        checkNotNull(session.deleteNow(library.cap("b"))).join()
        assertEquals(listOf("a", "c"), savedIds())

        held.release.complete(Unit)
        refresh.join()
        assertEquals(listOf("a", "c"), library.ids)
        assertEquals(listOf("a", "c"), savedIds())
        assertEquals(2, savedPage()?.total)
    }

    @Test
    fun aLibraryOpenedWhileTheSavedPagesAreWrittenDoesNotBreakTheDelete() = runBlocking {
        val held = HeldReply(json("""{"success":true}"""))
        val session = session {
            when {
                isDelete(it) -> held.answer()
                it.method == "DELETE" -> json("{}", status = 500)
                else -> null
            }
        }
        val library = session.loaded()
        val inFolder = session.library(launch).also { it.loadIfNeeded().join() }
        val hold = holdTheCache()

        val delete = checkNotNull(session.deleteNow(library.cap("b"), library.cap("c")))
        held.arrived.await()
        val broughtBack = CompletableDeferred<Unit>()
        val observer = Snapshot.registerGlobalWriteObserver { broughtBack.complete(Unit) }
        held.release.complete(Unit)
        broughtBack.await()
        observer.dispose()
        session.library(launch.copy(folderId = "folder_other"))
        hold.release()
        delete.join()

        assertEquals(listOf("a", "c"), library.ids)
        assertEquals(listOf("a", "c"), inFolder.ids)
        assertEquals(listOf("a", "c"), savedIds())
        assertEquals(
            listOf("a", "c"),
            cache.read(CapsPage.serializer(), Samples.richie.userId, launch.cacheKey)?.caps?.map {
                it.id
            },
        )
    }

    private fun SessionModel.deleteNow(vararg caps: CapSummary): Job? {
        if (!deletions.delete(caps.toList())) return null
        return deletions.finish()
    }

    private suspend fun holdTheCache(): HeldCache {
        cache.write(String.serializer(), "", Samples.richie.userId, "hold")
        val file = folder.root.walk().single { it.name == "hold.json" }
        check(file.delete())
        check(ProcessBuilder("mkfifo", file.path).start().waitFor() == 0)
        val reading =
            clock.scope.launch { cache.read(String.serializer(), Samples.richie.userId, "hold") }
        return HeldCache(file, reading)
    }

    private class HeldCache(private val file: File, private val reading: Job) {
        suspend fun release() {
            file.writeText("\"\"")
            reading.join()
        }
    }

    @Test
    fun aChangeOfWhoCanViewIsSavedForTheNextLaunch() = runBlocking {
        val held = HeldReply(page("a", "b", "c"))
        val session = session { request ->
            when {
                isSharing(request) && request.body.contains("false") -> saved(isPublic = false)
                isSharing(request) -> json("{}", status = 500)
                isList(request) && count(::isList) > 1 -> held.answer()
                else -> null
            }
        }
        val library = session.loaded()

        val refresh = library.refresh()
        held.arrived.await()
        checkNotNull(session.setPublic(library.cap("b"), isPublic = false)).join()
        assertEquals(false, savedPage()?.caps?.first { it.id == "b" }?.isPublic)

        held.release.complete(Unit)
        refresh.join()
        assertEquals(false, library.bIsPublic)
        assertEquals(false, savedPage()?.caps?.first { it.id == "b" }?.isPublic)

        checkNotNull(session.setPublic(library.cap("b"), isPublic = true)).join()
        assertEquals(false, library.bIsPublic)
        assertEquals(false, savedPage()?.caps?.first { it.id == "b" }?.isPublic)
    }

    @Test
    fun aDeleteTheServerRefusesBringsTheCapBackAndCanBeTriedAgain() = runBlocking {
        val held = HeldReply(json("{}", status = 500))
        val session = session { if (isDelete(it)) held.answer() else null }
        val library = session.loaded()
        val before = library.caps.toSet()

        val delete = checkNotNull(session.deleteNow(library.cap("b")))
        held.arrived.await()
        library.refresh().join()
        assertEquals(listOf("a", "c"), library.ids)
        held.release.complete(Unit)
        delete.join()

        assertEquals(before, library.caps.toSet())
        assertEquals(3, library.total)
        assertEquals(refused, session.toast)
        checkNotNull(session.deleteNow(library.cap("b"))).join()
        assertEquals(2, count(::isDelete))
    }

    @Test
    fun aLaterPageRequestedBeforeAChangeDoesNotUndoIt() = runBlocking {
        val held = HeldReply(json(Samples.page(listOf(Samples.cap("b")), page = 2, total = 2)))
        val session = session { request ->
            when {
                isSharing(request) -> saved(isPublic = false)
                isList(request) && request.path.contains("folderId") -> page("b")
                isList(request) && request.path.contains("page=2") -> held.answer()
                isList(request) ->
                    json(Samples.page(listOf(Samples.cap("a")), total = 2, hasMore = true))
                else -> null
            }
        }
        val library = session.loaded()
        val inFolder = session.loaded(launch)

        val more = checkNotNull(library.loadMoreIfNeeded(library.caps.last()))
        held.arrived.await()
        checkNotNull(session.setPublic(inFolder.cap("b"), isPublic = false)).join()
        held.release.complete(Unit)
        more.join()

        assertEquals(listOf(true, false), library.caps.map { it.isPublic })
    }

    @Test
    fun aDeletedCapLeavesEveryLibraryThatHoldsIt() = runBlocking {
        val session = session { request ->
            when {
                isDelete(request) -> json("""{"success":true}""")
                isList(request) && request.path.contains("spaceId") -> page("a", "c")
                else -> null
            }
        }
        val library = session.loaded()
        val inFolder = session.loaded(launch)
        val inSpace = session.loaded(root.copy(scope = LibraryScope.Space("space_design")))

        checkNotNull(session.deleteNow(library.cap("b"))).join()

        assertEquals(listOf("a", "c"), library.ids)
        assertEquals(listOf("a", "c"), inFolder.ids)
        assertEquals(listOf("a", "c"), inSpace.ids)
        assertEquals(listOf(2, 2, 2), listOf(library.total, inFolder.total, inSpace.total))
    }

    @Test
    fun aPageRequestedBeforeADeleteDoesNotBringTheCapBack() = runBlocking {
        val held = HeldReply(page("a", "b", "c"))
        var lists = 0
        val session = session { request ->
            when {
                isDelete(request) -> json("""{"success":true}""")
                isList(request) -> {
                    lists += 1
                    if (lists == 2) held.answer() else null
                }
                else -> null
            }
        }
        val library = session.loaded()

        val refresh = library.refresh()
        held.arrived.await()
        checkNotNull(session.deleteNow(library.cap("b"))).join()
        held.release.complete(Unit)
        refresh.join()

        assertEquals(listOf("a", "c"), library.ids)
        assertEquals(2, library.total)
    }

    @Test
    fun aLaterPageLeavesOutADeletedCap() = runBlocking {
        val session = session { request ->
            when {
                isDelete(request) -> json("""{"success":true}""")
                isList(request) && request.path.contains("page=2") ->
                    json(
                        Samples.page(
                            listOf(Samples.cap("b"), Samples.cap("d")),
                            page = 2,
                            total = 4,
                        )
                    )
                isList(request) ->
                    json(
                        Samples.page(
                            listOf(Samples.cap("a"), Samples.cap("c")),
                            total = 4,
                            hasMore = true,
                        )
                    )
                else -> null
            }
        }
        val library = session.loaded()
        checkNotNull(session.deleteNow(Samples.decodedCap("b"))).join()

        checkNotNull(library.loadMoreIfNeeded(library.caps.last())).join()

        assertEquals(listOf("a", "c", "d"), library.ids)
    }
}
