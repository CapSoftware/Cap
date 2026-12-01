package so.cap.mobile.app

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import kotlin.time.TimeSource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import so.cap.kit.Bootstrap
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CredentialSnapshot
import so.cap.kit.PlanStatus
import so.cap.kit.SnapshotCache

class SessionModel(
    private val api: CapApi,
    private val cache: SnapshotCache,
    val credentials: CredentialSnapshot,
    private val scope: CoroutineScope,
    private val timeSource: TimeSource = TimeSource.Monotonic,
) {
    val toasts = ToastCenter(scope)

    var bootstrap: Bootstrap? by mutableStateOf(null)
        private set

    var bootstrapError: CapApiError? by mutableStateOf(null)
        private set

    var plan: PlanStatus? by mutableStateOf(null)
        private set

    private var started = false
    private var bootstrapRefresh: Job? = null
    private val libraries = mutableMapOf<LibraryKey, LibraryModel>()

    val organizationId: String?
        get() = bootstrap?.let { it.activeOrganizationId ?: it.user.activeOrganizationId }

    val isPro: Boolean
        get() = plan?.upgraded ?: false

    val currentLibraryKey: LibraryKey?
        get() = organizationId?.let { LibraryKey(it, LibraryScope.Personal, folderId = null) }

    fun library(key: LibraryKey): LibraryModel =
        libraries.getOrPut(key) {
            LibraryModel(key, api, cache, credentials.userId, toasts, scope, timeSource)
        }

    fun start(): Job? {
        if (started) return null
        started = true
        return scope.launch {
            val cached = cache.read(Bootstrap.serializer(), credentials.userId, BOOTSTRAP_KEY)
            if (cached != null && bootstrap == null) bootstrap = cached
            joinAll(refreshBootstrap(), refreshPlan())
        }
    }

    fun refreshBootstrap(): Job {
        bootstrapRefresh
            ?.takeIf { it.isActive }
            ?.let {
                return it
            }
        val refresh = scope.launch {
            val fresh =
                try {
                    api.bootstrap()
                } catch (failure: CapApiException) {
                    bootstrapError = failure.error
                    return@launch
                }
            apply(fresh)
            bootstrapError = null
            cache.write(Bootstrap.serializer(), fresh, credentials.userId, BOOTSTRAP_KEY)
        }
        bootstrapRefresh = refresh
        return refresh
    }

    fun refreshPlan(): Job = scope.launch {
        try {
            plan = api.plan()
        } catch (_: CapApiException) {}
    }

    private fun apply(fresh: Bootstrap) {
        val organizationChanged =
            organizationId != (fresh.activeOrganizationId ?: fresh.user.activeOrganizationId)
        bootstrap = fresh
        if (organizationChanged) {
            libraries.values.forEach { it.cancel() }
            libraries.clear()
        }
    }

    private companion object {
        const val BOOTSTRAP_KEY = "bootstrap"
    }
}

class SessionHolder(
    phase: StateFlow<Phase>,
    scope: CoroutineScope,
    private val create: (CredentialSnapshot, CoroutineScope) -> SessionModel,
) : ViewModel(scope) {
    var session: SessionModel? by mutableStateOf(null)
        private set

    private var sessionScope: CoroutineScope? = null

    init {
        scope.launch {
            phase.collect { current ->
                val credentials = (current as? Phase.SignedIn)?.credentials
                sessionScope?.cancel()
                sessionScope = null
                session = null
                if (credentials == null) return@collect
                val child = CoroutineScope(coroutineContext + SupervisorJob(coroutineContext[Job]))
                sessionScope = child
                session = create(credentials, child).also { it.start() }
            }
        }
    }
}
