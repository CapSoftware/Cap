package so.cap.mobile.app

import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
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
import so.cap.kit.CapJson
import so.cap.kit.CapsPage
import so.cap.kit.Folder
import so.cap.kit.SnapshotCache
import so.cap.kit.UploadPhase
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
    fun aNewFolderBringsTheListToTheTopOnlyOnce() {
        val model = model { page() }
        assertFalse(model.takeFolderInsertion())

        model.insert(Folder(id = "f_new", name = "Launch", parentId = null))

        assertTrue(model.takeFolderInsertion())
        assertFalse(model.takeFolderInsertion())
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

    private fun threePages(request: RecordedRequest): Reply {
        val number = pageNumber(request)
        return pageOf(
            (number - 1) * 30 + 1..minOf(number * 30, 75),
            page = number,
            total = 75,
            hasMore = number < 3,
        )
    }

    @Test
    fun sortingLoadsTheRestOfTheCollectionFirst() = runBlocking {
        val model = model(handler = ::threePages)
        model.loadIfNeeded().join()

        checkNotNull(model.selectSort(LibrarySort.NAME)).join()

        assertEquals(listOf(1, 2, 3), checkNotNull(server).requests.map(::pageNumber))
        assertEquals(ids(1..75).sorted(), model.ids)
        assertEquals(LibrarySort.NAME, model.sort)
        assertNull(model.sorting)
    }

    @Test
    fun aSortThatCannotLoadTheRestSaysSoAndKeepsTheOrder() = runBlocking {
        val model = model { request ->
            if (pageNumber(request) < 3) threePages(request) else json("{}", status = 500)
        }
        model.loadIfNeeded().join()

        checkNotNull(model.selectSort(LibrarySort.NAME)).join()

        assertEquals(LibrarySort.NEWEST, model.sort)
        assertNull(model.sorting)
        assertEquals(CapApiError.Server(500).description, toasts.current.value?.message)
    }

    @Test
    fun aCollectionTooLargeToLoadAtOnceOnlyOffersNewestFirst() = runBlocking {
        val model = model { pageOf(1..30, page = 1, total = 601, hasMore = true) }
        model.loadIfNeeded().join()

        assertEquals(listOf(LibrarySort.NEWEST), model.availableSorts)
        assertNull(model.selectSort(LibrarySort.NAME))
    }

    @Test
    fun refreshingKeepsEveryLoadedCapAndTheirOrder() = runBlocking {
        val model = model(handler = ::threePages)
        model.loadIfNeeded().join()
        checkNotNull(model.selectSort(LibrarySort.OLDEST)).join()
        val before = model.ids

        model.refresh().join()

        assertEquals(LibrarySort.OLDEST, model.sort)
        assertEquals(before, model.ids)
        assertEquals(listOf(1, 2, 3, 1, 2, 3), checkNotNull(server).requests.map(::pageNumber))
    }

    @Test
    fun comingBackKeepsThePagesBelowTheFirstOne() = runBlocking {
        var added = false
        val model = model { request ->
            if (added && pageNumber(request) == 1) {
                pageOf(1..29, page = 1, total = 76, hasMore = true, extra = listOf("new"))
            } else {
                threePages(request)
            }
        }
        model.loadIfNeeded().join()
        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()
        added = true
        clock.advance(LibraryModel.REFRESH_AFTER)

        model.loadIfNeeded().join()

        assertEquals(listOf("new") + ids(1..60), model.ids.sortedBy { it != "new" })
        assertEquals(76, model.total)
        assertTrue(model.hasMore)
        assertEquals(listOf(1, 2, 1), checkNotNull(server).requests.map(::pageNumber))
    }

    @Test
    fun comingBackAfterACapWasDeletedElsewhereLoadsTheSamePagesAgain() = runBlocking {
        var deleted = false
        val model = model { request ->
            when {
                !deleted -> threePages(request)
                pageNumber(request) == 1 -> pageOf(2..31, page = 1, total = 74, hasMore = true)
                else -> pageOf(32..61, page = 2, total = 74, hasMore = true)
            }
        }
        model.loadIfNeeded().join()
        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()
        deleted = true
        clock.advance(LibraryModel.REFRESH_AFTER)

        model.loadIfNeeded().join()

        assertEquals(ids(2..61), model.ids)
        assertEquals(listOf(1, 2, 1, 2), checkNotNull(server).requests.map(::pageNumber))
    }

    @Test
    fun afterACapIsDeletedTheNextPageDoesNotSkipOne() = runBlocking {
        var deleted = false
        val model = model { request ->
            if (deleted) pageOf(2..31, page = 1, total = 44, hasMore = true)
            else pageOf(1..30, page = 1, total = 45, hasMore = true)
        }
        model.loadIfNeeded().join()
        model.remove("c1")
        deleted = true

        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()

        assertEquals(ids(2..31), model.ids)
        assertTrue(model.hasMore)
    }

    @Test
    fun aPrefetchedFolderIsQuietAndReadyToOpen() = runBlocking {
        val key = root.copy(folderId = "folder_launch")
        val model = model(key) { processingPage("a", "b") }

        checkNotNull(model.prefetch(expected = 2)).join()

        assertEquals(listOf("a", "b"), model.ids)
        assertFalse(model.isPolling)
        assertNull(model.prefetch(expected = 2))
        model.loadIfNeeded().join()
        assertEquals(1, listRequests())
        assertTrue(model.isPolling)
    }

    @Test
    fun aPrefetchTrustsASavedPageOfTheSameSize() = runBlocking {
        val key = root.copy(folderId = "folder_launch")
        remember("a", "b", key = key)
        val model = model(key) { page("fresh") }

        checkNotNull(model.prefetch(expected = 2)).join()

        assertEquals(listOf("a", "b"), model.ids)
        assertEquals(0, listRequests())
    }

    @Test
    fun aSavedPageThatIsBehindShowsUntilThePrefetchGetsThrough() = runBlocking {
        val key = root.copy(folderId = "folder_launch")
        remember("a", key = key)
        var online = false
        val model = model(key) { if (online) page("b", "a") else json("{}", status = 503) }

        checkNotNull(model.prefetch(expected = 2)).join()
        assertEquals(listOf("a"), model.ids)
        online = true
        checkNotNull(model.prefetch(expected = 2)).join()

        assertEquals(listOf("b", "a"), model.ids)
    }

    @Test
    fun aPrefetchThatFailsSaysNothing() = runBlocking {
        val model = model(root.copy(folderId = "folder_launch")) { json("{}", status = 500) }

        checkNotNull(model.prefetch(expected = 2)).join()

        assertEquals(Status.Idle, model.status)
        assertNull(toasts.current.value)
    }

    @Test
    fun offlineSavedCapsAreOnlyClaimedWhenASnapshotExists() = runBlocking {
        val model = model { page("a") }
        model.loadIfNeeded().join()
        assertEquals(false, model.showingOfflineCache)

        checkNotNull(server).close()
        model.refresh().join()

        assertEquals(true, model.showingOfflineCache)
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
    fun aRefreshThatFailsKeepsTheListAndSaysWhyInThePage() = runBlocking {
        var status = 200
        val model = model { json(Samples.page(listOf(Samples.cap("a"))), status) }
        model.loadIfNeeded().join()

        status = 500
        model.refresh().join()

        assertEquals(Status.Loaded, model.status)
        assertEquals(listOf("a"), model.ids)
        assertEquals(
            "Cap is having trouble right now. Try again shortly.",
            model.refreshError?.description,
        )
        assertEquals(null, toasts.current.value)
    }

    @Test
    fun theCachedListStaysWhenTheServerCannotBeReached() = runBlocking {
        remember("cached")
        val model = model { page("fresh") }
        checkNotNull(server).close()

        model.loadIfNeeded().join()

        assertEquals(Status.Loaded, model.status)
        assertEquals(listOf("cached"), model.ids)
        assertEquals(true, model.showingOfflineCache)
        assertEquals(null, toasts.current.value)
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

    private fun ids(range: IntRange) = range.map { "c$it" }

    private fun pageOf(
        range: IntRange,
        page: Int,
        total: Int,
        hasMore: Boolean,
        extra: List<String> = emptyList(),
    ) =
        json(
            Samples.page(
                (extra + ids(range)).map { Samples.cap(it) },
                emptyList(),
                page,
                total,
                hasMore,
            )
        )

    private fun pageNumber(request: RecordedRequest) =
        request.path.substringAfter("page=").substringBefore('&').toInt()

    @Test
    fun theNextPageLoadsWellBeforeTheEnd() = runBlocking {
        val model = model { request ->
            if (pageNumber(request) == 1) {
                pageOf(1..30, page = 1, total = 45, hasMore = true)
            } else {
                pageOf(31..45, page = 2, total = 45, hasMore = false)
            }
        }
        model.loadIfNeeded().join()
        assertTrue(model.hasMore)

        assertNull(model.loadMoreIfNeeded(model.caps[11]))
        assertEquals(1, listRequests())

        checkNotNull(model.loadMoreIfNeeded(model.caps[12])).join()

        assertEquals("/api/mobile/caps?page=2&limit=30", checkNotNull(server).requests.last().path)
        assertEquals(ids(1..45), model.ids)
        assertEquals(45, model.total)
        assertEquals(false, model.hasMore)
        assertEquals(false, model.isLoadingMore)
        assertNull(model.loadMoreIfNeeded(model.caps.last()))
        assertEquals(2, listRequests())
        assertEquals(ids(1..30), saved())
    }

    @Test
    fun aCapThatIsNotInTheListLoadsNothing() = runBlocking {
        val model = model { pageOf(1..30, page = 1, total = 45, hasMore = true) }
        model.loadIfNeeded().join()
        val stranger = model.caps.last().copy(id = "stranger")

        assertNull(model.loadMoreIfNeeded(stranger))
        assertEquals(1, listRequests())
    }

    @Test
    fun onlyOnePageIsRequestedAtATime() = runBlocking {
        val held = Held(pageOf(31..45, page = 2, total = 45, hasMore = false))
        val model = model { request ->
            if (pageNumber(request) == 1) {
                pageOf(1..30, page = 1, total = 45, hasMore = true)
            } else {
                held.answer()
            }
        }
        model.loadIfNeeded().join()

        val more = checkNotNull(model.loadMoreIfNeeded(model.caps.last()))
        held.arrived.await()
        assertTrue(model.isLoadingMore)
        assertNull(model.loadMoreIfNeeded(model.caps.last()))

        held.release.complete(Unit)
        more.join()
        assertEquals(2, listRequests())
        assertEquals(false, model.isLoadingMore)
    }

    @Test
    fun capsAlreadyInTheListAreNotAddedTwice() = runBlocking {
        val model = model { request ->
            if (pageNumber(request) == 1) {
                pageOf(1..30, page = 1, total = 32, hasMore = true)
            } else {
                pageOf(31..32, page = 2, total = 33, hasMore = false, extra = listOf("c29", "c30"))
            }
        }
        model.loadIfNeeded().join()

        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()

        assertEquals(ids(1..32), model.ids)
        assertEquals(33, model.total)
    }

    @Test
    fun aRefreshLoadsThePagesThatWereLoadedAndPagingGoesOn() = runBlocking {
        val model = model { request ->
            val number = pageNumber(request)
            pageOf((number - 1) * 30 + 1..number * 30, number, total = 90, hasMore = number < 3)
        }
        model.loadIfNeeded().join()
        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()

        model.refresh().join()
        assertEquals(ids(1..60), model.ids)
        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()

        assertEquals(listOf(1, 2, 1, 2, 3), checkNotNull(server).requests.map(::pageNumber))
        assertEquals(ids(1..90), model.ids)
    }

    @Test
    fun anEmptyPageWithMoreToComeLoadsTheNextOne() = runBlocking {
        val model = model { request ->
            when (pageNumber(request)) {
                1 -> pageOf(1..30, page = 1, total = 90, hasMore = true)
                2 -> pageOf(IntRange.EMPTY, page = 2, total = 90, hasMore = true)
                else -> pageOf(61..90, page = 3, total = 90, hasMore = false)
            }
        }
        model.loadIfNeeded().join()

        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()

        assertEquals(listOf(1, 2, 3), checkNotNull(server).requests.map(::pageNumber))
        assertEquals(ids(1..30) + ids(61..90), model.ids)
        assertEquals(false, model.hasMore)
    }

    @Test
    fun anEmptyFirstPageWithMoreToComeLoadsTheNextOne() = runBlocking {
        val model = model { request ->
            when (pageNumber(request)) {
                1 -> pageOf(IntRange.EMPTY, page = 1, total = 60, hasMore = true)
                else -> pageOf(31..60, page = 2, total = 60, hasMore = false)
            }
        }

        model.loadIfNeeded().join()

        assertEquals(listOf(1, 2), checkNotNull(server).requests.map(::pageNumber))
        assertEquals(ids(31..60), model.ids)
        assertEquals(false, model.hasMore)
        assertEquals(false, model.isLoadingMore)
    }

    @Test
    fun anEmptyPageThatDoesNotMoveOnEndsThePaging() = runBlocking {
        val model = model { request ->
            if (pageNumber(request) == 1) {
                pageOf(1..30, page = 1, total = 45, hasMore = true)
            } else {
                pageOf(IntRange.EMPTY, page = 2, total = 45, hasMore = true)
            }
        }
        model.loadIfNeeded().join()

        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()

        assertEquals(listOf(1, 2, 3), checkNotNull(server).requests.map(::pageNumber))
        assertEquals(false, model.hasMore)
        assertEquals(ids(1..30), model.ids)
    }

    @Test
    fun theNextRequestFollowsTheServersPageNumber() = runBlocking {
        val model = model { request ->
            when (val number = pageNumber(request)) {
                1 -> pageOf(1..30, page = 1, total = 90, hasMore = true)
                else ->
                    pageOf(
                        (number - 1) * 30 + 1..number * 30,
                        page = number,
                        total = 90,
                        hasMore = number < 3,
                    )
            }
        }
        model.loadIfNeeded().join()

        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()
        assertTrue(model.hasMore)
        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()

        assertEquals(listOf(1, 2, 3), checkNotNull(server).requests.map(::pageNumber))
        assertEquals(ids(1..90), model.ids)
        assertEquals(false, model.hasMore)
    }

    @Test
    fun aPageThatFailsOffersARetryAndStopsLoadingOnItsOwn() = runBlocking {
        var status = 500
        val model = model { request ->
            if (pageNumber(request) == 1) {
                pageOf(1..30, page = 1, total = 45, hasMore = true)
            } else {
                json(
                    Samples.page(ids(31..45).map { Samples.cap(it) }, page = 2, total = 45),
                    status,
                )
            }
        }
        model.loadIfNeeded().join()

        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()
        assertEquals(CapApiError.Server(500), model.loadMoreError)
        assertEquals(false, model.isLoadingMore)
        assertEquals(ids(1..30), model.ids)
        assertNull(toasts.current.value)
        assertNull(model.loadMoreIfNeeded(model.caps.last()))
        assertEquals(2, listRequests())

        status = 200
        checkNotNull(model.retryLoadMore()).join()
        assertNull(model.loadMoreError)
        assertEquals(ids(1..45), model.ids)
        assertEquals(3, listRequests())
    }

    @Test
    fun aRetryThatFailsOffersTheRetryAgain() = runBlocking {
        val model = model { request ->
            if (pageNumber(request) == 1) {
                pageOf(1..30, page = 1, total = 45, hasMore = true)
            } else {
                json("{}", status = 500)
            }
        }
        model.loadIfNeeded().join()
        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()

        val retry = checkNotNull(model.retryLoadMore())
        retry.join()

        assertEquals(CapApiError.Server(500), model.loadMoreError)
    }

    @Test
    fun aRefreshClearsAFailedPage() = runBlocking {
        val model = model { request ->
            if (pageNumber(request) == 1) {
                pageOf(1..30, page = 1, total = 45, hasMore = true)
            } else {
                json("{}", status = 500)
            }
        }
        model.loadIfNeeded().join()
        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()

        model.refresh().join()

        assertNull(model.loadMoreError)
    }

    @Test
    fun aPageRequestedBeforeARefreshIsDiscarded() = runBlocking {
        val held = Held(pageOf(31..45, page = 2, total = 45, hasMore = false))
        val model = model { request ->
            when {
                pageNumber(request) == 2 && listRequests() == 2 -> held.answer()
                pageNumber(request) == 2 -> pageOf(61..62, page = 2, total = 32, hasMore = false)
                listRequests() == 1 -> pageOf(1..30, page = 1, total = 45, hasMore = true)
                else -> pageOf(101..130, page = 1, total = 32, hasMore = true)
            }
        }
        model.loadIfNeeded().join()

        val more = checkNotNull(model.loadMoreIfNeeded(model.caps.last()))
        held.arrived.await()
        model.refresh().join()
        held.release.complete(Unit)
        more.join()

        assertEquals(ids(101..130), model.ids)
        assertEquals(32, model.total)
        assertTrue(model.hasMore)
        assertEquals(false, model.isLoadingMore)

        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()
        assertEquals(2, pageNumber(checkNotNull(server).requests.last()))
        assertEquals(ids(101..130) + ids(61..62), model.ids)
    }

    @Test
    fun aPageFailureFromBeforeARefreshIsDiscarded() = runBlocking {
        val held = Held(json("{}", status = 500))
        val model = model { request ->
            if (pageNumber(request) == 2) {
                held.answer()
            } else {
                pageOf(1..30, page = 1, total = 45, hasMore = true)
            }
        }
        model.loadIfNeeded().join()

        val more = checkNotNull(model.loadMoreIfNeeded(model.caps.last()))
        held.arrived.await()
        model.refresh().join()
        held.release.complete(Unit)
        more.join()

        assertNull(model.loadMoreError)
        assertEquals(false, model.isLoadingMore)
    }

    private fun isStatuses(request: RecordedRequest) =
        request.method == "POST" && request.path == "/api/mobile/caps/statuses"

    private fun statusRequests() = checkNotNull(server).count("POST", "/api/mobile/caps/statuses")

    private fun processingPage(vararg ids: String) =
        json(Samples.page(ids.map { Samples.cap(it, upload = Samples.processing(10)) }))

    private val LibraryModel.progress
        get() = caps.map { it.upload?.processingProgress }

    @Test
    fun theWaitBetweenPollsGrowsFromThreeSecondsToFifteen() {
        val start = clock.scheduler.timeSource.markNow()
        val polled = mutableListOf<Long>()
        val job =
            clock.scope.launch {
                pollWithBackoff(LibraryModel.POLL_FIRST, LibraryModel.POLL_LONGEST) {
                    polled += start.elapsedNow().inWholeMilliseconds
                    polled.size == 7
                }
            }

        clock.advance(2999.milliseconds)
        assertTrue(polled.isEmpty())
        clock.advance(1.milliseconds)
        assertEquals(listOf(3000L), polled)
        clock.advance(5.minutes)

        assertEquals(listOf(3000L, 7500L, 14250L, 24375L, 39375L, 54375L, 69375L), polled)
        assertTrue(job.isCompleted)
    }

    @Test
    fun aListWithAnOwnProcessingCapIsPolledAfterThreeSeconds() = runBlocking {
        val asked = CompletableDeferred<RecordedRequest>()
        val model = model { request ->
            if (isStatuses(request)) {
                asked.complete(request)
                json(Samples.statuses("a" to Samples.processing(40)))
            } else {
                json(
                    Samples.page(
                        listOf(
                            Samples.cap("a", upload = Samples.processing(10)),
                            Samples.cap("b", owned = false, upload = Samples.processing(10)),
                            Samples.cap("c"),
                            Samples.cap("d", upload = Samples.upload("error")),
                            Samples.cap("e", upload = Samples.upload("complete")),
                        )
                    )
                )
            }
        }
        model.loadIfNeeded().join()
        assertTrue(model.isPolling)

        clock.advance(LibraryModel.POLL_FIRST)

        assertEquals("""{"ids":["a"]}""", asked.await().body)
    }

    @Test
    fun aListWithNothingOfTheUsersProcessingIsNotPolled() = runBlocking {
        val model = model {
            json(
                Samples.page(
                    listOf(
                        Samples.cap("b", owned = false, upload = Samples.processing(10)),
                        Samples.cap("c"),
                        Samples.cap("d", upload = Samples.upload("error")),
                        Samples.cap("e", upload = Samples.upload("complete")),
                    )
                )
            )
        }

        model.loadIfNeeded().join()

        assertEquals(false, model.isPolling)
        assertTrue(model.pollOnce())
        assertEquals(0, statusRequests())
    }

    @Test
    fun aPollUpdatesTheProgressAndGoesOn() = runBlocking {
        val model = model { request ->
            if (isStatuses(request)) {
                json(Samples.statuses("a" to Samples.processing(40)))
            } else {
                processingPage("a", "b")
            }
        }
        model.loadIfNeeded().join()

        assertEquals(false, model.pollOnce())

        assertEquals(listOf(40.0, 10.0), model.progress)
        assertEquals(1, listRequests())
        assertTrue(model.isPolling)
    }

    @Test
    fun searchCanLoadPageTwoAfterPausingTheFinalProcessingRefresh() = runBlocking {
        val held = Held(page("stale"))
        val model = model { request ->
            when {
                isStatuses(request) -> json(Samples.statuses("a" to null))
                pageNumber(request) == 2 -> pageOf(2..2, page = 2, total = 2, hasMore = false)
                listRequests() == 1 ->
                    json(
                        Samples.page(
                            listOf(Samples.cap("a", upload = Samples.processing(10))),
                            total = 2,
                            hasMore = true,
                        )
                    )
                listRequests() == 2 -> held.answer()
                else -> page("unexpected")
            }
        }
        model.loadIfNeeded().join()
        clock.advance(LibraryModel.POLL_FIRST)
        held.arrived.await()
        try {
            assertTrue(model.refreshing)
            assertNull(model.caps.single().upload)
            model.pausePolling()
            model.loadIfNeeded(resumingSearch = true).join()
            assertFalse(model.refreshing)
            assertFalse(model.isPolling)
            assertEquals(2, listRequests())
            checkNotNull(model.loadMoreForSearch()).join()
            assertEquals(listOf("a", "c2"), model.ids)
            assertFalse(model.hasMore)
        } finally {
            held.release.complete(Unit)
        }
    }

    @Test
    fun onlyCancellingTheCurrentRefreshReopensPaging() = runBlocking {
        val older = Held(page("older"))
        val newer = Held(page("newer"))
        val model = model { request ->
            when {
                pageNumber(request) == 2 -> pageOf(2..2, page = 2, total = 2, hasMore = false)
                listRequests() == 1 -> pageOf(1..1, page = 1, total = 2, hasMore = true)
                listRequests() == 2 -> older.answer()
                else -> newer.answer()
            }
        }
        model.loadIfNeeded().join()
        try {
            val old = model.refresh(forSearch = true)
            older.arrived.await()
            val current = model.refresh(forSearch = true)
            newer.arrived.await()
            old.cancelAndJoin()
            assertTrue(model.refreshing)
            assertNull(model.loadMoreForSearch())
            current.cancelAndJoin()
            assertFalse(model.refreshing)
            checkNotNull(model.loadMoreForSearch()).join()
            assertEquals(listOf("c1", "c2"), model.ids)
        } finally {
            older.release.complete(Unit)
            newer.release.complete(Unit)
        }
    }

    @Test
    fun aCapThatHasNoUploadLeftRefreshesTheListAndEndsThePolling() = runBlocking {
        val model = model { request ->
            when {
                isStatuses(request) -> json(Samples.statuses("a" to null))
                listRequests() == 1 -> processingPage("a")
                else -> page("a", "new")
            }
        }
        model.loadIfNeeded().join()

        assertTrue(model.pollOnce())

        assertEquals(listOf("a", "new"), model.ids)
        assertEquals(listOf(null, null), model.progress)
        assertEquals(false, model.isPolling)
    }

    @Test
    fun theOtherCapsAreStillPolledWhenTheRefreshAfterAFinishedCapFails() = runBlocking {
        val model = model { request ->
            when {
                isStatuses(request) && request.body.contains("\"a\"") ->
                    json(Samples.statuses("a" to null, "b" to Samples.processing(40)))
                isStatuses(request) -> json(Samples.statuses("b" to Samples.processing(70)))
                listRequests() == 1 -> processingPage("a", "b")
                else -> json("{}", status = 500)
            }
        }
        model.loadIfNeeded().join()

        assertEquals(false, model.pollOnce())
        assertEquals(listOf(null, 40.0), model.progress)
        assertEquals(false, model.pollOnce())

        assertEquals(listOf(null, 70.0), model.progress)
        assertEquals(1, checkNotNull(server).requests.count { it.body == """{"ids":["b"]}""" })
        assertEquals(3, listRequests())
    }

    @Test
    fun theRefreshAfterTheLastFinishedCapIsTriedAgainUntilItArrives() = runBlocking {
        val model = model { request ->
            when {
                isStatuses(request) -> json(Samples.statuses("a" to null))
                listRequests() == 1 -> processingPage("a")
                listRequests() == 2 -> json("{}", status = 500)
                else -> json(Samples.page(listOf(Samples.cap("a", title = "Ready"))))
            }
        }
        model.loadIfNeeded().join()

        assertEquals(false, model.pollOnce())
        assertEquals("Cap a", model.caps.single().title)
        assertTrue(model.pollOnce())

        assertEquals(3, listRequests())
        assertEquals(1, statusRequests())
        assertEquals("Ready", model.caps.single().title)
        assertTrue(model.pollOnce())
        assertEquals(3, listRequests())
    }

    @Test
    fun aCapWhoseUploadIsCompleteRefreshesTheList() = runBlocking {
        val model = model { request ->
            when {
                isStatuses(request) -> json(Samples.statuses("a" to Samples.upload("complete")))
                else -> processingPage("a")
            }
        }
        model.loadIfNeeded().join()

        assertTrue(model.pollOnce())

        assertEquals(2, listRequests())
        assertTrue(model.isPolling)
    }

    @Test
    fun aCapThatFailsToProcessIsNotAskedAboutAgain() = runBlocking {
        val model = model { request ->
            if (isStatuses(request)) {
                json(Samples.statuses("a" to Samples.upload("error")))
            } else {
                processingPage("a")
            }
        }
        model.loadIfNeeded().join()

        assertEquals(false, model.pollOnce())
        assertEquals(UploadPhase.ERROR, model.caps.single().upload?.phase)
        assertTrue(model.pollOnce())

        assertEquals(1, statusRequests())
        assertEquals(1, listRequests())
    }

    @Test
    fun aPollThatFailsIsTriedAgain() = runBlocking {
        val model = model { request ->
            if (isStatuses(request)) json("{}", status = 500) else processingPage("a")
        }
        model.loadIfNeeded().join()

        assertEquals(false, model.pollOnce())

        assertEquals(listOf(10.0), model.progress)
        assertNull(toasts.current.value)
        assertEquals(1, listRequests())
    }

    @Test
    fun aPollThatIsRefusedEndsThePolling() = runBlocking {
        val model = model { request ->
            if (isStatuses(request)) json("{}", status = 401) else processingPage("a")
        }
        model.loadIfNeeded().join()

        assertTrue(model.pollOnce())

        assertEquals(1, listRequests())
    }

    @Test
    fun aStatusForACapThatLeftTheListIsIgnored() = runBlocking {
        val held = Held(json(Samples.statuses("a" to null)))
        val model = model { request ->
            when {
                isStatuses(request) -> held.answer()
                listRequests() == 1 -> processingPage("a")
                else -> page("b")
            }
        }
        model.loadIfNeeded().join()

        val poll = async { model.pollOnce() }
        held.arrived.await()
        model.refresh().join()
        held.release.complete(Unit)

        assertEquals(false, poll.await())
        assertEquals(listOf("b"), model.ids)
        assertEquals(2, listRequests())
    }

    @Test
    fun aRefreshWithNothingProcessingEndsThePolling() = runBlocking {
        val model = model { if (listRequests() == 1) processingPage("a") else page("a") }
        model.loadIfNeeded().join()
        assertTrue(model.isPolling)

        model.refresh().join()

        assertEquals(false, model.isPolling)
    }

    @Test
    fun aRefreshStartsTheWaitAgain() = runBlocking {
        val asked = CompletableDeferred<Unit>()
        val model = model { request ->
            if (isStatuses(request)) {
                asked.complete(Unit)
                json(Samples.statuses("a" to Samples.processing(40)))
            } else {
                processingPage("a")
            }
        }
        model.loadIfNeeded().join()
        clock.advance(2.seconds)
        model.refresh().join()
        assertTrue(model.isPolling)

        clock.advance(LibraryModel.POLL_FIRST - 100.milliseconds)
        assertEquals(0, statusRequests())
        clock.advance(100.milliseconds)
        asked.await()

        assertEquals(1, statusRequests())
    }

    @Test
    fun aLaterPageWithAProcessingCapStartsThePolling() = runBlocking {
        val model = model { request ->
            if (pageNumber(request) == 1) {
                pageOf(1..30, page = 1, total = 31, hasMore = true)
            } else {
                json(
                    Samples.page(
                        listOf(Samples.cap("late", upload = Samples.processing(10))),
                        page = 2,
                        total = 31,
                    )
                )
            }
        }
        model.loadIfNeeded().join()
        assertEquals(false, model.isPolling)

        checkNotNull(model.loadMoreIfNeeded(model.caps.last())).join()

        assertTrue(model.isPolling)
    }

    @Test
    fun aPausedLibraryStopsPollingUntilItIsShownAgain() = runBlocking {
        val model = model { processingPage("a") }
        model.loadIfNeeded().join()

        model.pausePolling()
        assertEquals(false, model.isPolling)

        model.loadIfNeeded().join()
        assertTrue(model.isPolling)
        assertEquals(1, listRequests())
    }

    @Test
    fun aListThatArrivesAfterThePauseDoesNotStartPolling() = runBlocking {
        val held = Held(processingPage("a"))
        val model = model { request ->
            if (isStatuses(request)) json(Samples.statuses("a" to Samples.processing(40)))
            else held.answer()
        }
        val load = model.loadIfNeeded()
        held.arrived.await()

        model.pausePolling()
        held.release.complete(Unit)
        load.join()
        assertEquals(listOf("a"), model.ids)
        assertEquals(false, model.isPolling)

        clock.advance(1.minutes)
        assertEquals(0, statusRequests())
    }

    @Test
    fun aCancelledLibraryStopsPolling() = runBlocking {
        val model = model { processingPage("a") }
        model.loadIfNeeded().join()

        model.cancel()

        assertEquals(false, model.isPolling)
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
