package so.cap.mobile.features.analytics

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.time.Duration
import java.time.Instant
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import so.cap.kit.AnalyticsMetric
import so.cap.kit.AnalyticsRange
import so.cap.kit.AnalyticsSnapshot
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.SnapshotCache

sealed interface AnalyticsScope {
    data object Organization : AnalyticsScope

    data class Cap(val id: CapId, val title: String) : AnalyticsScope
}

class AnalyticsModel(
    val scope: AnalyticsScope,
    private val api: CapApi,
    private val cache: SnapshotCache,
    private val userId: String,
    private val coroutineScope: CoroutineScope,
    private val now: () -> Instant = Instant::now,
) {
    sealed interface State {
        data object Loading : State

        data class Loaded(val snapshot: AnalyticsSnapshot) : State

        data object ProRequired : State

        data class Failed(val error: CapApiError) : State
    }

    data class Key(val organizationId: String?, val range: AnalyticsRange, val spaceId: String?)

    data class Shown(val range: AnalyticsRange, val snapshot: AnalyticsSnapshot)

    var metric by mutableStateOf(AnalyticsMetric.VIEWS)

    var range by mutableStateOf(AnalyticsRange.WEEK)
        private set

    var spaceId: String? by mutableStateOf(null)
    var organizationId: String? by mutableStateOf(null)
        private set

    private var previousRange by mutableStateOf(AnalyticsRange.WEEK)
    private val states = mutableStateMapOf<Key, State>()
    private val problems = mutableStateMapOf<Key, CapApiError>()
    private val refreshing = mutableStateMapOf<Key, Unit>()
    private val loads = mutableMapOf<Key, Job>()
    private var spaceOrganizationId: String? = null

    val key: Key
        get() = Key(organizationId, range, spaceId)

    val state: State
        get() = states[key] ?: State.Loading

    val isRefreshing: Boolean
        get() = key in refreshing

    val problem: CapApiError?
        get() = problems[key]

    // The range left behind stays up, under its own name, until the chosen one has numbers.
    val shown: Shown?
        get() =
            loaded(range)?.let { Shown(range, it) }
                ?: loaded(previousRange)
                    ?.takeIf { state == State.Loading }
                    ?.let { Shown(previousRange, it) }

    fun loaded(range: AnalyticsRange): AnalyticsSnapshot? =
        (states[key.copy(range = range)] as? State.Loaded)?.snapshot

    fun isLoading(range: AnalyticsRange): Boolean = key.copy(range = range) in refreshing

    fun select(next: AnalyticsRange) {
        if (next == range) return
        if (state is State.Loaded) previousRange = range
        range = next
    }

    fun organizationChanged(id: String?) {
        if (id == organizationId) return
        loads.values.toList().forEach { it.cancel() }
        organizationId = id
        if (id != null && id != spaceOrganizationId) {
            spaceId = null
            spaceOrganizationId = id
        }
    }

    fun load(force: Boolean = false): Job? {
        val key = key
        if (key.organizationId == null) return null
        loads[key]?.let {
            return it
        }
        if (!force && isFresh(key)) {
            prefetchAround(key)
            return null
        }
        if (states[key] is State.Failed) states.remove(key)
        return start(key, force)
    }

    private fun isFresh(key: Key): Boolean {
        val snapshot = (states[key] as? State.Loaded)?.snapshot ?: return false
        return Duration.between(snapshot.fetchedAt, now()) < FRESH_FOR
    }

    private fun prefetchAround(key: Key) {
        val ranges = AnalyticsRange.entries
        for (step in listOf(1, -1)) {
            val neighbour = key.copy(range = ranges.getOrNull(key.range.ordinal + step) ?: continue)
            if (neighbour !in loads && !isFresh(neighbour)) start(neighbour, force = false)
        }
    }

    private fun start(key: Key, force: Boolean): Job {
        refreshing[key] = Unit
        val job =
            coroutineScope.launch(start = CoroutineStart.LAZY) {
                try {
                    restore(key)
                    if (force || !isFresh(key)) fetch(key)
                } finally {
                    refreshing.remove(key)
                    loads.remove(key)
                }
                if (key == this@AnalyticsModel.key && states[key] is State.Loaded) {
                    prefetchAround(key)
                }
            }
        loads[key] = job
        job.start()
        return job
    }

    private suspend fun restore(key: Key) {
        val cacheKey = cacheKey(key)
        if (states[key] != null || cacheKey == null) return
        val saved = cache.read(AnalyticsSnapshot.serializer(), userId, cacheKey) ?: return
        if (states[key] == null && key.organizationId == organizationId) {
            states[key] = State.Loaded(saved)
        }
    }

    private suspend fun fetch(key: Key) {
        val response =
            try {
                when (scope) {
                    AnalyticsScope.Organization -> api.organizationAnalytics(key.range, key.spaceId)
                    is AnalyticsScope.Cap -> api.capAnalytics(scope.id, key.range)
                }
            } catch (failure: CapApiException) {
                if (
                    failure.error == CapApiError.Cancelled || key.organizationId != organizationId
                ) {
                    return
                }
                if (states[key] is State.Loaded) problems[key] = failure.error
                else if (key == this.key) states[key] = State.Failed(failure.error)
                return
            }
        if (key.organizationId != organizationId) return
        problems.remove(key)
        val data = response.data
        if (!response.available || data == null) {
            states[key] = State.ProRequired
            return
        }
        val snapshot = AnalyticsSnapshot(data, now())
        states[key] = State.Loaded(snapshot)
        cacheKey(key)?.let { cache.write(AnalyticsSnapshot.serializer(), snapshot, userId, it) }
    }

    private fun cacheKey(key: Key): String? {
        if (scope != AnalyticsScope.Organization) return null
        val organization = key.organizationId ?: return null
        return listOf("analytics", organization, key.spaceId ?: "all", key.range.rawValue)
            .joinToString("-")
    }

    private companion object {
        val FRESH_FOR: Duration = Duration.ofMinutes(5)
    }
}
