package so.cap.mobile.app

import java.io.File
import java.io.IOException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import so.cap.kit.AuthConfig
import so.cap.kit.CapJson

@Serializable
data class RememberedSignIn(
    val method: String? = null,
    val email: String? = null,
    val owner: String? = null,
    val config: AuthConfig? = null,
)

/**
 * What the sign-in screen may know before anyone is signed in. [RememberedSignIn.owner] is the
 * account whose recordings are still on this phone after its session ended.
 */
class SignInMemory(private val file: File, private val io: CoroutineDispatcher = Dispatchers.IO) {
    private val writing = Mutex()

    @Volatile
    var remembered: RememberedSignIn = load()
        private set

    suspend fun update(change: (RememberedSignIn) -> RememberedSignIn) = writing.withLock {
        val next = change(remembered)
        if (next == remembered) return@withLock
        remembered = next
        withContext(io) { write(next) }
    }

    private fun write(next: RememberedSignIn) {
        val pending = File(file.path + ".pending")
        try {
            pending.writeText(CapJson.json.encodeToString(RememberedSignIn.serializer(), next))
            if (!pending.renameTo(file)) pending.delete()
        } catch (_: IOException) {
            pending.delete()
        }
    }

    private fun load(): RememberedSignIn =
        try {
            CapJson.json.decodeFromString(RememberedSignIn.serializer(), file.readText())
        } catch (_: IOException) {
            RememberedSignIn()
        } catch (_: SerializationException) {
            RememberedSignIn()
        }
}
