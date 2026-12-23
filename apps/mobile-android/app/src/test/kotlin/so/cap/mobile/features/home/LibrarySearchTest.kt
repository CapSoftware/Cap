package so.cap.mobile.features.home

import androidx.compose.runtime.snapshotFlow
import java.io.File
import java.time.Instant
import kotlin.time.Duration.Companion.minutes
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.HeldReply
import so.cap.mobile.app.LibraryKey
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.LibrarySort
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.PhoneItem
import so.cap.mobile.app.Samples
import so.cap.mobile.app.SessionModel

class LibrarySearchTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val personal = LibraryKey("org", LibraryScope.Personal, null)
    private val cache by lazy { SnapshotCache(folder.root) }

    private fun ApiServer.library(
        key: LibraryKey = personal,
        userId: String = Samples.richie.userId,
    ): LibraryModel = session(userId).library(key)

    private fun ApiServer.session(userId: String = Samples.richie.userId): SessionModel {
        val credentials = Samples.richie.copy(userId = userId)
        val api = CapApi(environment, "Cap-Android/test", credentials = { credentials })
        return SessionModel(api, cache, credentials, clock.scope, clock.scheduler.timeSource)
    }

    @Test
    fun onlyVisibleTitlesAndFolderNamesMatchInTheSelectedOrder() = runBlocking {
        val caps =
            listOf(
                Samples.cap("z", title = "Zürich café"),
                Samples.cap("a", title = "A café"),
                Samples.cap("cafe", title = "Walkthrough"),
                Samples.cap("bad/id", title = "Other café"),
                Samples.cap("blank", title = ""),
            )
        val folders = listOf(Samples.folder("f", "Café team"), Samples.folder("cafe", "Private"))
        ApiServer { json(Samples.page(caps, folders)) }
            .use { server ->
                val library = server.library()
                library.loadIfNeeded().join()
                library.selectSort(LibrarySort.NAME)

                val index = LibraryIndex(library, "Untitled", "Screenshot")
                val matches = index.rows("  CAFE ")
                assertEquals(listOf("a", "z"), matches.caps.map { it.second.id })
                assertEquals(listOf("f"), matches.folders.map { it.id })
                assertEquals(3, matches.count)
                assertEquals(1, index.rows("untitled").count)
                assertEquals(0, index.rows("owner").count)
                assertEquals(6, index.rows("   ").count)
                assertEquals(6, index.rows(null).count)
                assertEquals(1, server.requests.size)
            }
    }

    @Test
    fun searchLoadsOnePagePerRequestAndKeepsLaterMatchesOnReturn() = runBlocking {
        val key = LibraryKey("org", LibraryScope.Space("design"), "review")
        ApiServer { request ->
            val page = request.path.substringAfter("page=").substringBefore('&').toInt()
            val caps =
                when (page) {
                    1 -> listOf(Samples.cap("one"))
                    2 -> emptyList()
                    else -> listOf(Samples.cap("three", title = "Checkout"))
                }
            json(Samples.page(caps, page = page, total = 72, hasMore = page < 3))
        }
            .use { server ->
                val library = server.library(key)
                library.loadIfNeeded().join()
                assertEquals(
                    0,
                    LibraryIndex(library, "Untitled", "Screenshot").rows("checkout").count,
                )
                assertTrue(library.hasMore)
                assertEquals(1, server.requests.size)

                checkNotNull(library.loadMoreForSearch()).join()
                assertEquals(2, server.requests.size)
                assertEquals(
                    0,
                    LibraryIndex(library, "Untitled", "Screenshot").rows("checkout").count,
                )
                assertTrue(library.hasMore)

                checkNotNull(library.loadMoreForSearch()).join()
                assertFalse(library.hasMore)
                assertNull(library.loadMoreForSearch())
                library.pausePolling()
                clock.advance(1.minutes)
                library.loadIfNeeded(resumingSearch = true).join()
                assertEquals(
                    "three",
                    LibraryIndex(library, "Untitled", "Screenshot")
                        .rows("checkout")
                        .caps
                        .single()
                        .second
                        .id,
                )
                assertEquals(
                    (1..3).map {
                        "/api/mobile/caps?folderId=review&spaceId=design&page=$it&limit=30"
                    },
                    server.requests.map { it.path },
                )
            }
    }

    @Test
    fun aFailedPageLeavesMatchesVisibleAndRetriesTheSamePage() = runBlocking {
        var refused = true
        ApiServer { request ->
            when {
                "page=1" in request.path ->
                    json(Samples.page(listOf(Samples.cap("one")), hasMore = true))
                refused -> json("{}", status = 500)
                else -> json(Samples.page(listOf(Samples.cap("two")), page = 2))
            }
        }
            .use { server ->
                val library = server.library()
                library.loadIfNeeded().join()
                checkNotNull(library.loadMoreForSearch()).join()
                assertEquals(CapApiError.Server(500), library.loadMoreError)
                assertEquals(1, LibraryIndex(library, "Untitled", "Screenshot").rows("cap").count)
                refused = false
                checkNotNull(library.loadMoreForSearch()).join()
                assertNull(library.loadMoreError)
                assertEquals(2, LibraryIndex(library, "Untitled", "Screenshot").rows("cap").count)
                assertEquals(2, server.requests.count { "page=2" in it.path })
            }
    }

    @Test
    fun aSearchCannotUseTheOldPageNumberDuringRefresh() = runBlocking {
        val page = json(Samples.page(listOf(Samples.cap("one")), hasMore = true))
        val held = HeldReply(page)
        var refreshing = false
        ApiServer { request ->
            when {
                "page=2" in request.path ->
                    json(Samples.page(listOf(Samples.cap("two")), page = 2, hasMore = true))
                refreshing && "page=1" in request.path -> held.answer()
                else -> page
            }
        }
            .use { server ->
                val library = server.library()
                library.loadIfNeeded().join()
                checkNotNull(library.loadMoreForSearch()).join()
                refreshing = true
                val refresh = library.refresh(forSearch = true)
                held.arrived.await()
                try {
                    assertNull(library.loadMoreForSearch())
                } finally {
                    held.release.complete(Unit)
                    refresh.join()
                }
                assertEquals(listOf("one", "two"), library.caps.map { it.id })
                assertFalse(server.requests.any { "page=3" in it.path })
                checkNotNull(library.loadMoreForSearch()).join()
                assertTrue(server.requests.any { "page=3" in it.path })
            }
    }

    @Test
    fun aStaleRequestCannotBlockANewPageOrReplaceItsMatches() = runBlocking {
        val stale = HeldReply(json(Samples.page(listOf(Samples.cap("old")), page = 2)))
        var refreshed = false
        ApiServer { request ->
            when {
                "page=1" in request.path ->
                    json(Samples.page(listOf(Samples.cap("one")), hasMore = true))
                !refreshed -> stale.answer()
                else -> json(Samples.page(listOf(Samples.cap("new")), page = 2))
            }
        }
            .use { server ->
                val library = server.library()
                library.loadIfNeeded().join()
                val old = checkNotNull(library.loadMoreForSearch())
                stale.arrived.await()
                try {
                    refreshed = true
                    library.refresh(forSearch = true).join()
                    checkNotNull(library.loadMoreForSearch()).join()
                    assertEquals(
                        1,
                        LibraryIndex(library, "Untitled", "Screenshot").rows("new").count,
                    )
                } finally {
                    stale.release.complete(Unit)
                    old.join()
                }
                assertEquals(0, LibraryIndex(library, "Untitled", "Screenshot").rows("old").count)
                assertEquals(1, LibraryIndex(library, "Untitled", "Screenshot").rows("new").count)
            }
    }

    @Test
    fun aSearchReachesTheCapsInFoldersAndSaysWhereTheyAre() = runBlocking {
        val art = Samples.folder("f", "Art")
        ApiServer { request ->
            when {
                "folderId=f" in request.path && "page=2" in request.path ->
                    json(
                        Samples.page(listOf(Samples.cap("late", title = "Launch notes")), page = 2)
                    )
                "folderId=f" in request.path ->
                    json(
                        Samples.page(
                            listOf(Samples.cap("in", title = "Launch plan")),
                            hasMore = true,
                        )
                    )
                else ->
                    json(
                        Samples.page(listOf(Samples.cap("out", title = "Launch day")), listOf(art))
                    )
            }
        }
            .use { server ->
                val session = server.session()
                val library = session.library(personal)
                library.loadIfNeeded().join()
                val inside = session.library(personal.copy(folderId = "f"))
                val reach = SearchReach(library, library.folders.map { it to inside })
                assertEquals(1, LibraryIndex(library, "", "", reach.inFolders).rows("launch").count)

                reach.readFolders()
                val found = LibraryIndex(library, "", "", reach.inFolders).rows("launch")
                assertEquals(setOf("in", "out"), found.caps.map { it.second.id }.toSet())
                assertEquals(
                    mapOf("in" to "Art", "out" to null),
                    found.caps.associate { (_, cap) -> cap.id to found.place(cap) },
                )
                assertEquals(1, LibraryIndex(library, "", "").rows(null).caps.size)

                assertTrue(reach.hasMore)
                assertTrue(reach.loadMore())
                snapshotFlow { reach.isLoadingMore }.first { !it }
                assertFalse(reach.hasMore)
                assertEquals(1, LibraryIndex(library, "", "", reach.inFolders).rows("notes").count)
            }
    }

    @Test
    fun aCachedFolderIsSearchableOfflineOnlyInItsOriginalAccountAndScope() = runBlocking {
        val server = ApiServer {
            json(Samples.page(emptyList(), listOf(Samples.folder("f", "Art"))))
        }
        val same = server.library()
        val otherUser = server.library(userId = "other")
        val otherSpace = server.library(personal.copy(scope = LibraryScope.Space("design")))
        server.use { it.library().loadIfNeeded().join() }

        same.loadIfNeeded().join()
        assertTrue(same.showingOfflineCache)
        assertEquals(
            "f",
            LibraryIndex(same, "Untitled", "Screenshot").rows("art").folders.single().id,
        )
        for (library in listOf(otherUser, otherSpace)) {
            library.loadIfNeeded().join()
            assertEquals(LibraryModel.Status.Failed(CapApiError.Offline), library.status)
            assertEquals(0, LibraryIndex(library, "Untitled", "Screenshot").rows("art").count)
        }
    }

    @Test
    fun searchFindsWhatIsOnlyOnThisPhoneByTheNameItIsShownWith() = runBlocking {
        ApiServer { json(Samples.page(emptyList())) }
            .use { server ->
                val library = server.library()
                library.loadIfNeeded().join()
                val taken = PhoneItem.Screenshot(File("source.png"), 0, isUploaded = false)
                val index =
                    LibraryIndex(
                        library,
                        "Untitled",
                        "Screenshot",
                        onPhone =
                            listOf(
                                PhoneItem("shot", Instant.EPOCH, screenshot = taken),
                                PhoneItem(
                                    "named",
                                    Instant.EPOCH,
                                    PhoneItem.Video("Checkout flow", 4.0, 0.5f),
                                ),
                                PhoneItem("bare", Instant.EPOCH, PhoneItem.Video("", 4.0, 0.5f)),
                            ),
                    )
                fun found(text: String) = index.rows(text).onPhone.map { it.id }
                assertEquals(listOf("shot"), found("screen"))
                assertEquals(listOf("named"), found("checkout"))
                assertEquals(listOf("bare"), found("untitled"))
                assertEquals(emptyList<PhoneItem>(), index.rows(null).onPhone)
            }
    }
}
