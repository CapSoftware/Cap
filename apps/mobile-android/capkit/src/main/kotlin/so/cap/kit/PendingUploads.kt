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

/** The copy Cap keeps of what was picked, so that it can be sent whenever there is a network. */
@Serializable
data class StagedFile(
    val path: String,
    val fileName: String,
    val contentType: String,
    val size: Long,
    val durationSeconds: Double? = null,
    val width: Int? = null,
    val height: Int? = null,
    val fps: Double? = null,
)

/** Something picked on this phone that the server doesn't have all of yet. */
@Serializable
data class PendingUpload(
    val userId: String,
    val organizationId: String?,
    val folderId: String?,
    val title: String,
    val isImage: Boolean,
    /** Where it was picked. It can be copied from there again if Cap closes before [file] is. */
    val pickedFrom: String,
    val file: StagedFile? = null,
    /** Null until the server has made a Cap for it, and again after one that came to nothing. */
    val cap: UploadCreated? = null,
    val capMadeAt: Instant? = null,
    val temporaryBody: String? = null,
    val linkCopied: Boolean = false,
    /** It was shared with others, and the share sheet copies all their links as one. */
    val copiedTogether: Boolean = false,
    /** What was uploaded, if it is a screenshot whose marks can still be changed on this phone. */
    val screenshot: ScreenshotProject? = null,
    /** Why it stopped. It waits here until someone tries again or gives it up. */
    val failure: String? = null,
    val state: State = State.UPLOADING,
    val createdAt: Instant = Instant.now(),
    val id: String = UUID.randomUUID().toString(),
) {
    @Serializable(with = State.Serializer::class)
    enum class State(override val rawValue: String) : RawValue {
        UPLOADING("uploading"),
        UPLOADED("uploaded");

        internal object Serializer : RawValueSerializer<State>("PendingUpload.State", entries)
    }

    /** From the start, without the Cap it had. */
    fun startedOver() =
        copy(cap = null, capMadeAt = null, linkCopied = false, state = State.UPLOADING)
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

    fun of(id: String): PendingUpload? = synchronized(saved) { saved[id] }

    fun ofCap(capId: String): PendingUpload? = records.firstOrNull { it.cap?.id == capId }

    fun add(record: PendingUpload) = save { it[record.id] = record }

    /** Null when it has been given up in the meantime. */
    fun update(id: String, change: (PendingUpload) -> PendingUpload): PendingUpload? {
        var changed: PendingUpload? = null
        save { records ->
            changed = records[id]?.let(change)
            changed?.let { records[id] = it }
        }
        return changed
    }

    fun remove(id: String) {
        var removed: PendingUpload? = null
        save { removed = it.remove(id) }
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
                    .flatMap { listOfNotNull(it.file?.path, it.temporaryBody) }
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
        record.file?.let { File(it.path).delete() }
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
