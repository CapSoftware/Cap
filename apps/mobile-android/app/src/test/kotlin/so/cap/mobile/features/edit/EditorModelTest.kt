package so.cap.mobile.features.edit

import kotlinx.coroutines.runBlocking
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import so.cap.kit.CapApi
import so.cap.kit.CapEditState
import so.cap.kit.CapId
import so.cap.kit.CapJson
import so.cap.kit.EditRange
import so.cap.kit.TrimEdge
import so.cap.mobile.app.ApiServer
import so.cap.mobile.app.ApiServer.Companion.json
import so.cap.mobile.app.HeldReply
import so.cap.mobile.app.ModelClock
import so.cap.mobile.app.RecordedRequest
import so.cap.mobile.app.Reply
import so.cap.mobile.app.Samples

class EditorModelTest {
    private val clock = ModelClock()
    private var server: ApiServer? = null

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun model(
        duration: Double = 60.0,
        handler: (RecordedRequest) -> Reply = { json(MP4) },
    ): EditorModel {
        val started = ApiServer(handler)
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        val state = CapEditState(CapEditState.Status.AVAILABLE, duration, hasEdits = false)
        return EditorModel(
            checkNotNull(CapId.parse("cap_a")),
            "Walkthrough",
            state,
            api,
            clock.scope,
        )
    }

    @Test
    fun theEditorStaysOpenWhileASaveOrRestoreIsSending() = runBlocking {
        val saving = HeldReply(json("""{"success":true}"""))
        val restoring = HeldReply(json("""{"success":true}"""))
        val model = model { request ->
            when (request.path) {
                "/api/mobile/caps/cap_a/edit" -> saving.answer()
                "/api/mobile/caps/cap_a/edit/restore" -> restoring.answer()
                else -> json(MP4)
            }
        }
        assertEquals(EditorModel.Leaving.Now, model.leaving())
        model.seek(20.0)
        model.split()
        assertEquals(EditorModel.Leaving.AskFirst, model.leaving())

        val save = checkNotNull(model.save())
        saving.arrived.await()
        assertEquals(EditorModel.Leaving.NotYet, model.leaving())
        saving.release.complete(Unit)
        save.join()
        assertEquals(EditorOutcome.Saved, model.takeOutcome())

        val restore = checkNotNull(model.restoreOriginal())
        restoring.arrived.await()
        assertEquals(EditorModel.Leaving.NotYet, model.leaving())
        restoring.release.complete(Unit)
        restore.join()
        assertEquals(EditorOutcome.Restored, model.takeOutcome())
    }

    @Test
    fun aSaveFinishesAfterTheScreenThatStartedItCloses() = runBlocking {
        val saving = HeldReply(json("""{"success":true}"""))
        val model = model { request ->
            if (request.method == "POST") saving.answer() else json(MP4)
        }
        model.seek(20.0)
        model.split()

        val save = checkNotNull(model.save())
        saving.arrived.await()
        model.close()
        assertNull(model.outcome)
        saving.release.complete(Unit)
        save.join()

        assertEquals(EditorOutcome.Saved, model.takeOutcome())
        assertNull(model.outcome)
    }

    @Test
    fun anMp4CapEditsItsPlaybackVideo() = runBlocking {
        val model = model()

        model.load().join()

        assertEquals(EditorModel.Phase.Ready, model.phase)
        assertEquals("https://cdn.cap.so/cap_a/result.mp4", model.source)
        assertEquals(0, checkNotNull(server).count("GET", "/api/mobile/caps/cap_a/download"))
    }

    @Test
    fun aStreamedCapEditsItsDownload() = runBlocking {
        val model = model { request ->
            if (request.path.endsWith("/download")) {
                json("""{"fileName":"Cap.mp4","url":"https://cdn.cap.so/cap_a/Cap.mp4"}""")
            } else {
                json(
                    """{"kind":"hls","url":"https://cap.so/api/playlist?videoId=cap_a","transcriptUrl":null}"""
                )
            }
        }

        model.load().join()

        assertEquals("https://cdn.cap.so/cap_a/Cap.mp4", model.source)
    }

    @Test
    fun aVideoThatCantBeFetchedSaysWhy() = runBlocking {
        val model = model { json("{}", status = 500) }

        model.load().join()

        assertTrue(model.phase is EditorModel.Phase.Failed)
        assertNull(model.source)
    }

    @Test
    fun aPreviewThatCantPlayKeepsTheEditorOpen() = runBlocking {
        val model = model()
        model.load().join()

        model.previewFailed()

        assertEquals(EditorModel.Phase.Ready, model.phase)
        assertTrue(model.previewUnavailable)
        model.seek(20.0)
        model.split()
        assertEquals(2, model.timeline.clips.size)
        model.previewShown()
        assertFalse(model.previewUnavailable)
    }

    @Test
    fun splittingAtThePlayheadMakesTwoClipsAndCanBeUndone() {
        val model = model()
        model.seek(20.0)

        assertTrue(model.canSplit)
        model.split()

        assertEquals(listOf(EditRange(0.0, 20.0), EditRange(20.0, 60.0)), model.timeline.clips)
        assertTrue(model.canUndo)
        assertFalse(model.canRedo)
        model.undo()
        assertEquals(listOf(EditRange(0.0, 60.0)), model.timeline.clips)
        assertTrue(model.canRedo)
        model.redo()
        assertEquals(2, model.timeline.clips.size)
    }

    @Test
    fun deletingNeedsASelectedClipAndResumesWhereItWas() {
        val model = model()
        model.seek(20.0)
        model.split()

        assertFalse(model.canDelete)
        model.select(0)
        assertTrue(model.canDelete)
        model.deleteSelected()

        assertEquals(listOf(EditRange(20.0, 60.0)), model.timeline.clips)
        assertEquals(0.0, model.outputTime, 0.0)
        assertNull(model.selectedClip)
        assertTrue(model.hasChanges)
    }

    @Test
    fun undoKeepsThePlayheadOnTheSameMoment() {
        val model = model()
        model.seek(10.0)
        model.split()
        model.seek(30.0)
        model.split()
        model.select(1)
        model.deleteSelected()
        model.seek(15.0)

        model.undo()

        assertEquals(35.0, model.outputTime, 1e-9)
    }

    @Test
    fun aNewEditClearsRedo() {
        val model = model()
        model.seek(20.0)
        model.split()
        model.undo()

        model.seek(40.0)
        model.split()

        assertFalse(model.canRedo)
        assertEquals(listOf(EditRange(0.0, 40.0), EditRange(40.0, 60.0)), model.timeline.clips)
    }

    @Test
    fun aTrimIsOneStepWhenTheFingerLifts() {
        val model = model()

        model.beginTrim()
        model.trim(0, TrimEdge.END, 50.0)
        model.trim(0, TrimEdge.END, 45.0)
        assertEquals(EditRange(0.0, 45.0), model.displayedTimeline.clips[0])
        assertEquals(EditRange(0.0, 60.0), model.timeline.clips[0])
        model.endTrim(0, TrimEdge.END)

        assertEquals(EditRange(0.0, 45.0), model.timeline.clips[0])
        assertTrue(model.canUndo)
        assertEquals(44.95, model.outputTime, 1e-9)
        model.undo()
        assertTrue(model.timeline.isUnchanged)
    }

    @Test
    fun savingPostsTheKeptRanges() = runBlocking {
        val model = model { request ->
            if (request.method == "POST") json("""{"success":true}""") else json(MP4)
        }
        model.seek(20.0)
        model.split()
        model.select(0)
        model.deleteSelected()

        checkNotNull(model.save()).join()

        assertEquals(EditorOutcome.Saved, model.outcome)
        val body = checkNotNull(server).requests.single { it.method == "POST" }
        assertEquals("/api/mobile/caps/cap_a/edit", body.path)
        assertEquals(
            CapJson.json.parseToJsonElement(
                """{"sourceDuration":60.0,"keepRanges":[{"start":20.0,"end":60.0}]}"""
            ),
            CapJson.json.parseToJsonElement(body.body),
        )
        assertFalse(model.isSaving)
    }

    @Test
    fun anUnchangedEditIsNotSaved() = runBlocking {
        val model = model()

        assertNull(model.save())

        assertEquals(0, checkNotNull(server).count("POST", "/api/mobile/caps/cap_a/edit"))
    }

    @Test
    fun anEditAlreadyRenderingIsExplained() = runBlocking {
        val model = model { json("{}", status = 409) }
        model.seek(20.0)
        model.split()
        model.select(1)
        model.deleteSelected()

        checkNotNull(model.save()).join()

        assertNull(model.outcome)
        assertEquals(
            "An edit is already processing for this Cap. Try again when it's finished.",
            model.errorMessage,
        )
    }

    @Test
    fun restoringPostsWithoutABody() = runBlocking {
        val model = model { json("""{"success":true}""") }

        checkNotNull(model.restoreOriginal()).join()

        assertEquals(EditorOutcome.Restored, model.outcome)
        val request = checkNotNull(server).requests.single()
        assertEquals("POST", request.method)
        assertEquals("/api/mobile/caps/cap_a/edit/restore", request.path)
        assertEquals("", request.body)
    }

    private companion object {
        const val MP4 =
            """{"kind":"mp4","url":"https://cdn.cap.so/cap_a/result.mp4","transcriptUrl":null}"""
    }
}
