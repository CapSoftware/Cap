package so.cap.mobile.features.home

import androidx.navigation3.runtime.NavKey
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import so.cap.mobile.Route

class LibraryTwoPaneTest {
    private val folder = Route.Folder("folder-1", "Demos", null)
    private val edit = Route.Edit("abc", "Demo", 30.0, false)

    @Test
    fun pathSplitsAtTheLastCap() {
        val path = CapsPath(listOf(Route.Caps, folder, Route.Cap("abc"), edit))

        assertEquals(listOf(Route.Caps, folder), path.library)
        assertEquals(Route.Cap("abc"), path.cap)
        assertEquals(listOf<NavKey>(edit), path.trailing)
    }

    @Test
    fun pathWithoutACapIsAllLibrary() {
        val path = CapsPath(listOf(Route.Caps, folder))

        assertEquals(listOf(Route.Caps, folder), path.library)
        assertNull(path.cap)
        assertEquals(emptyList<NavKey>(), path.trailing)
    }

    @Test
    fun selectingReplacesTheOpenCapAndWhatWasPushedFromIt() {
        val stack = mutableListOf<NavKey>(Route.Caps, folder, Route.Cap("abc"), edit)

        stack.selectCap("def")

        assertEquals(listOf(Route.Caps, folder, Route.Cap("def")), stack)
    }

    @Test
    fun selectingTheOpenCapAgainKeepsItsPosition() {
        val stack = mutableListOf<NavKey>(Route.Caps, Route.Cap("abc", startTime = 12.0))

        stack.selectCap("abc")

        assertEquals(listOf(Route.Caps, Route.Cap("abc", startTime = 12.0)), stack)
    }

    @Test
    fun selectingTheOpenCapClosesWhatWasPushedFromIt() {
        val stack = mutableListOf<NavKey>(Route.Caps, Route.Cap("abc"), edit)

        stack.selectCap("abc")

        assertEquals(listOf(Route.Caps, Route.Cap("abc")), stack)
    }

    @Test
    fun reselectingALinkedCapKeepsItsTimeAndCommentAndClosesItsAnalytics() {
        val linked = Route.Cap("abc", startTime = 30.0, commentId = "cmt_1")
        val stack = mutableListOf<NavKey>(Route.Caps, linked, Route.CapAnalytics("abc", "Demo"))

        stack.selectCap("abc")

        assertEquals(listOf(Route.Caps, linked), stack)
    }

    @Test
    fun anotherCapReplacesTheOpenOneAndItsPagesInTwoPanes() {
        val stack = mutableListOf<NavKey>(Route.Caps, folder, Route.Cap("abc"), edit)

        stack.openCap(Route.Cap("def"), twoPane = true)

        assertEquals(listOf(Route.Caps, folder, Route.Cap("def")), stack)
        assertEquals(listOf(Route.Caps, folder), CapsPath(stack).library)
    }

    @Test
    fun anotherCapOpensOnTopInOnePane() {
        val stack = mutableListOf<NavKey>(Route.Caps, Route.Cap("abc"), edit)

        stack.openCap(Route.Cap("def"), twoPane = false)

        assertEquals(listOf(Route.Caps, Route.Cap("abc"), edit, Route.Cap("def")), stack)
    }

    @Test
    fun aFolderOpensUnderTheOpenCapInTwoPanes() {
        val stack = mutableListOf<NavKey>(Route.Caps, Route.Cap("abc"))

        stack.openFromLibrary(Route.Caps, folder, twoPane = true)

        assertEquals(listOf(Route.Caps, folder, Route.Cap("abc")), stack)
    }

    @Test
    fun aFolderOpensOnlyFromTheTopScreenInOnePane() {
        val stack = mutableListOf<NavKey>(Route.Caps, Route.Cap("abc"))

        stack.openFromLibrary(Route.Caps, folder, twoPane = false)
        assertEquals(listOf(Route.Caps, Route.Cap("abc")), stack)

        stack.removeAt(stack.lastIndex)
        stack.openFromLibrary(Route.Caps, folder, twoPane = false)
        assertEquals(listOf(Route.Caps, folder), stack)
    }

    @Test
    fun closingTheLibraryAlsoClosesTheCapBesideIt() {
        val stack = mutableListOf<NavKey>(Route.Main, Route.Caps, folder, Route.Cap("abc"))

        stack.closeLibrary()

        assertEquals(listOf<NavKey>(Route.Main), stack)
    }
}
