package so.cap.mobile.app

import java.io.File
import java.io.IOException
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
    fun aNewScreenshotReplacesThePreviousOne() {
        val projects = ScreenshotProjects(folder.newFolder("shots"), folder.newFolder("exports"))
        val first = projects.create(10, 10) { it.write(1) }

        val second = projects.create(20, 20) { it.write(2) }

        assertNull(projects.load(first.id))
        assertFalse(projects.source(first.id).exists())
        assertEquals(20, projects.load(second.id)?.width)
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
    fun anEditForAScreenshotThatWasReplacedIsDropped() = runTest {
        val root = folder.newFolder("shots")
        val projects =
            ScreenshotProjects(
                root,
                folder.newFolder("exports"),
                CoroutineScope(StandardTestDispatcher(testScheduler)),
            )
        val first = projects.create(100, 100) { it.write(0) }
        projects.create(100, 100) { it.write(0) }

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
    fun aReplacementThatCannotBeWrittenKeepsThePreviousScreenshotAndItsEdits() = runTest {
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
}
