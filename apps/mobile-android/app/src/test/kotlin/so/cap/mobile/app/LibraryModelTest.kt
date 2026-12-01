package so.cap.mobile.app

import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.isActive
import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapJson
import so.cap.kit.CapsPage
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.LibraryModel.Status

class LibraryModelTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val cache by lazy { SnapshotCache(folder.root) }
    private val toasts = ToastCenter(clock.scope)
    private val root = LibraryKey("org_cap", LibraryScope.Personal, folderId = null)
    private var server: ApiServer? = null

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun model(key: LibraryKey = root, handler: (RecordedRequest) -> Reply): LibraryModel {
        val started = ApiServer(handler)
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        return LibraryModel(
            key,
            api,
            cache,
            Samples.richie.userId,
            toasts,
            clock.scope,
            clock.scheduler.timeSource,
        )
    }

    private fun page(vararg ids: String, folders: List<String> = emptyList()) =
        json(Samples.page(ids.map { Samples.cap(it) }, folders))

    private suspend fun remember(vararg ids: String, key: LibraryKey = root) =
        cache.write(
            CapsPage.serializer(),
            CapJson.json.decodeFromString(
                CapsPage.serializer(),
                Samples.page(ids.map { Samples.cap(it) }),
            ),
            Samples.richie.userId,
            key.cacheKey,
        )

    private suspend fun saved(key: LibraryKey = root) =
        cache.read(CapsPage.serializer(), Samples.richie.userId, key.cacheKey)?.caps?.map { it.id }

    private val LibraryModel.ids
        get() = caps.map { it.id }

    private fun listRequests() = checkNotNull(server).count("GET", "/api/mobile/caps")

    private class Held(private val reply: Reply) {
        val arrived = CompletableDeferred<Unit>()
        val release = CompletableDeferred<Unit>()

        fun answer(): Reply {
            arrived.complete(Unit)
            runBlocking { release.await() }
            return reply
        }
    }

    @Test
    fun theFirstLoadShowsLoadingAndThenTheFirstPage() = runBlocking {
        val held = Held(page("a", "b", folders = listOf(Samples.folder("f1"))))
        val model = model { held.answer() }
        assertEquals(Status.Idle, model.status)

        val load = model.loadIfNeeded()
        held.arrived.await()
        assertEquals(Status.Loading, model.status)
        assertTrue(model.isEmpty)

        held.release.complete(Unit)
        load.join()
        assertEquals(Status.Loaded, model.status)
        assertEquals(listOf("a", "b"), model.ids)
        assertEquals(listOf("f1"), model.folders.map { it.id })
        assertEquals(2, model.total)
        val request = checkNotNull(server).requests.single()
        assertEquals("GET", request.method)
        assertEquals("/api/mobile/caps?page=1&limit=30", request.path)
    }

    @Test
    fun theRequestNamesTheSpaceAndTheFolder() = runBlocking {
        val key = LibraryKey("org_cap", LibraryScope.Space("space_design"), "folder_launch")
        val model = model(key) { page("a") }

        model.loadIfNeeded().join()

        assertEquals(
            "/api/mobile/caps?folderId=folder_launch&spaceId=space_design&page=1&limit=30",
            checkNotNull(server).requests.single().path,
        )
    }

    @Test
    fun aLibraryInsideAFolderKeepsNoFolders() = runBlocking {
        val key = LibraryKey("org_cap", LibraryScope.Personal, "folder_launch")
        val model = model(key) { page("a", folders = listOf(Samples.folder("f1"))) }

        model.loadIfNeeded().join()

        assertEquals(listOf("a"), model.ids)
        assertTrue(model.folders.isEmpty())
    }

    @Test
    fun theCacheKeyNamesTheOrganisationTheScopeAndTheFolder() {
        assertEquals("caps-org_cap-personal-root", root.cacheKey)
        assertEquals(
            "caps-org_cap-space_design-folder_launch",
            LibraryKey("org_cap", LibraryScope.Space("space_design"), "folder_launch").cacheKey,
        )
    }

    @Test
    fun theCachedPageIsShownBeforeTheServerAnswers() = runBlocking {
        remember("cached")
        val held = Held(page("fresh"))
        val model = model { held.answer() }

        val load = model.loadIfNeeded()
        held.arrived.await()
        assertEquals(Status.Loaded, model.status)
        assertEquals(listOf("cached"), model.ids)

        held.release.complete(Unit)
        load.join()
        assertEquals(listOf("fresh"), model.ids)
    }

    @Test
    fun theCacheOfAnotherLibraryIsNotShown() = runBlocking {
        remember("cached", key = LibraryKey("org_cap", LibraryScope.Personal, "folder_launch"))
        val held = Held(page("fresh"))
        val model = model { held.answer() }

        val load = model.loadIfNeeded()
        held.arrived.await()
        assertTrue(model.isEmpty)
        assertEquals(Status.Loading, model.status)

        held.release.complete(Unit)
        load.join()
    }

    @Test
    fun theFirstPageIsSavedForTheNextLaunch() = runBlocking {
        val model = model { page("a", "b") }

        model.loadIfNeeded().join()

        assertEquals(listOf("a", "b"), saved())
    }

    @Test
    fun aReplyToAnEarlierRefreshIsDiscarded() = runBlocking {
        val earlier = Held(page("old"))
        val model = model { if (listRequests() == 1) earlier.answer() else page("new") }

        val first = model.refresh()
        earlier.arrived.await()
        model.refresh().join()
        assertEquals(listOf("new"), model.ids)

        earlier.release.complete(Unit)
        first.join()
        assertEquals(listOf("new"), model.ids)
        assertEquals(Status.Loaded, model.status)
        assertEquals(listOf("new"), saved())
    }

    @Test
    fun aFailureOfAnEarlierRefreshIsDiscarded() = runBlocking {
        val earlier = Held(json("{}", status = 500))
        val model = model { if (listRequests() == 1) earlier.answer() else page() }

        val first = model.refresh()
        earlier.arrived.await()
        model.refresh().join()
        assertEquals(Status.Loaded, model.status)

        earlier.release.complete(Unit)
        first.join()
        assertEquals(Status.Loaded, model.status)
        assertNull(toasts.current.value)
    }

    @Test
    fun aFirstLoadThatFailsIsAnErrorAndCanBeTriedAgain() = runBlocking {
        var status = 500
        val model = model { json(Samples.page(listOf(Samples.cap("a"))), status) }

        model.loadIfNeeded().join()
        assertEquals(Status.Failed(CapApiError.Server(500)), model.status)
        assertNull(toasts.current.value)

        status = 200
        model.refresh().join()
        assertEquals(Status.Loaded, model.status)
        assertEquals(listOf("a"), model.ids)
    }

    @Test
    fun aRefreshThatFailsKeepsTheListAndShowsAToast() = runBlocking {
        var status = 200
        val model = model { json(Samples.page(listOf(Samples.cap("a"))), status) }
        model.loadIfNeeded().join()

        status = 500
        model.refresh().join()

        assertEquals(Status.Loaded, model.status)
        assertEquals(listOf("a"), model.ids)
        val toast = checkNotNull(toasts.current.value)
        assertEquals("Cap is having trouble right now. Try again shortly.", toast.message)
        assertEquals(Toast.Style.Error, toast.style)
    }

    @Test
    fun theCachedListStaysWhenTheServerCannotBeReached() = runBlocking {
        remember("cached")
        val model = model { page("fresh") }
        checkNotNull(server).close()

        model.loadIfNeeded().join()

        assertEquals(Status.Loaded, model.status)
        assertEquals(listOf("cached"), model.ids)
        assertEquals(
            "You're offline. Check your connection and try again.",
            toasts.current.value?.message,
        )
    }

    @Test
    fun withNoCacheAnUnreachableServerIsAnError() = runBlocking {
        val model = model { page("fresh") }
        checkNotNull(server).close()

        model.loadIfNeeded().join()

        assertEquals(Status.Failed(CapApiError.Offline), model.status)
    }

    @Test
    fun aLibraryRefreshedInTheLastTwentySecondsIsNotLoadedAgain() = runBlocking {
        val model = model { page("a") }
        model.loadIfNeeded().join()

        clock.advance(20.seconds - 1.milliseconds)
        model.loadIfNeeded().join()
        assertEquals(1, listRequests())

        clock.advance(1.milliseconds)
        model.loadIfNeeded().join()
        assertEquals(2, listRequests())
    }

    @Test
    fun aLibraryWhoseLastRefreshFailedIsLoadedAgainStraightAway() = runBlocking {
        var status = 200
        val model = model { json(Samples.page(listOf(Samples.cap("a"))), status) }
        model.loadIfNeeded().join()
        clock.advance(20.seconds)
        status = 500
        model.loadIfNeeded().join()
        assertEquals(2, listRequests())

        status = 200
        model.loadIfNeeded().join()

        assertEquals(3, listRequests())
    }

    @Test
    fun refreshingAnEmptyLibraryShowsLoadingAgain() = runBlocking {
        val later = Held(page("a"))
        val model = model { if (listRequests() == 1) page() else later.answer() }
        model.loadIfNeeded().join()
        assertEquals(Status.Loaded, model.status)

        val refresh = model.refresh()
        later.arrived.await()
        assertEquals(Status.Loading, model.status)

        later.release.complete(Unit)
        refresh.join()
        assertEquals(Status.Loaded, model.status)
    }

    @Test
    fun refreshingAListOnScreenKeepsItLoaded() = runBlocking {
        val later = Held(page("b"))
        val model = model { if (listRequests() == 1) page("a") else later.answer() }
        model.loadIfNeeded().join()

        val refresh = model.refresh()
        later.arrived.await()
        assertEquals(Status.Loaded, model.status)
        assertEquals(listOf("a"), model.ids)

        later.release.complete(Unit)
        refresh.join()
        assertEquals(listOf("b"), model.ids)
    }

    @Test
    fun aCancelledLibraryIgnoresItsReply() = runBlocking {
        val held = Held(page("a"))
        val model = model { held.answer() }

        val load = model.loadIfNeeded()
        held.arrived.await()
        model.cancel()
        held.release.complete(Unit)
        load.join()

        assertTrue(model.isEmpty)
        assertNull(saved())
        assertTrue(clock.scope.isActive)
    }
}
