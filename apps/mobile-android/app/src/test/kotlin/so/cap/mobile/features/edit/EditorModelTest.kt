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
import so.cap.kit.EditTimeline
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
    private val accepted = mutableListOf<Pair<EditSaves.Request, Double>>()

    @After
    fun stopTheServer() {
        server?.close()
    }

    private fun model(
        duration: Double = 60.0,
        comments: List<Double> = emptyList(),
        reactions: List<Double> = emptyList(),
        length: Double? = null,
        start: Double = 0.0,
        draft: EditTimeline? = null,
        now: String = AVAILABLE,
        handler: (RecordedRequest) -> Reply = { json(MP4) },
    ): EditorModel {
        val started = ApiServer { request ->
            if (request.method == "GET" && request.path.endsWith("/edit")) json(now)
            else handler(request)
        }
        server = started
        val api = CapApi(started.environment, "Cap-Android/test", credentials = { Samples.richie })
        val state = CapEditState(CapEditState.Status.AVAILABLE, duration, hasEdits = false)
        return EditorModel(
            checkNotNull(CapId.parse("cap_a")),
            "Walkthrough",
            state,
            api,
            clock.scope,
            start = start,
            draft = draft,
            length = length,
            comments = { comments },
            reactions = { reactions },
            onAccepted = { request, before -> accepted += request to before },
        )
    }

    private fun EditorModel.cutTheStart() {
        seek(20.0)
        startHere()
    }

    private fun posts() = checkNotNull(server).requests.filter { it.method == "POST" }

    @Test
    fun cutsThatDidNotSaveOpenOnThePictureTheVideoWasOn() {
        val cuts = EditTimeline(60.0, listOf(EditRange(20.0, 60.0)))
        val model = model(start = 25.0, draft = cuts)
        assertEquals(cuts, model.timeline)
        assertEquals(5.0, model.outputTime, 1e-9)
        assertTrue(model.hasChanges)
        assertTrue(model.canUndo)
    }

    @Test
    fun theEditorStaysOpenWhileASaveIsSending() = runBlocking {
        val saving = HeldReply(json("""{"success":true}"""))
        val model = model { request ->
            if (request.method == "POST") saving.answer() else json(MP4)
        }
        assertEquals(EditorModel.Leaving.Now, model.leaving())
        model.cutTheStart()
        assertEquals(EditorModel.Leaving.AskFirst, model.leaving())

        val save = checkNotNull(model.save())
        saving.arrived.await()
        assertEquals(EditorModel.Leaving.NotYet, model.leaving())
        saving.release.complete(Unit)
        save.join()
        assertEquals(EditorOutcome.Saved, model.takeOutcome())
        assertTrue(model.isSaving)
    }

    @Test
    fun theEditorStaysOpenWhileARestoreIsSending() = runBlocking {
        val restoring = HeldReply(json("""{"success":true}"""))
        val model = model { request ->
            if (request.method == "POST") restoring.answer() else json(MP4)
        }

        val restore = checkNotNull(model.restoreOriginal())
        restoring.arrived.await()
        assertEquals(EditorModel.Leaving.NotYet, model.leaving())
        restoring.release.complete(Unit)
        restore.join()
        assertEquals(EditorOutcome.Restored, model.takeOutcome())
        assertEquals("/api/mobile/caps/cap_a/edit/restore", posts().single().path)
    }

    @Test
    fun aSaveFinishesAfterTheScreenThatStartedItCloses() = runBlocking {
        val saving = HeldReply(json("""{"success":true}"""))
        val model = model { request ->
            if (request.method == "POST") saving.answer() else json(MP4)
        }
        model.cutTheStart()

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
    fun removingNeedsASelectedPartAndKeepsTheHandOnItsPicture() {
        val model = model()
        model.seek(20.0)
        model.split()
        model.seek(45.0)

        assertFalse(model.canRemove)
        model.select(0)
        assertTrue(model.canRemove)
        model.removeSelected()

        assertEquals(listOf(EditRange(20.0, 60.0)), model.timeline.clips)
        assertEquals(25.0, model.outputTime, 1e-9)
        assertNull(model.selection)
        assertTrue(model.hasChanges)
    }

    @Test
    fun aSecondSplitPicksOutThePartBetweenTheTwo() {
        val model = model()
        model.seek(20.0)
        model.split()
        assertNull(model.selection)

        model.seek(30.0)
        model.split()
        assertEquals(EditorModel.Selection.Part(1), model.selection)
        model.removeSelected()

        assertEquals(listOf(EditRange(0.0, 20.0), EditRange(30.0, 60.0)), model.timeline.clips)
        assertEquals(20.0, model.outputTime, 1e-9)
    }

    @Test
    fun theStartAndEndAreCutWhereTheHandIs() {
        val model = model()
        assertFalse(model.canStartHere)

        model.seek(10.0)
        model.startHere()
        assertEquals(0.0, model.outputTime, 0.0)
        model.seek(30.0)
        model.endHere()

        assertEquals(listOf(EditRange(10.0, 40.0)), model.timeline.clips)
        assertEquals(30.0, model.outputTime, 0.0)
    }

    @Test
    fun aRemovedPartCanBePutBack() {
        val model = model()
        model.seek(10.0)
        model.split()
        model.seek(30.0)
        model.split()
        model.removeSelected()

        model.select(model.seams.single())
        assertEquals(EditorModel.Selection.Cut(EditRange(10.0, 30.0)), model.selection)
        model.bringBack()

        assertEquals(listOf(EditRange(0.0, 60.0)), model.timeline.clips)
        assertEquals(10.0, model.outputTime, 0.0)
        assertFalse(model.hasChanges)
        model.undo()
        assertEquals(2, model.timeline.clips.size)
    }

    @Test
    fun commentsOnRemovedPartsAreCounted() {
        val model = model(comments = listOf(2.0, 5.0, 30.0), reactions = listOf(19.0, 21.0))
        assertEquals(0, model.lostComments)
        assertEquals(0, model.lostReactions)

        model.cutTheStart()

        assertEquals(2, model.lostComments)
        assertEquals(1, model.lostReactions)
    }

    @Test
    fun theTotalIsTheLengthOfTheFileMinusTheCuts() = runBlocking {
        val model =
            model(
                duration = 312.0,
                now = """{"status":"available","duration":312,"hasEdits":false}""",
            ) {
                json("""{"success":true}""")
            }

        model.previewMeasured(70.0)
        assertEquals(70.0, model.displayedTimeline.outputDuration, 0.0)
        assertFalse(model.canUndo)
        assertFalse(model.hasChanges)
        model.seek(5.0)
        model.split()
        model.seek(10.0)
        model.split()
        model.removeSelected()

        assertEquals(70.0 - 5.0, model.displayedTimeline.outputDuration, 1e-9)
        checkNotNull(model.save()).join()
        assertNull(model.problem)
        assertEquals(
            CapJson.json.parseToJsonElement(
                """{"sourceDuration":70.0,"keepRanges":[{"start":0.0,"end":5.0},{"start":10.0,"end":70.0}]}"""
            ),
            CapJson.json.parseToJsonElement(posts().single().body),
        )
        assertEquals(312.0, accepted.single().second, 0.0)
    }

    @Test
    fun theLengthTheViewerPlayedIsThereFromTheStart() {
        val model = model(duration = 312.0, length = 70.0)

        assertEquals(70.0, model.displayedTimeline.outputDuration, 0.0)
        model.previewMeasured(70.004)
        assertEquals(70.0, model.displayedTimeline.outputDuration, 0.0)
    }

    @Test
    fun cutsMadeBeforeTheFileIsMeasuredStay() {
        val model = model(duration = 312.0)
        model.cutTheStart()
        model.seek(200.0)

        model.previewMeasured(70.0)

        assertEquals(listOf(EditRange(20.0, 70.0)), model.timeline.clips)
        assertEquals(50.0, model.outputTime, 0.0)
        model.undo()
        assertEquals(listOf(EditRange(0.0, 70.0)), model.timeline.clips)
    }

    @Test
    fun aPartStaysPickedOutWhenTheFileIsMeasuredIfItIsStillThere() {
        val model = model(duration = 312.0)
        model.seek(5.0)
        model.split()
        model.seek(100.0)
        model.split()

        model.select(0)
        model.previewMeasured(80.0)
        assertEquals(EditorModel.Selection.Part(0), model.selection)
        assertTrue(model.canRemove)

        val far = model(duration = 312.0)
        far.seek(5.0)
        far.split()
        far.seek(100.0)
        far.split()
        far.select(2)
        far.previewMeasured(80.0)
        assertNull(far.selection)
    }

    @Test
    fun thereIsAlwaysANextStepThatCanBeTaken() {
        val model = model()
        assertEquals(EditorModel.NextStep.Drag, model.nextStep)
        model.seek(10.0)
        assertEquals(EditorModel.NextStep.Cut, model.nextStep)
        model.startHere()
        assertEquals(0.0, model.outputTime, 0.0)
        assertEquals(EditorModel.NextStep.DragOrSave, model.nextStep)
        model.seek(20.0)
        assertEquals(EditorModel.NextStep.CutOrSave, model.nextStep)
        model.split()
        assertEquals(EditorModel.NextStep.Pick, model.nextStep)
        model.select(0)
        assertEquals(EditorModel.NextStep.Remove, model.nextStep)
        model.removeSelected()
        assertFalse(model.canSplit)
        assertEquals(EditorModel.NextStep.DragOrSave, model.nextStep)
        model.select(model.seams.first())
        assertEquals(EditorModel.NextStep.PutBack, model.nextStep)
        model.select(null as Int?)
        model.beginTrim(0, TrimEdge.END, 30.0)
        assertEquals(EditorModel.NextStep.LetGo, model.nextStep)
    }

    @Test
    fun undoKeepsThePlayheadOnTheSameMoment() {
        val model = model()
        model.seek(10.0)
        model.split()
        model.seek(30.0)
        model.split()
        model.removeSelected()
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
        model.seek(30.0)

        model.beginTrim(0, TrimEdge.END, 60.0)
        model.trim(50.0)
        model.trim(45.0)
        assertEquals(EditRange(0.0, 45.0), model.displayedTimeline.clips[0])
        assertEquals(EditRange(0.0, 60.0), model.timeline.clips[0])
        model.endTrim()

        assertEquals(EditRange(0.0, 45.0), model.timeline.clips[0])
        assertEquals(30.0, model.outputTime, 1e-9)
        model.undo()
        assertTrue(model.timeline.isUnchanged)
        assertFalse(model.canUndo)
    }

    @Test
    fun trimmingTheStartKeepsTheHandOnItsPicture() {
        val model = model()
        model.seek(30.0)

        model.beginTrim(0, TrimEdge.START, 0.0)
        model.trim(12.0)
        assertEquals(18.0, model.outputTime, 1e-9)
        model.endTrim()

        assertEquals(listOf(EditRange(12.0, 60.0)), model.timeline.clips)
        assertEquals(18.0, model.outputTime, 1e-9)
    }

    @Test
    fun savingPostsTheKeptRanges() = runBlocking {
        val model = model { json("""{"success":true}""") }
        model.cutTheStart()

        checkNotNull(model.save()).join()

        assertEquals(EditorOutcome.Saved, model.outcome)
        val body = posts().single()
        assertEquals("/api/mobile/caps/cap_a/edit", body.path)
        assertEquals(
            CapJson.json.parseToJsonElement(
                """{"sourceDuration":60.0,"keepRanges":[{"start":20.0,"end":60.0}]}"""
            ),
            CapJson.json.parseToJsonElement(body.body),
        )
        assertTrue(model.isSaving)
        assertEquals(listOf(EditSaves.Request.Cut(model.timeline) to 60.0), accepted)
    }

    @Test
    fun aSplitAloneIsNothingToSave() = runBlocking {
        val model = model()
        model.seek(20.0)
        model.split()

        assertNull(model.save())

        assertEquals(EditorModel.Leaving.Now, model.leaving())
        assertTrue(posts().isEmpty())
    }

    @Test
    fun anEditAlreadyRunningIsExplainedAndKeepsTheCuts() = runBlocking {
        val model = model(now = """{"status":"busy","duration":60,"hasEdits":false}""")
        model.cutTheStart()

        checkNotNull(model.save()).join()

        assertEquals(EditorModel.Problem.Busy, model.problem)
        assertNull(model.outcome)
        assertTrue(posts().isEmpty())
        assertFalse(model.isSaving)
        assertTrue(model.hasChanges)
    }

    @Test
    fun anEditThatStartsWhileOursIsSentIsExplained() = runBlocking {
        val model = model { json("{}", status = 409) }
        model.cutTheStart()

        checkNotNull(model.save()).join()

        assertEquals(EditorModel.Problem.Busy, model.problem)
        assertTrue(accepted.isEmpty())
    }

    @Test
    fun cutsAreNotSavedOntoAVideoThatChanged() = runBlocking {
        val model =
            model(now = """{"status":"available","duration":42.5,"hasEdits":true}""") { json(MP4) }
        model.cutTheStart()

        checkNotNull(model.save()).join()
        assertEquals(EditorModel.Problem.Changed, model.problem)
        assertTrue(posts().isEmpty())

        checkNotNull(model.startOver()).join()
        assertNull(model.problem)
        assertEquals(EditorModel.Phase.Ready, model.phase)
        assertEquals(42.5, model.timeline.outputDuration, 0.0)
        assertTrue(model.state.hasEdits)
        assertFalse(model.canUndo)
    }

    @Test
    fun withoutAConnectionTheCutsStay() = runBlocking {
        val model = model()
        model.cutTheStart()
        checkNotNull(server).close()

        checkNotNull(model.save()).join()

        assertEquals(EditorModel.Problem.Offline, model.problem)
        assertEquals(EditorModel.Leaving.AskFirst, model.leaving())
        assertFalse(model.isSaving)
    }

    @Test
    fun restoringPostsWithoutABody() = runBlocking {
        val model = model { json("""{"success":true}""") }

        checkNotNull(model.restoreOriginal()).join()

        assertEquals(EditorOutcome.Restored, model.outcome)
        val request = checkNotNull(server).requests.single()
        assertEquals("POST", request.method)
        assertEquals(listOf(EditSaves.Request.Restore to 60.0), accepted)
        assertEquals("/api/mobile/caps/cap_a/edit/restore", request.path)
        assertEquals("", request.body)
    }

    private companion object {
        const val AVAILABLE = """{"status":"available","duration":60,"hasEdits":false}"""
        const val MP4 =
            """{"kind":"mp4","url":"https://cdn.cap.so/cap_a/result.mp4","transcriptUrl":null}"""
    }
}
