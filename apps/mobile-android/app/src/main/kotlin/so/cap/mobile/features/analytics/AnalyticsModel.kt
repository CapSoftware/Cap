package so.cap.mobile.features.analytics

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.time.Duration
import java.time.Instant
import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.builtins.serializer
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

    // What is on screen, whole: the numbers and the longer range they are compared with. It is
    // replaced in one piece, so no line of it is ever about anything else.
    data class Shown(
        val range: AnalyticsRange,
        val snapshot: AnalyticsSnapshot,
        val wider: AnalyticsSnapshot? = null,
    )

    var metric by mutableStateOf(AnalyticsMetric.VIEWS)

    private var place by mutableStateOf(Key(null, AnalyticsRange.WEEK, null))
    private var presented by mutableStateOf<Pair<Key, Shown>?>(null)
    private val states = mutableStateMapOf<Key, State>()
    private val problems = mutableStateMapOf<Key, CapApiError>()
    private val refreshing = mutableStateMapOf<Key, Unit>()
    private val requests = mutableMapOf<Key, Job>()
    private var loading: Pair<Key, Job>? = null
    private var spaceOrganizationId: String? = null

    val key: Key
        get() = place

    val range: AnalyticsRange
        get() = place.range

    val organizationId: String?
        get() = place.organizationId

    var spaceId: String?
        get() = place.spaceId
        set(value) = goTo(place.copy(spaceId = value))

    val state: State
        get() = states[key] ?: State.Loading

    val isRefreshing: Boolean
        get() = key in refreshing

    val problem: CapApiError?
        get() = problems[key]

    // The range left behind stays up, under its own name, until the chosen one is complete.
    val shown: Shown?
        get() {
            val (from, shown) = presented ?: return null
            val isHere = from.copy(range = range) == key
            return shown.takeIf { isHere && (state is State.Loaded || state == State.Loading) }
        }

    fun loaded(range: AnalyticsRange): AnalyticsSnapshot? = snapshot(key.copy(range = range))

    private fun snapshot(key: Key): AnalyticsSnapshot? = (states[key] as? State.Loaded)?.snapshot

    fun select(next: AnalyticsRange) = goTo(place.copy(range = next))

    private fun goTo(next: Key) {
        if (next == place) return
        place = next
        presentIfWhole(next)
    }

    private fun presentIfWhole(key: Key) {
        val wider = wider(key)
        if (wider == null || snapshot(wider) != null) present(key)
    }

    fun organizationChanged(id: String?) {
        if (id == organizationId) return
        loading?.second?.cancel()
        loading = null
        requests.values.toList().forEach { it.cancel() }
        presented = null
        val space = spaceId.takeIf { id == null || id == spaceOrganizationId }
        if (id != null) spaceOrganizationId = id
        place = Key(id, range, space)
    }

    fun load(force: Boolean = false): Job? {
        val key = key
        if (key.organizationId == null) return null
        loading?.let { (loadingKey, job) -> if (loadingKey == key && job.isActive) return job }
        val wider = wider(key)
        if (!force && isFresh(key) && (wider == null || isFresh(wider))) {
            present(key)
            prefetchAround(key)
            return null
        }
        if (states[key] is State.Failed) states.remove(key)
        val job =
            coroutineScope.launch(start = CoroutineStart.LAZY) {
                restore(key)
                wider?.let { restore(it) }
                presentIfWhole(key)
                val request = request(key, force)
                val comparison = wider?.let { request(it, force = false) }
                request.join()
                if (snapshot(key) == null) return@launch
                withTimeoutOrNull(COMPARISON_PATIENCE) { comparison?.join() }
                present(key)
                if (key == this@AnalyticsModel.key) prefetchAround(key)
            }
        loading = key to job
        job.start()
        return job
    }

    private fun wider(key: Key): Key? =
        when (key.range) {
            AnalyticsRange.DAY -> AnalyticsRange.WEEK
            AnalyticsRange.WEEK -> AnalyticsRange.MONTH
            AnalyticsRange.MONTH -> AnalyticsRange.LIFETIME
            AnalyticsRange.LIFETIME -> null
        }?.let { key.copy(range = it) }

    private fun present(key: Key) {
        if (key != this.key) return
        val snapshot = snapshot(key) ?: return
        presented = key to Shown(key.range, snapshot, wider(key)?.let(::snapshot))
    }

    private fun isFresh(key: Key): Boolean {
        val snapshot = snapshot(key) ?: return false
        return Duration.between(snapshot.fetchedAt, now()) < FRESH_FOR
    }

    private fun prefetchAround(key: Key) {
        val ranges = AnalyticsRange.entries
        for (step in listOf(1, -1)) {
            val neighbour = key.copy(range = ranges.getOrNull(key.range.ordinal + step) ?: continue)
            if (!isFresh(neighbour)) request(neighbour, force = false)
        }
    }

    private fun request(key: Key, force: Boolean): Job {
        requests[key]?.let {
            return it
        }
        refreshing[key] = Unit
        val job =
            coroutineScope.launch(start = CoroutineStart.LAZY) {
                try {
                    restore(key)
                    if (force || !isFresh(key)) fetch(key)
                } finally {
                    refreshing.remove(key)
                    requests.remove(key)
                }
            }
        requests[key] = job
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
        (scope as? AnalyticsScope.Cap)?.let { keep(it.id) }
    }

    private suspend fun keep(cap: CapId) {
        val serializer = ListSerializer(String.serializer())
        val kept = cache.read(serializer, userId, KEPT_CAPS_KEY).orEmpty()
        if (kept.firstOrNull() == cap.rawValue) return
        val recent = listOf(cap.rawValue) + (kept - cap.rawValue)
        cache.write(serializer, recent.take(KEPT_CAPS), userId, KEPT_CAPS_KEY)
        for (id in recent.drop(KEPT_CAPS)) {
            AnalyticsRange.entries.forEach { cache.remove(userId, capKey(id, it)) }
        }
    }

    private fun cacheKey(key: Key): String? {
        val organization = key.organizationId ?: return null
        return when (scope) {
            AnalyticsScope.Organization ->
                listOf("analytics", organization, key.spaceId ?: "all", key.range.rawValue)
                    .joinToString("-")
            is AnalyticsScope.Cap -> capKey(scope.id.rawValue, key.range)
        }
    }

    private fun capKey(id: String, range: AnalyticsRange) = "cap-analytics-$id-${range.rawValue}"

    internal companion object {
        const val KEPT_CAPS = 50
        private const val KEPT_CAPS_KEY = "cap-analytics"
        private val FRESH_FOR: Duration = Duration.ofMinutes(5)

        // Numbers don't wait longer than this for the ones they are compared with.
        val COMPARISON_PATIENCE = 400.milliseconds
    }
}
