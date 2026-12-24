package so.cap.mobile.app

import java.io.File
import java.io.IOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.EditRange
import so.cap.kit.SocialAspect
import so.cap.kit.SpeechAnalysis
import so.cap.kit.SpokenWord
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack
import so.cap.kit.Transcript
import so.cap.kit.ZoomSegment

@OptIn(ExperimentalCoroutinesApi::class)
class StudioProjectsTest {
    @get:Rule val folder = TemporaryFolder()

    private fun project(id: String, createdAt: Long) =
        StudioProject(
            id = id,
            title = "Studio Recording",
            createdAt = createdAt,
            recording =
                StudioRecording(
                    duration = 12.0,
                    screen = StudioTrack(1080, 2340),
                    camera = StudioTrack(720, 1280),
                    microphone = true,
                    cameraOffset = 0.4,
                ),
        )

    @Test
    fun aSavedProjectLoadsBackWithEveryEdit() {
        val projects = StudioProjects(folder.newFolder("studio"), folder.newFolder("exports"))
        val id = projects.create()
        val edited =
            project(id, 1).addingZoom(3.0)!!.copy(zoomSegments = listOf(ZoomSegment(3.0, 5.0)))

        projects.save(edited)

        assertEquals(edited, projects.load(id))
    }

    @Test
    fun projectsListNewestFirstAndSkipUnreadableFolders() {
        val projects = StudioProjects(folder.newFolder("studio"), folder.newFolder("exports"))
        val older = projects.create().also { projects.save(project(it, 1)) }
        val newer = projects.create().also { projects.save(project(it, 2)) }
        val broken = projects.create()
        File(projects.directory(broken), "project.json").writeText("{")

        assertEquals(listOf(newer, older), projects.all().map { it.id })
        assertNull(projects.load(broken))
    }

    @Test
    fun aTranscriptIsSavedBesideItsProjectAndGoesWithIt() {
        val projects = StudioProjects(folder.newFolder("studio"), folder.newFolder("exports"))
        val id = projects.create().also { projects.save(project(it, 1)) }
        val other = projects.create().also { projects.save(project(it, 2)) }
        val analysis =
            SpeechAnalysis(
                silences = listOf(EditRange(1.0, 2.0)),
                transcript =
                    Transcript(
                        "whisper.cpp",
                        "tiny.en-q5_1",
                        "en",
                        listOf(SpokenWord("Hello", 0.1, 0.4, 0.9)),
                    ),
            )

        projects.saveSpeech(id, analysis)
        projects.saveSpeech(other, analysis)

        assertEquals(analysis, projects.speech(id))
        projects.delete(id)
        assertNull(projects.speech(id))
        projects.removeAll()
        assertNull(projects.speech(other))
        assertFalse(folder.root.resolve("studio").exists())
    }

    @Test
    fun aTranscriptFinishingAfterItsProjectWasDeletedIsNotWritten() {
        val projects = StudioProjects(folder.newFolder("studio"), folder.newFolder("exports"))
        val id = projects.create().also { projects.save(project(it, 1)) }
        projects.delete(id)

        assertThrows(java.io.IOException::class.java) {
            projects.saveSpeech(id, SpeechAnalysis(emptyList()))
        }
        assertFalse(projects.directory(id).exists())
    }

    @Test
    fun aTranscriptSavedWhileTheProjectIsBeingDeletedNeverOutlivesIt() {
        val projects = StudioProjects(folder.newFolder("studio"), folder.newFolder("exports"))
        val analysis = SpeechAnalysis(List(2_000) { EditRange(it.toDouble(), it + 0.5) })
        repeat(200) {
            val id = projects.create().also { projects.save(project(it, 1)) }
            repeat(200) { index -> File(projects.directory(id), "segment-$index").writeText("x") }
            val started = CountDownLatch(1)
            val deleted = AtomicBoolean(false)
            val writer = thread {
                started.countDown()
                while (!deleted.get()) {
                    try {
                        projects.saveSpeech(id, analysis)
                        projects.markTranscribing(id, from = 0.0)
                    } catch (_: IOException) {
                        break
                    }
                }
            }
            started.await()

            projects.delete(id)
            deleted.set(true)
            writer.join()

            assertFalse(projects.directory(id).exists())
        }
    }

    @Test
    fun deletingAProjectRemovesItsTracks() {
        val projects = StudioProjects(folder.newFolder("studio"), folder.newFolder("exports"))
        val id = projects.create().also { projects.save(project(it, 1)) }
        projects.screen(id).writeText("video")
        val export = projects.export(project(id, 1)).apply { writeText("export") }

        projects.delete(id)

        assertFalse(projects.directory(id).exists())
        assertFalse(export.exists())
        assertNull(projects.load(id))
    }

    @Test
    fun removingEverythingAlsoRemovesSharedExports() {
        val projects = StudioProjects(folder.newFolder("studio"), folder.newFolder("exports"))
        val id = projects.create().also { projects.save(project(it, 1)) }
        val export = projects.export(project(id, 1)).apply { writeText("export") }
        val reframed =
            SocialAspect.entries.map {
                projects.export(project(id, 1), it).apply { writeText("export") }
            }

        projects.removeAll()

        assertFalse(export.exists())
        reframed.forEach { assertFalse(it.exists()) }
        assertEquals(emptyList<StudioProject>(), projects.all())
    }

    @Test
    fun everyAspectExportsToItsOwnNamedFileBesideTheOriginal() {
        val projects = StudioProjects(folder.newFolder("studio"), folder.newFolder("exports"))
        val project = project(projects.create(), 1).copy(title = "Demo: launch/plan")

        val names = (listOf(null) + SocialAspect.entries).map { projects.export(project, it).name }

        assertEquals(
            listOf(
                "Demo launch plan.mp4",
                "Demo launch plan 9x16.mp4",
                "Demo launch plan 1x1.mp4",
                "Demo launch plan 16x9.mp4",
            ),
            names,
        )
    }

    @Test
    fun aFileNameKeepsWhatAFileNameMayHold() {
        assertEquals(
            "Studio Recording Dec 23, 2026, 10.16 PM",
            exportName("Studio Recording Dec 23, 2026, 10:16 PM"),
        )
        assertEquals("Café à deux (日本)", exportName(" Café à deux (日本) "))
        assertEquals("Studio", exportName("..."))
        assertTrue(exportName("\uD83C\uDFAC".repeat(99)).toByteArray().size <= 220)
    }

    @Test
    fun editsSaveInTheOrderTheyWereMadeAndTheLastOneWins() = runTest {
        val root = folder.newFolder("studio")
        val projects =
            StudioProjects(
                root,
                folder.newFolder("exports"),
                CoroutineScope(StandardTestDispatcher(testScheduler)),
            )
        val id = projects.create()
        var failures = 0
        val edits = (1..5).map { project(id, 1).copy(title = "Edit $it") }

        edits.forEach { projects.saveLater(it) { failures++ } }
        runCurrent()

        assertEquals(edits.last(), projects.load(id))
        assertEquals(edits.last(), StudioProjects(root, folder.root).load(id))
        assertEquals(0, failures)
        assertEquals(listOf("project.json"), projects.directory(id).list()?.toList())
    }

    @Test
    fun aProjectOpenedAgainBeforeItsLastEditIsWrittenShowsThatEdit() = runTest {
        val root = folder.newFolder("studio")
        val projects =
            StudioProjects(
                root,
                folder.newFolder("exports"),
                CoroutineScope(StandardTestDispatcher(testScheduler)),
            )
        val id = projects.create().also { projects.save(project(it, 1)) }
        val edited = project(id, 1).copy(title = "Edited")

        projects.saveLater(edited) {}

        assertEquals(edited, projects.load(id))
        assertEquals(project(id, 1), StudioProjects(root, folder.root).load(id))
        runCurrent()
        assertEquals(edited, StudioProjects(root, folder.root).load(id))
    }

    @Test
    fun aFailedSaveIsReportedAndTheNextEditStillSaves() = runTest {
        val projects =
            StudioProjects(
                folder.newFolder("studio"),
                folder.newFolder("exports"),
                CoroutineScope(StandardTestDispatcher(testScheduler)),
            )
        val id = projects.create()
        var failures = 0
        val blocker = File(projects.directory(id), "project.json.next").apply { mkdirs() }

        projects.saveLater(project(id, 1)) { failures++ }
        runCurrent()
        blocker.delete()
        projects.saveLater(project(id, 2)) { failures++ }
        runCurrent()

        assertEquals(1, failures)
        assertEquals(project(id, 2), projects.load(id))
    }

    @Test
    fun aRecordingWithADraftButNoProjectIsUnfinishedUntilItIsFinished() {
        val projects = StudioProjects(folder.newFolder("studio"), folder.newFolder("exports"))
        val unfinished = projects.create().also { projects.saveDraft(project(it, 1)) }
        projects.screen(unfinished).writeText("v")
        projects.create().also { projects.save(project(it, 2)) }
        projects.create()

        assertEquals(listOf(unfinished), projects.unfinished())
        assertEquals(project(unfinished, 1), projects.draft(unfinished))

        projects.save(project(unfinished, 1))
        projects.finished(unfinished)

        assertEquals(emptyList<String>(), projects.unfinished())
        assertTrue(projects.screen(unfinished).isFile)
        assertNull(projects.draft(unfinished))
    }
}
