@file:UseSerializers(InstantSerializer::class)

package so.cap.kit

import java.io.File
import java.io.IOException
import java.time.Instant
import kotlinx.serialization.Serializable
import kotlinx.serialization.UseSerializers

/** A Cap that [owner] deleted on this phone and that the server still has. */
@Serializable
data class PendingDeletion(
    val capId: String,
    val owner: String,
    /** The server isn't told before this, so that the deletion can be undone. */
    val dueAt: Instant,
)

/** Deletions the server hasn't been told about, kept in [file] until it has. */
class PendingDeletions(private val file: File) {
    private val saved by lazy { load().associateByTo(linkedMapOf()) { it.capId } }

    val records: List<PendingDeletion>
        get() = synchronized(this) { saved.values.toList() }

    operator fun contains(capId: String): Boolean = synchronized(this) { capId in saved }

    /** One that is already kept stays due when it was, unless this is sooner. */
    fun add(capIds: Collection<String>, owner: String, dueAt: Instant) {
        synchronized(this) {
            for (id in capIds) {
                if (saved[id]?.let { it.dueAt <= dueAt } == true) continue
                saved[id] = PendingDeletion(id, owner, dueAt)
            }
            save()
        }
    }

    fun remove(capIds: Collection<String>) {
        synchronized(this) { if (saved.keys.removeAll(capIds.toSet())) save() }
    }

    // On a full phone the list still holds for as long as Cap runs.
    private fun save() {
        try {
            file.writeAtomically(CapJson.json.encodeToString(saved.values.toList()).toByteArray())
        } catch (_: IOException) {}
    }

    private fun load(): List<PendingDeletion> =
        try {
            CapJson.json.decodeFromString(file.readText())
        } catch (_: IOException) {
            emptyList()
        } catch (_: IllegalArgumentException) {
            emptyList()
        }
}
