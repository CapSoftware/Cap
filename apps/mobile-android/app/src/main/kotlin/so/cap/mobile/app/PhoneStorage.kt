package so.cap.mobile.app

import java.io.File
import java.time.Instant
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withContext

/** What a [file] shows, read [atSeconds] into it if it is a recording. */
data class StoredPicture(
    val file: File,
    val width: Int,
    val height: Int,
    val atSeconds: Double = 0.0,
)

data class StoredProject(
    val id: String,
    val title: String,
    val createdAt: Long,
    val seconds: Double,
    val bytes: Long,
    val picture: StoredPicture,
)

data class StoredScreenshot(
    val id: String,
    val takenAt: Instant,
    val bytes: Long,
    val picture: StoredPicture,
    val uploaded: Boolean,
)

/** Projects have the largest first, screenshots the newest. */
data class StorageUse(
    val projects: List<StoredProject>,
    val screenshots: List<StoredScreenshot>,
    val unfinishedBytes: Long,
    val unsentCount: Int,
    val unsentBytes: Long,
    val screenshotBytes: Long,
    val speechBytes: Long,
    val temporaryBytes: Long,
    val freeBytes: Long,
) {
    /** The newest thing captured on this phone, a recording or a screenshot. */
    val lastPicture: StoredPicture?
        get() {
            val recording = projects.maxByOrNull { it.createdAt }
            val screenshot = screenshots.firstOrNull()
            return when {
                recording == null -> screenshot?.picture
                screenshot == null || screenshot.takenAt.toEpochMilli() < recording.createdAt ->
                    recording.picture
                else -> screenshot.picture
            }
        }

    val studioBytes: Long
        get() = projects.sumOf { it.bytes } + unfinishedBytes

    val totalBytes: Long
        get() = studioBytes + unsentBytes + screenshotBytes + speechBytes + temporaryBytes
}

class PhoneStorage(
    private val folders: Folders,
    private val projects: StudioProjects,
    private val screenshots: ScreenshotProjects,
    private val unsentCount: () -> Int,
    private val clearImages: () -> Unit,
    private val freeBytes: () -> Long,
    private val now: () -> Long = System::currentTimeMillis,
) {
    class Folders(
        val studio: File,
        val screenshots: File,
        val unsent: List<File>,
        val speech: File,
        val images: File,
        val cache: File,
    )

    private val measured = MutableStateFlow<StorageUse?>(null)

    val latest: StateFlow<StorageUse?> = measured.asStateFlow()

    suspend fun measure(): StorageUse =
        withContext(Dispatchers.IO) {
            val finished =
                projects
                    .all()
                    .map {
                        StoredProject(
                            it.id,
                            it.title,
                            it.createdAt,
                            it.recording.duration,
                            projects.directory(it.id).size(),
                            StoredPicture(
                                projects.screen(it.id),
                                it.recording.screen.width,
                                it.recording.screen.height,
                                it.recording.cover,
                            ),
                        )
                    }
                    .sortedByDescending { it.bytes }
            val unsent = folders.unsent.sumOf { it.size() }
            StorageUse(
                    projects = finished,
                    screenshots =
                        screenshots.all().map {
                            StoredScreenshot(
                                it.id,
                                it.takenAt,
                                folders.screenshots.resolve(it.id).size(),
                                StoredPicture(it.picture, it.width, it.height),
                                it.uploaded,
                            )
                        },
                    unfinishedBytes = folders.studio.size() - finished.sumOf { it.bytes },
                    unsentCount = unsentCount(),
                    unsentBytes = unsent,
                    screenshotBytes = folders.screenshots.size(),
                    speechBytes = folders.speech.size(),
                    temporaryBytes = folders.images.size() + stale().sumOf { it.length() },
                    freeBytes = freeBytes(),
                )
                .also { measured.value = it }
        }

    suspend fun clearTemporary() =
        withContext(Dispatchers.IO) {
            clearImages()
            stale().forEach { it.delete() }
        }

    suspend fun deleteProject(id: String): Boolean =
        withContext(Dispatchers.IO) {
            if (projects.load(id) == null) return@withContext false
            projects.delete(id)
            !projects.directory(id).exists()
        }

    suspend fun deleteScreenshot(id: String): Boolean =
        withContext(Dispatchers.IO) {
            screenshots.delete(id)
            !folders.screenshots.resolve(id).exists()
        }

    // A file that is still being written, shared or read for an upload was touched recently.
    private fun stale(): List<File> {
        val oldest = now() - IN_USE_MILLIS
        return folders.cache
            .walkTopDown()
            .onEnter { it != folders.images }
            .filter { it.isFile && it.lastModified() < oldest }
            .toList()
    }

    private fun File.size(): Long = walkTopDown().filter { it.isFile }.sumOf { it.length() }

    private companion object {
        const val IN_USE_MILLIS = 60 * 60 * 1000L
    }
}
