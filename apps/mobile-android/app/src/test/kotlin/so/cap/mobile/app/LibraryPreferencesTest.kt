package so.cap.mobile.app

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.SnapshotCache

class LibraryPreferencesTest {
    @get:Rule val folder = TemporaryFolder()

    private val clock = ModelClock()
    private val cache by lazy { SnapshotCache(folder.root) }

    private fun preferences() = LibraryPreferences(cache, "user_richie", clock.scope)

    @Test
    fun theLayoutAndTheSearchesAreRemembered() = runBlocking {
        val first = preferences()
        assertEquals(LibraryLayout.GRID, first.layout)
        checkNotNull(first.show(LibraryLayout.LIST)).join()
        checkNotNull(first.remember("roadmap")).join()
        assertNull(first.remember("r"))

        val second = preferences()
        second.restore()

        assertEquals(LibraryLayout.LIST, second.layout)
        assertEquals(listOf("roadmap"), second.searches)
        checkNotNull(second.forgetSearches()).join()
        assertEquals(LibraryLayout.LIST, second.layout)
    }

    @Test
    fun aChoiceMadeBeforeTheSavedOneArrivesWins() = runBlocking {
        checkNotNull(preferences().show(LibraryLayout.LIST)).join()
        val next = preferences()
        checkNotNull(next.remember("launch")).join()

        next.restore()

        assertEquals(LibraryLayout.GRID, next.layout)
    }
}
