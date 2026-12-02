package so.cap.mobile.app

import java.io.File
import java.io.IOException
import java.util.UUID
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.SerializationException
import so.cap.kit.CapJson
import so.cap.kit.StudioProject

class StudioProjects(private val root: File, private val exports: File) {
    fun create(): String = UUID.randomUUID().toString().also { directory(it).mkdirs() }

    fun directory(id: String): File = File(root, id)

    fun screenSegments(id: String): File = File(directory(id), "screen-segments")

    fun cameraSegments(id: String): File = File(directory(id), "camera-segments")

    fun screen(id: String): File = File(directory(id), "screen.mp4")

    fun camera(id: String): File = File(directory(id), "camera.mp4")

    fun export(project: StudioProject): File {
        val name = project.title.replace(Regex("[^A-Za-z0-9 ._-]"), " ").trim().ifEmpty { "Studio" }
        val directory = File(exports, project.id).apply { mkdirs() }
        return File(directory, "$name.mp4")
    }

    fun load(id: String): StudioProject? = read(File(directory(id), PROJECT))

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

    fun saver(
        scope: CoroutineScope,
        io: CoroutineDispatcher = Dispatchers.IO,
        onFailure: () -> Unit,
    ): (StudioProject) -> Unit {
        val edits = Channel<StudioProject>(Channel.CONFLATED)
        scope.launch {
            for (project in edits) {
                try {
                    withContext(io) { save(project) }
                } catch (_: IOException) {
                    onFailure()
                }
            }
        }
        return { edits.trySend(it) }
    }

    fun all(): List<StudioProject> =
        root.listFiles().orEmpty().mapNotNull { load(it.name) }.sortedByDescending { it.createdAt }

    fun delete(id: String) {
        directory(id).deleteRecursively()
        File(exports, id).deleteRecursively()
    }

    fun removeAll() {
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

    private fun write(project: StudioProject, name: String) {
        val directory = directory(project.id)
        val next = File(directory, "$name.next")
        next.writeText(CapJson.json.encodeToString(project))
        if (!next.renameTo(File(directory, name))) throw IOException("Couldn't save the project")
    }

    private companion object {
        const val PROJECT = "project.json"
        const val DRAFT = "recording.json"
    }
}
