package so.cap.mobile.app

import java.io.File
import java.io.IOException
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.serialization.SerializationException
import so.cap.kit.CapJson
import so.cap.kit.SocialAspect
import so.cap.kit.StudioProject

class StudioProjects(
    private val root: File,
    private val exports: File,
    saves: CoroutineScope = CoroutineScope(SupervisorJob() + Dispatchers.IO),
) {
    private class Edit(val project: StudioProject, val onFailure: () -> Unit)

    private val pending = ConcurrentHashMap<String, StudioProject>()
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

    fun create(): String = UUID.randomUUID().toString().also { directory(it).mkdirs() }

    fun directory(id: String): File = File(root, id)

    fun screenSegments(id: String): File = File(directory(id), "screen-segments")

    fun cameraSegments(id: String): File = File(directory(id), "camera-segments")

    fun screen(id: String): File = File(directory(id), "screen.mp4")

    fun camera(id: String): File = File(directory(id), "camera.mp4")

    fun export(project: StudioProject, aspect: SocialAspect? = null): File {
        val name = project.title.replace(Regex("[^A-Za-z0-9 ._-]"), " ").trim().ifEmpty { "Studio" }
        val directory = File(exports, project.id).apply { mkdirs() }
        return File(directory, name + aspect?.let { " " + it.label }.orEmpty() + ".mp4")
    }

    fun load(id: String): StudioProject? = pending[id] ?: read(File(directory(id), PROJECT))

    fun save(project: StudioProject) = write(project, PROJECT)

    fun draft(id: String): StudioProject? = read(File(directory(id), DRAFT))

    fun saveDraft(project: StudioProject) = write(project, DRAFT)

    fun unfinished(): List<String> =
        root
            .listFiles()
            .orEmpty()
            .filter { File(it, DRAFT).isFile && !File(it, PROJECT).isFile }
            .map { it.name }

    fun finished(id: String) {
        screenSegments(id).deleteRecursively()
        cameraSegments(id).deleteRecursively()
        File(directory(id), DRAFT).delete()
    }

    fun saveLater(project: StudioProject, onFailure: () -> Unit) {
        pending[project.id] = project
        edits.trySend(Edit(project, onFailure))
    }

    fun all(): List<StudioProject> =
        root.listFiles().orEmpty().mapNotNull { load(it.name) }.sortedByDescending { it.createdAt }

    fun delete(id: String) {
        pending.remove(id)
        directory(id).deleteRecursively()
        File(exports, id).deleteRecursively()
    }

    fun removeAll() {
        pending.clear()
        root.deleteRecursively()
        exports.deleteRecursively()
    }

    private fun read(file: File): StudioProject? =
        try {
            CapJson.json.decodeFromString<StudioProject>(file.readText())
        } catch (_: IOException) {
            null
        } catch (_: SerializationException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }

    private fun write(project: StudioProject, name: String) =
        synchronized(WRITES) {
            val directory = directory(project.id)
            val next = File(directory, "$name.next")
            next.writeText(CapJson.json.encodeToString(project))
            if (!next.renameTo(File(directory, name)))
                throw IOException("Couldn't save the project")
        }

    private companion object {
        const val PROJECT = "project.json"
        const val DRAFT = "recording.json"
        val WRITES = Any()
    }
}
