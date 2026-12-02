package so.cap.mobile.features.analytics

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import so.cap.kit.AnalyticsData
import so.cap.kit.AnalyticsRange
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.SnapshotCache
import so.cap.mobile.app.ToastCenter

sealed interface AnalyticsScope {
    data object Organization : AnalyticsScope

    data class Cap(val id: CapId, val title: String) : AnalyticsScope
}

class AnalyticsModel(
    val scope: AnalyticsScope,
    private val api: CapApi,
    private val cache: SnapshotCache,
    private val userId: String,
    private val toasts: ToastCenter,
    private val coroutineScope: CoroutineScope,
) {
    sealed interface State {
        data object Loading : State

        data class Loaded(val data: AnalyticsData) : State

        data object ProRequired : State

        data class Failed(val error: CapApiError) : State
    }

    data class Key(val organizationId: String?, val range: AnalyticsRange, val spaceId: String?)

    var range by mutableStateOf(AnalyticsRange.WEEK)
    var spaceId: String? by mutableStateOf(null)
    var organizationId: String? by mutableStateOf(null)

    private val states = mutableStateMapOf<Key, State>()
    private val refreshing = mutableStateMapOf<Key, Unit>()
    private val loads = mutableMapOf<Key, Job>()
    private var spaceOrganizationId: String? = null

    val key: Key
        get() = Key(organizationId, range, spaceId)

    val state: State
        get() = states[key] ?: State.Loading

    val isRefreshing: Boolean
        get() = key in refreshing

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
        if (key.organizationId == null || key in refreshing) return null
        if (!force && states[key] is State.Loaded) return null
        refreshing[key] = Unit
        val job =
            coroutineScope.launch(start = CoroutineStart.LAZY) {
                try {
                    fetch(key)
                } finally {
                    refreshing.remove(key)
                    loads.remove(key)
                }
            }
        loads[key] = job
        job.start()
        return job
    }

    private suspend fun fetch(key: Key) {
        val cacheKey = cacheKey(key)
        if (states[key] == null && cacheKey != null) {
            cache.read(AnalyticsData.serializer(), userId, cacheKey)?.let {
                states[key] = State.Loaded(it)
            }
        }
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
                if (states[key] is State.Loaded) toasts.show(failure.error)
                else states[key] = State.Failed(failure.error)
                return
            }
        if (key.organizationId != organizationId) return
        val data = response.data
        if (!response.available || data == null) {
            states[key] = State.ProRequired
            return
        }
        states[key] = State.Loaded(data)
        if (cacheKey != null) cache.write(AnalyticsData.serializer(), data, userId, cacheKey)
    }

    private fun cacheKey(key: Key): String? {
        if (scope != AnalyticsScope.Organization) return null
        val organization = key.organizationId ?: return null
        return listOf("analytics", organization, key.spaceId ?: "all", key.range.rawValue)
            .joinToString("-")
    }
}
