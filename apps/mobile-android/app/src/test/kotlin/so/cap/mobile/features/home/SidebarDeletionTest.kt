package so.cap.mobile.features.home

import androidx.navigation3.runtime.NavKey
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test
import so.cap.mobile.Route

class SidebarDeletionTest {
    private val folder = Route.Folder("folder", "Demos", "space")
    private val linked = Route.Cap("demo", startTime = 8.0, commentId = "reply")

    @Test
    fun confirmationClearsTheLinkedDetailAndItsAnalyticsOnlyAfterSuccess() = runBlocking {
        val analytics = Route.CapAnalytics(linked.id, "Demo")
        val stack = mutableListOf<NavKey>(Route.Main, Route.Caps, folder, linked, analytics)
        val result = CompletableDeferred<Boolean>()
        val observer =
            launch(start = CoroutineStart.UNDISPATCHED) {
                stack.finishSidebarDeletion(linked.id, result)
            }
        assertEquals(analytics, stack.last())
        result.complete(true)
        observer.join()
        assertEquals(listOf(Route.Main, Route.Caps, folder), stack)
    }

    @Test
    fun refusalKeepsTheExactSelection() = runBlocking {
        val stack = mutableListOf<NavKey>(Route.Main, Route.Caps, folder, linked)
        stack.finishSidebarDeletion(linked.id, CompletableDeferred(false))
        assertEquals(listOf(Route.Main, Route.Caps, folder, linked), stack)
    }

    @Test
    fun aSelectionMadeDuringDeletionIsNotPopped() = runBlocking {
        val stack = mutableListOf<NavKey>(Route.Main, Route.Caps, folder, linked)
        val result = CompletableDeferred<Boolean>()
        val observer =
            launch(start = CoroutineStart.UNDISPATCHED) {
                stack.finishSidebarDeletion(linked.id, result)
            }
        stack.selectCap("other")
        result.complete(true)
        observer.join()
        assertEquals(listOf(Route.Main, Route.Caps, folder, Route.Cap("other")), stack)
    }

    @Test
    fun enteringAFolderDuringDeletionKeepsTheNewFolder() = runBlocking {
        val stack = mutableListOf<NavKey>(Route.Main, Route.Caps, linked)
        val result = CompletableDeferred<Boolean>()
        val observer =
            launch(start = CoroutineStart.UNDISPATCHED) {
                stack.finishSidebarDeletion(linked.id, result)
            }
        stack.openFromLibrary(Route.Caps, folder, twoPane = true)
        result.complete(true)
        observer.join()
        assertEquals(listOf(Route.Main, Route.Caps, folder), stack)
    }

    @Test
    fun finishingDeletionNeverDiscardsAnEditorOrClosesANonLibraryRoute() = runBlocking {
        val edit = Route.Edit(linked.id, "Draft", 30.0, false)
        val stack = mutableListOf<NavKey>(Route.Main, Route.Caps, linked, edit)
        stack.finishSidebarDeletion(linked.id, CompletableDeferred(true))
        assertEquals(listOf(Route.Main, Route.Caps, edit), stack)

        val outside = mutableListOf<NavKey>(Route.Main, linked)
        outside.finishSidebarDeletion(linked.id, CompletableDeferred(true))
        assertEquals(listOf(Route.Main, linked), outside)
    }
}
