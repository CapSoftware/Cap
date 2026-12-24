@file:UseSerializers(InstantSerializer::class)

package so.cap.kit

import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.time.Duration
import java.time.Instant
import java.util.UUID
import kotlinx.serialization.Serializable
import kotlinx.serialization.UseSerializers

@Serializable
data class PendingUpload(
    val capId: String,
    val shareUrl: String,
    val rawFileKey: String,
    val contentLength: Long,
    val title: String,
    val userId: String,
    val isImage: Boolean,
    val sourceFile: String,
    val temporaryBody: String?,
    val linkCopied: Boolean = false,
    /** What was uploaded, if it is a screenshot whose marks can still be changed on this phone. */
    val screenshot: ScreenshotProject? = null,
    val state: State = State.UPLOADING,
    val createdAt: Instant = Instant.now(),
) {
    @Serializable(with = State.Serializer::class)
    enum class State(override val rawValue: String) : RawValue {
        UPLOADING("uploading"),
        UPLOADED("uploaded");

        internal object Serializer : RawValueSerializer<State>("PendingUpload.State", entries)
    }
}

class PendingUploads(val directory: File) {
    private val store = File(directory, "pending.json")
    private val saved = linkedMapOf<String, PendingUpload>()

    init {
        directory.mkdirs()
        saved += load()
        removeOrphanedFiles()
    }

    val records: List<PendingUpload>
        get() = synchronized(saved) { saved.values.sortedBy { it.createdAt } }

    fun add(record: PendingUpload) = save { it[record.capId] = record }

    fun attachTemporaryBody(capId: String, body: File) = save { records ->
        records[capId]?.let { records[capId] = it.copy(temporaryBody = body.path) }
    }

    fun markUploaded(capId: String): PendingUpload? {
        var uploaded: PendingUpload? = null
        save { records ->
            uploaded = records[capId]?.copy(state = PendingUpload.State.UPLOADED)
            uploaded?.let { records[capId] = it }
        }
        uploaded?.let(::deleteFiles)
        return uploaded
    }

    fun remove(capId: String) {
        var removed: PendingUpload? = null
        save { removed = it.remove(capId) }
        removed?.let(::deleteFiles)
    }

    fun removeAll() {
        var all = emptyList<PendingUpload>()
        save {
            all = it.values.toList()
            it.clear()
        }
        all.forEach(::deleteFiles)
    }

    fun removeOrphanedFiles(olderThan: Duration = Duration.ofMinutes(10)) {
        synchronized(saved) {
            val referenced =
                saved.values
                    .flatMap { listOfNotNull(it.sourceFile, it.temporaryBody) }
                    .map {
                        File(it).name
                    }
            val cutoff = Instant.now().minus(olderThan).toEpochMilli()
            for (item in directory.listFiles().orEmpty()) {
                if (item.name == store.name || item.name in referenced) continue
                if (item.lastModified() < cutoff) item.deleteRecursively()
            }
        }
    }

    private fun save(change: (MutableMap<String, PendingUpload>) -> Unit) {
        synchronized(saved) {
            val next = LinkedHashMap(saved)
            change(next)
            store.writeAtomically(CapJson.json.encodeToString(next.toMap()).toByteArray())
            saved.clear()
            saved.putAll(next)
        }
    }

    private fun load(): Map<String, PendingUpload> =
        try {
            CapJson.json.decodeFromString(store.readText())
        } catch (_: IOException) {
            emptyMap()
        } catch (_: IllegalArgumentException) {
            emptyMap()
        }

    private fun deleteFiles(record: PendingUpload) {
        File(record.sourceFile).delete()
        record.temporaryBody?.let { File(it).delete() }
    }
}

internal fun File.writeAtomically(bytes: ByteArray) {
    val temporary = File(parentFile, "$name.${UUID.randomUUID()}.tmp")
    try {
        FileOutputStream(temporary).use { output ->
            output.write(bytes)
            output.fd.sync()
        }
        Files.move(
            temporary.toPath(),
            toPath(),
            StandardCopyOption.ATOMIC_MOVE,
            StandardCopyOption.REPLACE_EXISTING,
        )
    } catch (error: IOException) {
        temporary.delete()
        throw error
    }
}
