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
import so.cap.kit.SpeechAnalysis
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

    fun screen(id: String): File = File(directory(id), "screen.mp4")

    fun camera(id: String): File = File(directory(id), "camera.mp4")

    /** Pictures and sound of the timeline. They can be made again from the recording. */
    fun film(id: String): File = File(directory(id), "film")

    fun sound(id: String): File = File(directory(id), "sound")

    /** The picture an edit opens on. It can be made again from the recording. */
    fun opening(id: String): File = File(directory(id), "opening")

    fun export(project: StudioProject, aspect: SocialAspect? = null): File {
        val name = exportName(project.title)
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
        File(directory(id), DRAFT).delete()
    }

    fun speech(id: String): SpeechAnalysis? =
        try {
            CapJson.json.decodeFromString<SpeechAnalysis>(File(directory(id), SPEECH).readText())
        } catch (_: IOException) {
            null
        } catch (_: SerializationException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }

    fun saveSpeech(id: String, analysis: SpeechAnalysis) =
        synchronized(WRITES) {
            val directory = directory(id)
            if (!directory.isDirectory) throw IOException("The project was deleted")
            val next = File(directory, "$SPEECH.next")
            next.writeText(CapJson.json.encodeToString(analysis))
            if (!next.renameTo(File(directory, SPEECH)))
                throw IOException("Couldn't save the transcript")
        }

    fun transcribing(id: String): File = File(directory(id), TRANSCRIBING)

    fun markTranscribing(id: String, from: Double) = mark(id, transcribing(id), from.toString())

    /** There while a project waits for the speech model to arrive. */
    fun speechWanted(id: String): File = File(directory(id), SPEECH_WANTED)

    fun markSpeechWanted(id: String) = mark(id, speechWanted(id), "")

    fun wantingSpeech(): List<String> =
        root.listFiles().orEmpty().map { it.name }.filter { speechWanted(it).isFile }

    private fun mark(id: String, file: File, text: String) =
        synchronized(WRITES) {
            if (!directory(id).isDirectory) throw IOException("The project was deleted")
            file.writeText(text)
        }

    fun saveLater(project: StudioProject, onFailure: () -> Unit) {
        pending[project.id] = project
        edits.trySend(Edit(project, onFailure))
    }

    fun all(): List<StudioProject> =
        root.listFiles().orEmpty().mapNotNull { load(it.name) }.sortedByDescending { it.createdAt }

    fun delete(id: String) {
        pending.remove(id)
        synchronized(WRITES) { directory(id).deleteRecursively() }
        File(exports, id).deleteRecursively()
    }

    fun removeAll() {
        pending.clear()
        synchronized(WRITES) { root.deleteRecursively() }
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
        const val SPEECH = "speech.json"
        const val TRANSCRIBING = "transcribing"
        const val SPEECH_WANTED = "speech-wanted"
        val WRITES = Any()
    }
}

/** A project's title as a file name that phones, computers and memory cards all accept. */
internal fun exportName(title: String): String =
    title
        .replace(Regex("""(?<=\d):(?=\d)"""), ".")
        .replace(Regex("""[\\/:*?"<>|\p{Cntrl}]"""), " ")
        .replace(Regex("""\s+"""), " ")
        .trim(' ', '.')
        .take(LONGEST_NAME)
        .trim()
        .ifEmpty { "Studio" }

/** Leaves room for the shape and the extension, even when every letter takes four bytes. */
private const val LONGEST_NAME = 55
