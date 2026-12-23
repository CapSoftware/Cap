package so.cap.mobile.app

import java.io.File
import java.io.IOException
import java.io.OutputStream
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.serialization.SerializationException
import so.cap.kit.CapJson
import so.cap.kit.Rgb
import so.cap.kit.ScreenInsets
import so.cap.kit.ScreenshotProject

class ScreenshotProjects(
    private val root: File,
    private val exports: File,
    saves: CoroutineScope = CoroutineScope(SupervisorJob() + Dispatchers.IO),
) {
    private class Edit(val project: ScreenshotProject, val onFailure: () -> Unit)

    private val pending = ConcurrentHashMap<String, ScreenshotProject>()
    private val edits = Channel<Edit>(Channel.UNLIMITED)

    init {
        saves.launch {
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
        root.listFiles().orEmpty().filter { it != directory }.forEach { it.deleteRecursively() }
        pending.clear()
        return project
    }

    fun source(id: String): File = File(directory(id), SOURCE)

    fun export(id: String, name: String = "Screenshot.png"): File =
        File(File(File(exports, id), UUID.randomUUID().toString()).apply { mkdirs() }, name)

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
            root.deleteRecursively()
            exports.deleteRecursively()
        }

    private fun directory(id: String): File = File(root, id)

    private fun save(project: ScreenshotProject) =
        synchronized(WRITES) {
            val directory = directory(project.id)
            val next = File(directory, "$PROJECT.next")
            next.writeText(CapJson.json.encodeToString(project))
            if (!next.renameTo(File(directory, PROJECT)))
                throw IOException("Couldn't save the screenshot")
        }

    companion object {
        internal const val SOURCE = "source.png"
        private const val PROJECT = "project.json"
        private val WRITES = Any()
    }
}
