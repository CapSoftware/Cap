package so.cap.mobile.app

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapSummary
import so.cap.kit.CapsPage
import so.cap.kit.Folder
import so.cap.kit.SnapshotCache

sealed interface LibraryScope {
    data object Personal : LibraryScope

    data class Space(val id: String) : LibraryScope

    val spaceId: String?
        get() = (this as? Space)?.id
}

data class LibraryKey(
    val organizationId: String,
    val scope: LibraryScope,
    val folderId: String?,
) {
    val cacheKey: String
        get() =
            listOf("caps", organizationId, scope.spaceId ?: "personal", folderId ?: "root")
                .joinToString("-")
}

class LibraryModel(
    val key: LibraryKey,
    private val api: CapApi,
    private val cache: SnapshotCache,
    private val userId: String,
    private val toasts: ToastCenter,
    parent: CoroutineScope,
    private val timeSource: TimeSource,
) {
    sealed interface Status {
        data object Idle : Status

        data object Loading : Status

        data object Loaded : Status

        data class Failed(val error: CapApiError) : Status
    }

    var caps: List<CapSummary> by mutableStateOf(emptyList())
        private set

    var folders: List<Folder> by mutableStateOf(emptyList())
        private set

    var status: Status by mutableStateOf(Status.Idle)
        private set

    var total: Int by mutableIntStateOf(0)
        private set

    private val scope = CoroutineScope(parent.coroutineContext + Job(parent.coroutineContext[Job]))
    private var generation = 0
    private var lastRefresh: TimeMark? = null

    val isEmpty: Boolean
        get() = caps.isEmpty() && folders.isEmpty()

    fun loadIfNeeded(): Job = scope.launch {
        if (status == Status.Idle && caps.isEmpty()) {
            val cached = cache.read(CapsPage.serializer(), userId, key.cacheKey)
            if (cached != null && caps.isEmpty()) {
                apply(cached)
                status = Status.Loaded
            }
        }
        val refreshedRecently = lastRefresh?.let { it.elapsedNow() < REFRESH_AFTER } ?: false
        if (!refreshedRecently) load()
    }

    fun refresh(): Job = scope.launch { load() }

    private suspend fun load() {
        generation += 1
        val current = generation
        if (isEmpty) status = Status.Loading
        try {
            val first = api.listCaps(key.folderId, key.scope.spaceId, page = 1, limit = PAGE_SIZE)
            if (current != generation) return
            apply(first)
            status = Status.Loaded
            lastRefresh = timeSource.markNow()
            cache.write(CapsPage.serializer(), first, userId, key.cacheKey)
        } catch (failure: CapApiException) {
            if (current != generation) return
            if (isEmpty) status = Status.Failed(failure.error) else toasts.show(failure.error)
        }
    }

    private fun apply(first: CapsPage) {
        caps = first.caps
        if (key.folderId == null) folders = first.folders
        total = first.total
    }

    fun cancel() {
        scope.cancel()
    }

    companion object {
        const val PAGE_SIZE = 30
        val REFRESH_AFTER = 20.seconds
    }
}
