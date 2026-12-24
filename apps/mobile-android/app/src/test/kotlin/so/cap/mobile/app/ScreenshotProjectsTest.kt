package so.cap.mobile.app

import java.io.File
import java.io.IOException
import java.time.Instant
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.Annotation
import so.cap.kit.AnnotationType
import so.cap.kit.ScreenshotProject

@OptIn(ExperimentalCoroutinesApi::class)
class ScreenshotProjectsTest {
    @get:Rule val folder = TemporaryFolder()

    private fun arrow(project: ScreenshotProject, length: Double) =
        project.adding(Annotation("a", AnnotationType.ARROW, 10.0, 10.0, length, length))

    @Test
    fun aNewScreenshotKeepsItsSourceAndLoadsBack() {
        val projects = ScreenshotProjects(folder.newFolder("shots"), folder.newFolder("exports"))

        val created = projects.create(1080, 2340) { it.write(byteArrayOf(1, 2, 3)) }

        assertEquals(ScreenshotProject(created.id, 1080, 2340), projects.load(created.id))
        assertEquals(listOf<Byte>(1, 2, 3), projects.source(created.id).readBytes().toList())
    }

    @Test
    fun anImportBegunBeforeSignOutIsRefusedAfterIt() {
        val root = folder.newFolder("shots")
        val projects = ScreenshotProjects(root, folder.newFolder("exports"))
        val session = projects.session()

        projects.removeAll()

        assertThrows(IOException::class.java) {
            projects.create(10, 10, session = session) { it.write(0) }
        }
        assertEquals(emptyList<String>(), root.list().orEmpty().toList())
    }

    @Test
    fun aNewScreenshotLeavesTheOthersAndTheNewestComesFirst() {
        val projects = ScreenshotProjects(folder.newFolder("shots"), folder.newFolder("exports"))
        val first = projects.create(10, 10) { it.write(1) }
        projects.source(first.id).setLastModified(1_000_000)
        val second = projects.create(20, 40) { it.write(2) }

        val kept = projects.all()

        assertEquals(listOf(second.id, first.id), kept.map { it.id })
        assertEquals(listOf(20 to 40, 10 to 10), kept.map { it.width to it.height })
        assertEquals(Instant.ofEpochMilli(1_000_000), kept.last().takenAt)
        assertEquals(projects.source(first.id), kept.last().picture)
        assertEquals(listOf(false, false), kept.map { it.edited })
    }

    @Test
    fun aScreenshotCountsAsUploadedUntilItIsChangedAgain() = runTest {
        val projects =
            ScreenshotProjects(
                folder.newFolder("shots"),
                folder.newFolder("exports"),
                CoroutineScope(StandardTestDispatcher(testScheduler)),
            )
        val created = projects.create(100, 100) { it.write(0) }
        val marked = arrow(created, 40.0)

        // The upload can start before the last edit has reached the disk.
        projects.saveLater(marked) {}
        projects.markUploaded(marked)
        assertEquals(true, projects.all().single().uploaded)
        runCurrent()
        assertEquals(true, projects.all().single().uploaded)

        projects.saveLater(arrow(created, 60.0)) {}
        assertEquals(false, projects.all().single().uploaded)
        assertEquals(true, projects.all().single().edited)
    }

    @Test
    fun aDeletedScreenshotTakesItsExportsAndLeavesTheRest() {
        val projects = ScreenshotProjects(folder.newFolder("shots"), folder.newFolder("exports"))
        val gone = projects.create(10, 10) { it.write(1) }
        val stays = projects.create(10, 10) { it.write(2) }
        val export = projects.export(gone.id).apply { writeText("png") }
        val before = projects.changes.value

        projects.delete(gone.id)

        assertEquals(listOf(stays.id), projects.all().map { it.id })
        assertFalse(export.exists())
        assertNull(projects.load(gone.id))
        assertNotEquals(before, projects.changes.value)
    }

    @Test
    fun aSourceThatCannotBeWrittenLeavesNothingBehind() {
        val root = folder.newFolder("shots")
        val projects = ScreenshotProjects(root, folder.newFolder("exports"))

        val failed = runCatching {
            projects.create(10, 10) { throw java.io.IOException("disk full") }
        }

        assertEquals("disk full", failed.exceptionOrNull()?.message)
        assertEquals(emptyList<String>(), root.list()?.toList())
    }

    @Test
    fun editsSaveInTheOrderTheyWereMadeAndShowBeforeTheyAreWritten() = runTest {
        val root = folder.newFolder("shots")
        val projects =
            ScreenshotProjects(
                root,
                folder.newFolder("exports"),
                CoroutineScope(StandardTestDispatcher(testScheduler)),
            )
        val created = projects.create(100, 100) { it.write(0) }
        val edits = (1..5).map { arrow(created, it * 10.0) }
        var failures = 0

        edits.forEach { projects.saveLater(it) { failures++ } }

        assertEquals(edits.last(), projects.load(created.id))
        assertEquals(created, ScreenshotProjects(root, folder.root).load(created.id))
        runCurrent()
        assertEquals(edits.last(), ScreenshotProjects(root, folder.root).load(created.id))
        assertEquals(0, failures)
    }

    @Test
    fun anEditForAScreenshotThatWasDeletedIsDropped() = runTest {
        val root = folder.newFolder("shots")
        val projects =
            ScreenshotProjects(
                root,
                folder.newFolder("exports"),
                CoroutineScope(StandardTestDispatcher(testScheduler)),
            )
        val first = projects.create(100, 100) { it.write(0) }
        projects.delete(first.id)

        projects.saveLater(arrow(first, 40.0)) {}
        runCurrent()

        assertFalse(File(root, first.id).exists())
    }

    @Test
    fun removingEverythingAlsoRemovesExports() {
        val projects = ScreenshotProjects(folder.newFolder("shots"), folder.newFolder("exports"))
        val created = projects.create(10, 10) { it.write(0) }
        val export = projects.export(created.id).apply { writeText("png") }

        projects.removeAll()

        assertFalse(export.exists())
        assertNull(projects.load(created.id))
    }

    @Test
    fun aScreenshotThatCannotBeWrittenLeavesTheOneBeforeItAndItsEdits() = runTest {
        val root = folder.newFolder("shots")
        val projects =
            ScreenshotProjects(
                root,
                folder.newFolder("exports"),
                CoroutineScope(StandardTestDispatcher(testScheduler)),
            )
        val first = projects.create(100, 100) { it.write(7) }
        val edited = arrow(first, 40.0)
        projects.saveLater(edited) {}
        runCurrent()

        val failed = runCatching {
            projects.create(10, 10) { throw java.io.IOException("disk full") }
        }

        assertEquals("disk full", failed.exceptionOrNull()?.message)
        assertEquals(edited, ScreenshotProjects(root, folder.root).load(first.id))
        assertEquals(listOf<Byte>(7), projects.source(first.id).readBytes().toList())
        assertEquals(listOf(first.id), root.list()?.toList())
    }

    @Test
    fun copiesThatWereSentGoAfterADayExceptTheNewest() = runTest {
        val exports = folder.newFolder("exports")
        val root = folder.newFolder("shots")
        var now = 1_800_000_000_000
        val saves = CoroutineScope(StandardTestDispatcher(testScheduler))
        val projects = ScreenshotProjects(root, exports, saves) { now }
        val first = projects.create(10, 10) { it.write(0) }
        val second = projects.create(10, 10) { it.write(0) }
        fun send(id: String) =
            projects.export(id).apply {
                writeText("png")
                setLastModified(now)
            }
        val old = send(first.id)
        now += HOUR
        val copied = send(second.id)

        now += 24 * HOUR + 1
        ScreenshotProjects(root, exports, saves) { now }
        runCurrent()
        assertFalse(old.exists())
        assertEquals(listOf(second.id), exports.list()?.toList())
        assertEquals("png", copied.readText())

        send(first.id)
        send(first.id)
        assertFalse(copied.exists())
        assertEquals(2, exports.walk().count { it.isFile })
        assertEquals(setOf(first.id, second.id), projects.all().map { it.id }.toSet())
    }

    @Test
    fun everyExportIsItsOwnFileSoOneAlreadySharedNeverChanges() {
        val projects = ScreenshotProjects(folder.newFolder("shots"), folder.newFolder("exports"))
        val created = projects.create(10, 10) { it.write(0) }
        val shared = projects.export(created.id).apply { writeText("first") }

        val next = projects.export(created.id).apply { writeText("second") }

        assertNotEquals(shared, next)
        assertEquals("Screenshot.png", next.name)
        assertEquals("first", shared.readText())
        projects.removeAll()
        assertFalse(shared.exists() || next.exists())
    }

    private companion object {
        const val HOUR = 60 * 60 * 1000L
    }
}
