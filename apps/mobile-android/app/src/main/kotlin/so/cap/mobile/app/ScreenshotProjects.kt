package so.cap.mobile.app

import android.graphics.Bitmap
import java.io.File
import java.io.IOException
import java.io.OutputStream
import java.time.Instant
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.serialization.SerializationException
import so.cap.kit.CapJson
import so.cap.kit.Rgb
import so.cap.kit.ScreenInsets
import so.cap.kit.ScreenshotProject
import so.cap.kit.Screenshots

/**
 * A screenshot that is still on this phone. [picture] shows it as it was last left, marks and all,
 * and is only ever [edited] ones' own small copy: the others show the file as it was taken, which
 * can be a page of 30,000 rows, so read it at the size you need.
 */
class KeptScreenshot(
    val project: ScreenshotProject,
    val takenAt: Instant,
    val picture: File,
    /** Its marks are in a Cap already, and nothing has changed since. */
    val uploaded: Boolean,
) {
    val id: String
        get() = project.id

    val edited: Boolean
        get() = project.edited

    val width: Int
        get() = project.visibleTrack.width

    val height: Int
        get() = project.visibleTrack.height
}

internal val ScreenshotProject.edited: Boolean
    get() = annotations.isNotEmpty() || crop != null || background != Screenshots.DEFAULT_BACKGROUND

/** Every screenshot stays until someone deletes it or signs out. */
class ScreenshotProjects(
    private val root: File,
    private val exports: File,
    saves: CoroutineScope = CoroutineScope(SupervisorJob() + Dispatchers.IO),
    private val now: () -> Long = System::currentTimeMillis,
) {
    private class Edit(val project: ScreenshotProject, val onFailure: () -> Unit)

    private val pending = ConcurrentHashMap<String, ScreenshotProject>()
    private val edits = Channel<Edit>(Channel.UNLIMITED)

    init {
        saves.launch {
            removeOldExports()
            for (edit in edits) {
                val project = edit.project
                try {
                    if (directory(project.id).isDirectory) save(project)
                } catch (_: IOException) {
                    edit.onFailure()
                }
                pending.remove(project.id, project)
            }
        }
    }

    private val counted = MutableStateFlow(0)

    /** Moves on when a screenshot is added, saved or deleted. */
    val changes: StateFlow<Int> = counted.asStateFlow()

    private val sessions = Any()
    private var generation = 0

    fun session(): Int = synchronized(sessions) { generation }

    fun create(
        width: Int,
        height: Int,
        insets: ScreenInsets? = null,
        barColor: Rgb? = null,
        session: Int = session(),
        writeSource: (OutputStream) -> Unit,
    ): ScreenshotProject =
        synchronized(sessions) {
            if (session != generation) throw IOException("The account changed")
            createNow(width, height, insets, barColor, writeSource)
        }

    private fun createNow(
        width: Int,
        height: Int,
        insets: ScreenInsets?,
        barColor: Rgb?,
        writeSource: (OutputStream) -> Unit,
    ): ScreenshotProject {
        val project =
            ScreenshotProject(
                UUID.randomUUID().toString(),
                width,
                height,
                insets = insets,
                barColor = barColor,
            )
        val directory = directory(project.id)
        if (!directory.mkdirs()) throw IOException("Couldn't create the screenshot")
        try {
            source(project.id).outputStream().use(writeSource)
            save(project)
        } catch (error: IOException) {
            directory.deleteRecursively()
            throw error
        }
        counted.update { it + 1 }
        return project
    }

    /** The newest first. It reads files, so call it off the main thread. */
    fun all(): List<KeptScreenshot> =
        root
            .listFiles()
            .orEmpty()
            .mapNotNull { directory ->
                val project = load(directory.name) ?: return@mapNotNull null
                val source = source(project.id)
                val sent = File(directory, UPLOADED)
                KeptScreenshot(
                    project,
                    takenAt(project.id),
                    cover(project.id)?.takeIf { project.edited } ?: source,
                    uploaded = sent.isFile && sent.readText() == project.json(),
                )
            }
            .sortedByDescending { it.takenAt }

    /** The picture is written once, when it is taken. */
    fun takenAt(id: String): Instant = Instant.ofEpochMilli(source(id).lastModified())

    // Each one has its own name, so nothing that caches pictures by name shows an old one.
    fun saveCover(id: String, picture: Bitmap) =
        synchronized(WRITES) {
            val old = cover(id)
            val number = old?.nameWithoutExtension?.substringAfter(COVER)?.toIntOrNull() ?: 0
            val next = File(directory(id), "$COVER${number + 1}.jpg")
            if (!directory(id).isDirectory) throw IOException("The screenshot was deleted")
            next.outputStream().use {
                picture.compress(Bitmap.CompressFormat.JPEG, COVER_QUALITY, it)
            }
            old?.delete()
            counted.update { it + 1 }
        }

    private fun cover(id: String): File? =
        directory(id)
            .listFiles { file -> file.name.startsWith(COVER) }
            ?.maxByOrNull {
                it.nameWithoutExtension.substringAfter(COVER).toIntOrNull() ?: 0
            }

    /** Call it once the server has it, because it changes what someone is told before deleting. */
    fun markUploaded(project: ScreenshotProject) {
        synchronized(WRITES) {
            val directory = directory(project.id)
            if (!directory.isDirectory) return
            try {
                File(directory, UPLOADED).writeText(project.json())
            } catch (_: IOException) {
                return
            }
        }
        counted.update { it + 1 }
    }

    fun delete(id: String) {
        pending.remove(id)
        synchronized(WRITES) { directory(id).deleteRecursively() }
        File(exports, id).deleteRecursively()
        counted.update { it + 1 }
    }

    fun source(id: String): File = File(directory(id), SOURCE)

    /** A file to share or copy. Other apps read it when they like, so it stays for a day. */
    fun export(id: String, name: String = "Screenshot.png"): File =
        synchronized(WRITES) {
            removeOldExports()
            File(File(File(exports, id), UUID.randomUUID().toString()).apply { mkdirs() }, name)
        }

    // Android may empty the cache at any time, and walkTopDown fails on a folder that has just
    // gone.
    private fun filesIn(folder: File): List<File> =
        folder.listFiles().orEmpty().flatMap {
            if (it.isDirectory) filesIn(it) else listOf(it)
        }

    // The newest may still be what is on the clipboard.
    private fun removeOldExports() =
        synchronized(WRITES) {
            val oldest = now() - EXPORT_MILLIS
            filesIn(exports)
                .sortedByDescending { it.lastModified() }
                .drop(1)
                .filter { it.lastModified() < oldest }
                .forEach { file ->
                    val copy = file.parentFile ?: return@forEach
                    copy.deleteRecursively()
                    // It only goes once no other copy is in it.
                    copy.parentFile?.delete()
                }
        }

    fun load(id: String): ScreenshotProject? =
        pending[id]
            ?: try {
                CapJson.json.decodeFromString<ScreenshotProject>(
                    File(directory(id), PROJECT).readText()
                )
            } catch (_: IOException) {
                null
            } catch (_: SerializationException) {
                null
            } catch (_: IllegalArgumentException) {
                null
            }

    fun saveLater(project: ScreenshotProject, onFailure: () -> Unit) {
        pending[project.id] = project
        edits.trySend(Edit(project, onFailure))
    }

    fun removeAll() =
        synchronized(sessions) {
            generation++
            pending.clear()
            synchronized(WRITES) { root.deleteRecursively() }
            exports.deleteRecursively()
            counted.update { it + 1 }
        }

    private fun ScreenshotProject.json(): String = CapJson.json.encodeToString(this)

    private fun directory(id: String): File = File(root, id)

    private fun save(project: ScreenshotProject) =
        synchronized(WRITES) {
            val directory = directory(project.id)
            val next = File(directory, "$PROJECT.next")
            next.writeText(project.json())
            if (!next.renameTo(File(directory, PROJECT)))
                throw IOException("Couldn't save the screenshot")
            counted.update { it + 1 }
        }

    companion object {
        private const val SOURCE = "source.png"
        private const val PROJECT = "project.json"
        private const val COVER = "cover-"
        private const val COVER_QUALITY = 88
        private const val EXPORT_MILLIS = 24 * 60 * 60 * 1000L
        private const val UPLOADED = "uploaded.json"
        private val WRITES = Any()
    }
}
