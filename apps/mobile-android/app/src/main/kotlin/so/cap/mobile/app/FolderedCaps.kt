package so.cap.mobile.app

import java.io.IOException
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.sync.withPermit
import so.cap.kit.CapApi
import so.cap.kit.CapApiException
import so.cap.kit.CapSummary
import so.cap.kit.CapsPage
import so.cap.kit.Folder
import so.cap.kit.SnapshotCache

/**
 * The newest Caps inside folders. The server's list of a library leaves them out, so whoever wants
 * the newest Cap of all has to ask here too.
 */
class FolderedCaps(private val api: CapApi, private val cache: SnapshotCache) {
    private val looking = Mutex()

    /** What was found last, without asking the server. */
    suspend fun known(user: String, folders: List<Folder>): List<CapSummary> =
        read(user)?.caps.orEmpty().filter { cap -> folders.any { it.id == cap.folderId } }

    /** Looks again only in [folders] whose number of Caps has changed since the last time. */
    suspend fun newest(user: String, folders: List<Folder>): List<CapSummary> =
        if (folders.isEmpty()) emptyList()
        else
            looking.withLock {
                val before = read(user)
                val held = before?.caps.orEmpty().groupBy { it.folderId }
                val looks = coroutineScope {
                    val room = Semaphore(AT_ONCE)
                    folders
                        .map { folder ->
                            async {
                                val caps = held[folder.id].orEmpty()
                                val same =
                                    before?.folders.orEmpty().any {
                                        it.id == folder.id && it.videoCount == folder.videoCount
                                    }
                                when {
                                    folder.videoCount == 0 -> folder to emptyList()
                                    same && caps.none { it.thumbnailUrl == null } -> folder to caps
                                    else -> room.withPermit { look(folder) } ?: (null to caps)
                                }
                            }
                        }
                        .awaitAll()
                }
                val seen = looks.mapNotNull { it.first }
                val caps = looks.flatMap { it.second }.sortedByDescending { it.createdAt }
                if (seen != before?.folders || caps != before.caps) {
                    val page = CapsPage(seen, caps, 1, caps.size, caps.size, null, hasMore = false)
                    cache.write(CapsPage.serializer(), page, user, KEY)
                }
                caps
            }

    private suspend fun look(folder: Folder): Pair<Folder, List<CapSummary>>? =
        try {
            folder to
                api.listCaps(folderId = folder.id, limit = EACH).caps.map {
                    it.copy(folderId = folder.id)
                }
        } catch (_: CapApiException) {
            null
        } catch (_: IOException) {
            null
        }

    private suspend fun read(user: String) = cache.read(CapsPage.serializer(), user, KEY)

    private companion object {
        const val KEY = "foldered-caps"
        const val EACH = 5
        const val AT_ONCE = 4
    }
}
