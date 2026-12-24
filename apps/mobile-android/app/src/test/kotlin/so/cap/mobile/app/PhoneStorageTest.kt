package so.cap.mobile.app

import java.io.File
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import so.cap.kit.StudioProject
import so.cap.kit.StudioRecording
import so.cap.kit.StudioTrack

class PhoneStorageTest {
    @get:Rule val folder = TemporaryFolder()

    private val hour = 60 * 60 * 1000L
    private val today = 1_000 * hour
    private val root by lazy { folder.newFolder("files") }
    private val cache by lazy { folder.newFolder("cache") }
    private val images by lazy { cache.resolve("images") }
    private val projects by lazy {
        StudioProjects(root.resolve("studio"), cache.resolve("exports"))
    }
    private val screenshots by lazy {
        ScreenshotProjects(root.resolve("screenshots"), cache.resolve("exports/screenshots"))
    }
    private val storage by lazy {
        PhoneStorage(
            folders =
                PhoneStorage.Folders(
                    studio = root.resolve("studio"),
                    screenshots = root.resolve("screenshots"),
                    unsent = listOf(root.resolve("uploads"), root.resolve("recordings")),
                    speech = root.resolve("models"),
                    images = images,
                    cache = cache,
                    kept = setOf(cache.resolve("snapshots")),
                ),
            projects = projects,
            screenshots = screenshots,
            unsentCount = { 2 },
            clearImages = { images.deleteRecursively() },
            freeBytes = { 5_000 },
            now = { today },
        )
    }

    private fun write(file: File, bytes: Int, age: Long = 2 * hour): File = file.apply {
        parentFile?.mkdirs()
        writeBytes(ByteArray(bytes))
        setLastModified(today - age)
    }

    private fun project(bytes: Int, createdAt: Long): String {
        val id = projects.create()
        projects.save(
            StudioProject(
                id = id,
                title = "Demo",
                createdAt = createdAt,
                recording = StudioRecording(duration = 12.0, screen = StudioTrack(1080, 2340)),
            )
        )
        write(projects.screen(id), bytes)
        return id
    }

    @Test
    fun everyPartIsCountedOnceAndLargestProjectsComeFirst() = runBlocking {
        val small = project(1_000, createdAt = 2)
        val large = project(9_000, createdAt = 1)
        val unfinished = projects.create()
        write(projects.screen(unfinished), 700)
        write(root.resolve("uploads/clip.mp4"), 300)
        write(root.resolve("recordings/cap.so/job/video.m4s"), 500)
        write(root.resolve("models/model.bin"), 60)
        write(images.resolve("one"), 40, age = 0)
        write(cache.resolve("exports/$large/Demo.mp4"), 20)
        write(cache.resolve("snapshots/user/bootstrap.json"), 5)

        val use = storage.measure()

        assertEquals(listOf(large, small), use.projects.map { it.id })
        assertEquals(700, use.unfinishedBytes)
        assertEquals(2, use.unsentCount)
        assertEquals(800, use.unsentBytes)
        assertEquals(60, use.speechBytes)
        assertEquals(60, use.temporaryBytes)
        assertEquals(
            use.projects.sumOf { it.bytes } + 700 + 800 + 60 + 60,
            use.totalBytes,
        )
    }

    @Test
    fun clearingTemporaryFilesLeavesRecordingsOfflineDataAndFilesInUse() = runBlocking {
        val kept =
            listOf(
                write(root.resolve("recordings/cap.so/job/video.m4s"), 500),
                write(root.resolve("uploads/clip.mp4"), 300),
                write(root.resolve("models/model.bin"), 60),
                write(cache.resolve("snapshots/user/bootstrap.json"), 5),
                write(cache.resolve("exports/new/Sharing now.mp4"), 20, age = 1_000),
                projects.screen(project(1_000, createdAt = 1)),
            )
        val export = write(cache.resolve("exports/old/Demo.mp4"), 20)
        write(images.resolve("one"), 40)

        storage.clearTemporary()

        assertFalse(export.exists())
        assertTrue(kept.all { it.isFile })
        assertEquals(0, storage.measure().temporaryBytes)
    }

    @Test
    fun onlyAFinishedProjectCanBeDeleted() = runBlocking {
        val finished = project(1_000, createdAt = 1)
        val recording = projects.create()
        write(projects.screen(recording), 700)

        assertTrue(storage.deleteProject(finished))
        assertFalse(storage.deleteProject(recording))

        assertFalse(projects.directory(finished).exists())
        assertTrue(projects.directory(recording).isDirectory)
    }

    private fun screenshot(bytes: Int, age: Long): String =
        screenshots
            .create(10, 20) { it.write(ByteArray(bytes)) }
            .id
            .also {
                screenshots.source(it).setLastModified(today - age)
            }

    @Test
    fun screenshotsAreListedNewestFirstAndOnlyTheDeletedOneGoes() = runBlocking {
        val old = screenshot(9_000, age = 2 * hour)
        val new = screenshot(1_000, age = hour)

        val use = storage.measure()
        assertEquals(listOf(new, old), use.screenshots.map { it.id })
        assertEquals(use.screenshotBytes, use.screenshots.sumOf { it.bytes })

        assertTrue(storage.deleteScreenshot(new))
        assertEquals(listOf(old), storage.measure().screenshots.map { it.id })
    }

    @Test
    fun theLastPictureIsWhicheverWasCapturedLater() = runBlocking {
        project(1_000, createdAt = today - 2 * hour)
        val screenshot = screenshot(10, age = hour)

        assertEquals(screenshots.source(screenshot), storage.measure().lastPicture)

        val later = project(1_000, createdAt = today)
        assertEquals(projects.screen(later), storage.measure().lastPicture)
    }
}
