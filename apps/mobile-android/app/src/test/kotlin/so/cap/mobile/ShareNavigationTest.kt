package so.cap.mobile

import androidx.navigation3.runtime.NavKey
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.CapId
import so.cap.kit.ShareLinkParser
import so.cap.kit.ShareTarget

class ShareNavigationTest {
    private val folder = Route.Folder("folder", "Demos", "space")
    private val origin = listOf(Route.Main, Route.Caps, folder)
    private val id = checkNotNull(CapId.parse("demo"))
    private val target = ShareTarget(id, 8.0, "reply_2")

    @Test
    fun openingAPastedLinkKeepsItsFullTarget() {
        val pasted =
            checkNotNull(ShareLinkParser.targetFromUserInput("cap.so/s/demo?t=8&reply=reply_2"))
        val stack = mutableListOf<NavKey>(Route.Main, Route.Caps)
        stack.openShareLink(pasted)

        assertEquals(Route.Cap("demo", 8.0, "reply_2"), stack.last())
    }

    @Test
    fun aNewTargetInTheSameCapReplacesTheOldOneAndBackReturnsToTheFolder() {
        val stack = origin.toMutableList<NavKey>()
        stack.add(Route.Cap("demo", 2.0, "comment_1"))
        stack.openShareLink(target)
        stack.openShareLink(target)

        assertEquals(Route.Cap("demo", 8.0, "reply_2"), stack.removeAt(stack.lastIndex))
        assertEquals(origin, stack)
    }

    @Test
    fun anIncomingLinkDoesNotPopAnEditor() {
        val editor = Route.Edit("demo", "Demo", 20.0, false)
        val stack = mutableListOf<NavKey>(Route.Main, Route.Caps, Route.Cap("demo"), editor)
        val before = stack.toList()
        assertFalse(stack.openShareLink(target))
        assertFalse(stack.openRecorder())
        assertEquals(before, stack)
        stack.removeAt(stack.lastIndex)
        assertTrue(stack.openShareLink(target))
        assertEquals(target.toCapRoute(), stack.last())
    }

    @Test
    fun recordingFromAFolderKeepsTheSelectionAndBackRestoresTheFolder() {
        val stack = (origin + Route.Cap("demo", 4.0)).toMutableList<NavKey>()
        val before = stack.toList()
        assertTrue(stack.openRecorder(folder.id))
        assertTrue(stack.openRecorder())
        assertEquals(Route.Record(folder.id), stack.removeAt(stack.lastIndex))
        assertEquals(before, stack)
    }

    @Test
    fun choosingLibraryFromARecordingReturnsToItsRootWithoutAStaleFolder() {
        val stack = origin.toMutableList<NavKey>()
        stack.openRecorder(folder.id)
        stack.openLibrary()
        assertEquals(listOf(Route.Main, Route.Caps), stack)
        stack.removeAt(stack.lastIndex)
        assertTrue(stack.openRecorder())
        assertEquals(listOf(Route.Main), stack)
    }
}
