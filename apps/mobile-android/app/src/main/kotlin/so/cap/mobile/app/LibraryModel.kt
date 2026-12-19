package so.cap.mobile.app

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.time.Duration
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeMark
import kotlin.time.TimeSource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapSummary
import so.cap.kit.CapsPage
import so.cap.kit.Folder
import so.cap.kit.SnapshotCache
import so.cap.kit.UploadPhase

sealed interface LibraryScope {
    data object Personal : LibraryScope

    data class Space(val id: String) : LibraryScope

    val spaceId: String?
        get() = (this as? Space)?.id
}

enum class LibrarySort {
    NEWEST,
    OLDEST,
    MOST_VIEWED,
    LONGEST,
    NAME,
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
    private val edits: CapEdits = CapEdits(),
    private val awaitOrganization: suspend () -> Unit = {},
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

    var folderInsertionStamp: Int by mutableIntStateOf(0)
        private set

    private var shownFolderInsertion = 0
        private set

    var status: Status by mutableStateOf(Status.Idle)
        private set

    var total: Int by mutableIntStateOf(0)
        private set

    var hasMore: Boolean by mutableStateOf(false)
        private set

    var isLoadingMore: Boolean by mutableStateOf(false)
        private set

    var loadMoreError: CapApiError? by mutableStateOf(null)
        private set

    var sort: LibrarySort by mutableStateOf(LibrarySort.NEWEST)
        private set

    var refreshError: CapApiError? by mutableStateOf(null)
        private set

    var refreshing: Boolean by mutableStateOf(false)
        private set

    val showingOfflineCache: Boolean
        get() = refreshError == CapApiError.Offline && snapshot != null && !isEmpty

    private val scope = CoroutineScope(parent.coroutineContext + Job(parent.coroutineContext[Job]))
    private var generation = 0
    private var page = 1
    private var lastRefresh: TimeMark? = null
    private var poll: Job? = null
    private var paused = false
    private var snapshot: Pair<CapsPage, Int>? = null
    private var refreshOwed = false
    private var added = emptyList<Pair<Int, Folder>>()

    internal val isPolling: Boolean
        get() = poll?.isActive == true

    val isEmpty: Boolean
        get() = caps.isEmpty() && folders.isEmpty()

    val availableSorts: List<LibrarySort>
        get() = if (hasMore) listOf(LibrarySort.NEWEST) else LibrarySort.entries

    fun selectSort(next: LibrarySort): Boolean {
        if (next !in availableSorts) return false
        sort = next
        caps = sortedCaps(caps)
        return true
    }

    private fun sortedCaps(list: List<CapSummary>): List<CapSummary> =
        when (sort) {
            LibrarySort.NEWEST -> list.sortedWith(compareByDescending<CapSummary> { it.createdAt })
            LibrarySort.OLDEST -> list.sortedWith(compareBy<CapSummary> { it.createdAt })
            LibrarySort.MOST_VIEWED ->
                list.sortedWith(
                    compareByDescending<CapSummary> { it.viewCount }
                        .thenByDescending { it.createdAt }
                )
            LibrarySort.LONGEST ->
                list.sortedWith(
                    compareByDescending<CapSummary> { it.durationSeconds ?: -1.0 }
                        .thenByDescending { it.createdAt }
                )
            LibrarySort.NAME ->
                list.sortedWith(
                    compareBy<CapSummary> { it.title.lowercase() }.thenByDescending { it.createdAt }
                )
        }

    fun loadIfNeeded(resumingSearch: Boolean = false): Job {
        paused = false
        return scope.launch {
            if (resumingSearch && status == Status.Loaded) {
                schedulePolling()
                return@launch
            }
            if (status == Status.Idle && caps.isEmpty()) {
                val cached = cache.read(CapsPage.serializer(), userId, key.cacheKey)
                if (cached != null && caps.isEmpty()) {
                    snapshot = cached to edits.stamp
                    apply(cached, edits.stamp)
                    status = Status.Loaded
                }
            }
            val refreshedRecently = lastRefresh?.let { it.elapsedNow() < REFRESH_AFTER } ?: false
            if (!refreshedRecently) load(skipEmptyPages = !resumingSearch) else schedulePolling()
        }
    }

    fun pausePolling() {
        paused = true
        poll?.cancel()
    }

    fun refresh(forSearch: Boolean = false): Job = scope.launch {
        load(skipEmptyPages = !forSearch)
    }

    private suspend fun load(skipEmptyPages: Boolean = true): Boolean {
        awaitOrganization()
        generation += 1
        val current = generation
        val asked = edits.stamp
        refreshing = true
        isLoadingMore = false
        if (isEmpty) status = Status.Loading
        try {
            val first = api.listCaps(key.folderId, key.scope.spaceId, page = 1, limit = PAGE_SIZE)
            awaitOrganization()
            if (current != generation) return true
            refreshOwed = false
            apply(first, asked)
            refreshError = null
            status = Status.Loaded
            lastRefresh = timeSource.markNow()
            loadMoreError = null
            snapshot = first to asked
            refreshing = false
            saveSnapshot()
            if (current != generation) return true
            schedulePolling()
            if (skipEmptyPages && caps.isEmpty()) loadMore()?.join()
            return true
        } catch (failure: CapApiException) {
            if (current != generation) return true
            refreshError = failure.error
            if (isEmpty) status = Status.Failed(failure.error) else toasts.show(failure.error)
            return false
        } finally {
            if (current == generation) refreshing = false
        }
    }

    fun loadMoreIfNeeded(after: CapSummary): Job? {
        val index = caps.indexOfFirst { it.id == after.id }
        if (index < 0 || index < caps.size - LOAD_MORE_WITHIN || loadMoreError != null) return null
        return loadMore()
    }

    fun retryLoadMore(): Job? = loadMore()

    fun loadMoreForSearch(): Job? = loadMore(skipEmptyPages = false)

    private fun loadMore(skipEmptyPages: Boolean = true): Job? {
        if (!hasMore || isLoadingMore || refreshing) return null
        loadMoreError = null
        isLoadingMore = true
        val current = generation
        val asked = edits.stamp
        return scope.launch {
            try {
                do {
                    awaitOrganization()
                    if (current != generation) return@launch
                    val next =
                        api.listCaps(key.folderId, key.scope.spaceId, page + 1, limit = PAGE_SIZE)
                    awaitOrganization()
                    if (current != generation) return@launch
                    val known = caps.mapTo(mutableSetOf()) { it.id }
                    val added = edits.shown(next.caps.filter { it.id !in known }, asked)
                    caps = sortedCaps(caps + added)
                    hasMore = next.hasMore && next.page > page
                    page = next.page
                    total = next.total
                } while (skipEmptyPages && added.isEmpty() && hasMore)
                schedulePolling()
            } catch (failure: CapApiException) {
                if (current == generation) loadMoreError = failure.error
            } finally {
                if (current == generation) isLoadingMore = false
            }
        }
    }

    private fun apply(first: CapsPage, asked: Int) {
        if (first.hasMore) sort = LibrarySort.NEWEST
        caps = sortedCaps(edits.shown(first.caps, asked))
        if (key.folderId == null) {
            added = added.filter { it.first == generation }
            val listed = first.folders.mapTo(mutableSetOf()) { it.id }
            folders = added.map { it.second }.filter { it.id !in listed } + first.folders
        }
        page = first.page
        hasMore = first.hasMore
        total = first.total - (first.caps.size - caps.size)
    }

    internal suspend fun saveSnapshot() {
        val (first, asked) = snapshot ?: return
        val shown = edits.shown(first.caps, asked)
        cache.write(
            CapsPage.serializer(),
            first.copy(caps = shown, total = first.total - (first.caps.size - shown.size)),
            userId,
            key.cacheKey,
        )
    }

    internal fun insert(folder: Folder) {
        if (folders.any { it.id == folder.id }) return
        added = listOf(generation to folder) + added
        folders = listOf(folder) + folders
        folderInsertionStamp += 1
    }

    fun takeFolderInsertion(): Boolean {
        if (folderInsertionStamp == shownFolderInsertion) return false
        shownFolderInsertion = folderInsertionStamp
        return true
    }

    internal fun update(id: String, change: (CapSummary) -> CapSummary) {
        caps = sortedCaps(caps.map { if (it.id == id) change(it) else it })
    }

    internal fun remove(id: String) {
        if (caps.none { it.id == id }) return
        caps = caps.filter { it.id != id }
        total -= 1
    }

    private fun processingIds(): List<String> =
        caps.filter { it.isProcessing && it.isOwned(userId) }.map { it.id }

    private fun schedulePolling() {
        poll?.cancel()
        if (paused || processingIds().isEmpty()) return
        poll =
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                pollWithBackoff(POLL_FIRST, POLL_LONGEST, ::pollOnce)
            }
    }

    internal suspend fun pollOnce(): Boolean {
        val ids = processingIds()
        if (ids.isEmpty()) return !refreshOwed || load()
        val statuses =
            try {
                api.capStatuses(ids).associateBy { it.id }
            } catch (failure: CapApiException) {
                return failure.error == CapApiError.Unauthorized
            }
        var finished = false
        caps =
            sortedCaps(
                caps.map { cap ->
                    val status = statuses[cap.id] ?: return@map cap
                    if (status.upload == null || status.upload?.phase == UploadPhase.COMPLETE) {
                        finished = true
                    }
                    cap.copy(upload = status.upload)
                }
            )
        if (finished) refreshOwed = true
        return refreshOwed && load()
    }

    fun cancel() {
        scope.cancel()
    }

    companion object {
        const val PAGE_SIZE = 30
        const val LOAD_MORE_WITHIN = 6
        val REFRESH_AFTER = 20.seconds
        val POLL_FIRST = 3.seconds
        val POLL_LONGEST = 15.seconds
    }
}

internal suspend fun pollWithBackoff(
    first: Duration,
    longest: Duration,
    once: suspend () -> Boolean,
) {
    var wait = first
    while (true) {
        delay(wait)
        if (once()) return
        wait = (wait * 1.5).coerceAtMost(longest)
    }
}
