package so.cap.mobile

import androidx.navigation3.runtime.NavKey
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.CapId
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.kit.ShareLinkParser
import so.cap.kit.ShareTarget
import so.cap.mobile.features.home.CapsPath
import so.cap.mobile.features.home.closeLibrary
import so.cap.mobile.features.permissions.PermissionOutcome
import so.cap.mobile.features.record.RecordPhase
import so.cap.mobile.features.record.RecorderLaunchRequests

class ShareNavigationTest {
    private val folder = Route.Folder("folder", "Demos", "space")
    private val origin = listOf(Route.Main, Route.Caps, folder)
    private val id = checkNotNull(CapId.parse("demo"))
    private val target = ShareTarget(id, 8.0, "reply_2")

    @Test
    fun decliningCameraAccessConsumesOnlyTheStartThatAsked() {
        for (outcome in listOf(PermissionOutcome.Denied, PermissionOutcome.Cancelled)) {
            val launches = RecorderLaunchRequests()
            val link = DeepLink.OpenRecorder(RecorderLaunchMode.INSTANT, start = true)
            launches.offer(link)
            val first = checkNotNull(launches.pending)
            launches.awaitCamera(first)
            launches.cameraResult(outcome)
            assertNull(launches.pending)
            assertFalse(launches.takeCameraStart(first, RecordPhase.Ready))

            launches.offer(link)
            launches.awaitCamera(checkNotNull(launches.pending))
            launches.offer(link.copy())
            val next = checkNotNull(launches.pending)
            launches.awaitCamera(next)
            launches.cameraResult(outcome)
            assertSame(next, launches.pending)
        }
    }

    @Test
    fun grantingCameraAccessKeepsTheStartUntilTheCameraIsReady() {
        val launches = RecorderLaunchRequests()
        launches.offer(DeepLink.OpenRecorder(RecorderLaunchMode.INSTANT, start = true))
        val request = checkNotNull(launches.pending)
        launches.awaitCamera(request)
        launches.cameraResult(PermissionOutcome.Granted)
        assertFalse(launches.takeCameraStart(request, RecordPhase.Preparing))
        assertTrue(launches.takeCameraStart(request, RecordPhase.Ready))
        assertFalse(launches.takeCameraStart(request, RecordPhase.Ready))
    }

    @Test
    fun cameraRetryCannotStartAnAbandonedRequestOrConsumeItsReplacement() {
        val launches = RecorderLaunchRequests()
        val link = DeepLink.OpenRecorder(RecorderLaunchMode.INSTANT, start = true)
        launches.offer(link)
        val failed = checkNotNull(launches.pending)
        val unavailable = RecordPhase.Unavailable("The camera disconnected.")
        assertFalse(launches.takeCameraStart(failed, RecordPhase.Preparing))
        assertFalse(launches.takeCameraStart(failed, unavailable))
        assertNull(launches.pending)
        assertFalse(launches.takeCameraStart(failed, RecordPhase.Ready))

        launches.offer(link.copy())
        val next = checkNotNull(launches.pending)
        assertFalse(launches.takeCameraStart(failed, unavailable))
        assertTrue(launches.takeCameraStart(next, RecordPhase.Ready))
    }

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

    private val editors =
        listOf(
            Route.Edit("demo", "Demo", 20.0, false),
            Route.Studio("local"),
            Route.Screenshot("shot"),
        )

    @Test
    fun whatIsTappedOpensOverAnEditorAndBackReturnsToIt() {
        for (editor in editors) {
            val editing = listOf(Route.Main, Route.Caps, Route.Cap("demo"), editor)
            fun opening(route: NavKey, open: MutableList<NavKey>.() -> Unit) {
                val stack = editing.toMutableList<NavKey>()
                stack.open()
                stack.open()
                assertEquals(editing + route, stack)
                assertFalse(stack.canSplitLibrary())
                stack.removeAt(stack.lastIndex)
                assertEquals(editor, stack.last())
            }
            opening(target.toCapRoute()) { openShareLink(target) }
            opening(Route.Record(null)) { openRecorder() }
            opening(Route.Caps) { openLibrary() }
            opening(Route.Studio("new")) { openEditor(Route.Studio("new")) }
        }
    }

    @Test
    fun anEditorThatIsAlreadyOpenComesToTheFrontInsteadOfOpeningTwice() {
        val open = Route.Studio("local")
        val stack = mutableListOf<NavKey>(Route.Main, open, Route.Cap("demo"), Route.Record(null))
        stack.openEditor(open)
        assertEquals(listOf(Route.Main, Route.Cap("demo"), Route.Record(null), open), stack)
    }

    @Test
    fun editingACapWhoseEditIsOpenReturnsToThatEdit() {
        val open = Route.Edit("demo", "Demo", 20.0, false)
        val stack = mutableListOf<NavKey>(Route.Main, Route.Cap("demo"), open, Route.Cap("demo"))
        stack.openEdit(open.copy(title = "Renamed", hasEdits = true))
        assertEquals(listOf(Route.Main, Route.Cap("demo"), open), stack)

        stack.openEdit(Route.Edit("other", "Other", 8.0, false))
        assertEquals(Route.Edit("other", "Other", 8.0, false), stack.last())
    }

    @Test
    fun closingALibraryOpenedOverAnEditorLeavesTheEditor() {
        val editing = listOf(Route.Main, Route.Caps, folder, Route.Studio("local"))
        val stack = editing.toMutableList<NavKey>()
        stack.openLibrary()
        stack.add(folder)
        stack.closeLibrary()
        assertEquals(editing, stack)
    }

    @Test
    fun onlyACommittedOrganisationChangeClearsTheLibrarySelection() {
        val stack = mutableListOf<NavKey>(Route.Main, Route.Caps, target.toCapRoute())
        var organization = stack.syncLibraryOrganization(null, "old")
        assertEquals(target.toCapRoute(), stack.last())
        stack.add(2, folder)
        organization = stack.syncLibraryOrganization(organization, null)
        organization = stack.syncLibraryOrganization(organization, "old")
        assertEquals(origin + target.toCapRoute(), stack)

        organization = stack.syncLibraryOrganization(organization, "new")
        assertEquals("new", organization)
        assertEquals(listOf(Route.Main, Route.Caps), stack)
        assertTrue(CapsPath(stack).handlesBack)
    }

    @Test
    fun anOrganisationChangeWaitsForAnEditorToClose() {
        val editor = Route.Edit("demo", "Draft", 20.0, false)
        val stack = (origin + target.toCapRoute() + editor).toMutableList<NavKey>()
        val organization = stack.syncLibraryOrganization("old", "new")
        assertEquals(editor, stack.removeAt(stack.lastIndex))
        stack.syncLibraryOrganization(organization, "new")
        assertEquals(listOf(Route.Main, Route.Caps), stack)
    }

    @Test
    fun recordingFromAFolderKeepsTheSelectionAndBackRestoresThePanes() {
        val stack = (origin + Route.Cap("demo", 4.0)).toMutableList<NavKey>()
        val before = stack.toList()
        assertTrue(stack.canSplitLibrary())
        stack.openRecorder(folder)
        stack.openRecorder()
        assertFalse(stack.canSplitLibrary())
        assertEquals(Route.Record(folder.id, folder.name), stack.removeAt(stack.lastIndex))
        assertEquals(before, stack)
        assertTrue(stack.canSplitLibrary())
    }

    @Test
    fun choosingLibraryFromARecordingReturnsToItsRootWithoutAStaleFolder() {
        val stack = origin.toMutableList<NavKey>()
        stack.openRecorder(folder)
        stack.openLibrary()
        assertEquals(listOf(Route.Main, Route.Caps), stack)
        stack.removeAt(stack.lastIndex)
        stack.openRecorder()
        assertEquals(listOf(Route.Main), stack)
    }

    @Test
    fun twoPaneBackHandlesSingleEntryPanesOnly() {
        assertTrue(CapsPath(listOf(Route.Main, Route.Caps)).handlesBack)
        assertTrue(CapsPath(origin + Route.Cap("demo")).handlesBack)
        assertFalse(CapsPath(origin).handlesBack)
        assertFalse(CapsPath(listOf(Route.Main)).handlesBack)
        assertFalse(
            CapsPath(origin + Route.Cap("demo") + Route.Edit("demo", "Demo", 20.0, false))
                .handlesBack
        )
    }
}
