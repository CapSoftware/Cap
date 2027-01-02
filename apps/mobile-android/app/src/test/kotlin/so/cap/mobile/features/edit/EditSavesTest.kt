package so.cap.mobile.features.edit

import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.CapApi
import so.cap.kit.CapId
import so.cap.kit.EditRange
import so.cap.kit.EditTimeline
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.Samples
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter

class EditSavesTest {
    private val clock = ModelClock()
    private val toasts = ToastCenter(clock.scope)
    private val id = checkNotNull(CapId.parse("cap_a"))
    private val cut = EditTimeline(61.0, listOf(EditRange(20.0, 61.0)))
    private var library = Samples.decodedCap("cap_a")

    @Volatile private var upload: String? = null
    @Volatile private var edit = """{"status":"busy","duration":61,"hasEdits":true}"""
    private val server = ApiServer { request ->
        when {
            request.path.endsWith("/edit") -> json(edit)
            request.path.contains("status") -> json(Samples.statuses("cap_a" to upload))
            else ->
                json(
                    """{"cap":${Samples.cap("cap_a", title = "Fresh")},"summary":null,""" +
                        """"chapters":[],"transcriptionStatus":null,"comments":[],""" +
                        """"shareUrl":"https://cap.so/s/cap_a","viewer":{}}"""
                )
        }
    }
    private val saves =
        EditSaves(
            CapApi(server.environment, "Cap-Android/test", credentials = { Samples.richie }),
            clock.scope,
            toasts,
        ) { _, change ->
            library = change(library)
        }

    @After fun stopTheServer() = server.close()

    private suspend fun settled(
        request: EditSaves.Request = EditSaves.Request.Cut(cut),
        before: Double = 61.0,
    ) = saves.settled(id, request, before)

    @Test
    fun theLibraryShowsASaveFromTheMomentItIsAccepted() = runBlocking {
        saves.accepted(id, EditSaves.Request.Cut(cut), before = 61.0)
        assertTrue(library.isProcessing)
        assertEquals("Applying your edit", library.upload?.statusText)

        upload = Samples.processing(40)
        assertFalse(settled())
        assertEquals(40.0, library.upload?.processingProgress)
        assertEquals(40.0, saves.progress(id)?.processingProgress)
    }

    @Test
    fun aRenderThatIsStillRunningWithoutProgressIsNotDone() = runBlocking {
        saves.accepted(id, EditSaves.Request.Cut(cut), before = 61.0)

        assertFalse(settled())

        assertTrue(library.isProcessing)
        assertNull(toasts.current.value)
    }

    @Test
    fun aFinishedRenderRefreshesTheCapAndSaysSo() = runBlocking {
        saves.accepted(id, EditSaves.Request.Cut(cut), before = 61.0)
        edit = """{"status":"available","duration":41.02,"hasEdits":true}"""

        assertTrue(settled())

        assertEquals("Fresh", library.title)
        assertFalse(library.isProcessing)
        assertNull(saves.progress(id))
        assertEquals(EditSaves.SAVED, toasts.current.value?.message)
        assertNull(saves.takeUnsaved(id, 41.02))
    }

    @Test
    fun aFailedRenderSaysSoAndGivesTheCutsBack() = runBlocking {
        saves.accepted(id, EditSaves.Request.Cut(cut), before = 61.0)
        edit = """{"status":"available","duration":61,"hasEdits":false}"""

        assertTrue(settled())

        assertEquals(EditSaves.SAVE_FAILED, toasts.current.value?.message)
        assertEquals(Toast.Style.Error, toasts.current.value?.style)
        assertTrue(saves.isUnsaved(id))
        toasts.current.value?.action?.run()
        assertEquals(id, saves.again.receive())
        assertEquals(cut, saves.takeUnsaved(id, 61.0))
        assertNull("the message is answered", toasts.current.value)
        assertNull(saves.takeUnsaved(id, 61.0))
    }

    @Test
    fun cutsComeBackWhenTheFileIsShorterThanItsStoredLength() = runBlocking {
        saves.accepted(id, EditSaves.Request.Cut(cut), before = 312.0)
        edit = """{"status":"available","duration":312,"hasEdits":false}"""

        assertTrue(settled(before = 312.0))

        assertEquals(cut, saves.takeUnsaved(id, 312.0))
    }

    @Test
    fun aRestoreIsDoneWhenTheEditsAreGone() = runBlocking {
        edit = """{"status":"available","duration":70,"hasEdits":false}"""
        assertTrue(settled(EditSaves.Request.Restore))
        assertEquals(EditSaves.RESTORED, toasts.current.value?.message)

        edit = """{"status":"available","duration":61,"hasEdits":true}"""
        assertTrue(settled(EditSaves.Request.Restore))
        assertEquals(EditSaves.RESTORE_FAILED, toasts.current.value?.message)
    }

    @Test
    fun aLostConnectionKeepsWaiting() = runBlocking {
        saves.accepted(id, EditSaves.Request.Cut(cut), before = 61.0)
        server.close()

        assertFalse(settled())

        assertTrue(library.isProcessing)
    }
}
