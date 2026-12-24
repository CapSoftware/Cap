package so.cap.mobile.app

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel
import kotlin.time.TimeSource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.joinAll
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.serialization.KSerializer
import kotlinx.serialization.builtins.serializer
import so.cap.kit.Bootstrap
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.CapId
import so.cap.kit.CapSummary
import so.cap.kit.CapUser
import so.cap.kit.CredentialSnapshot
import so.cap.kit.LinkAccess
import so.cap.kit.NotificationPreferences
import so.cap.kit.Organization
import so.cap.kit.PlanStatus
import so.cap.kit.SnapshotCache
import so.cap.kit.Space
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.features.analytics.AnalyticsModel
import so.cap.mobile.features.analytics.AnalyticsScope
import so.cap.mobile.features.cap.CommentDrafts
import so.cap.mobile.features.edit.EditSaves
import so.cap.mobile.features.settings.NotificationSettingsModel
import so.cap.mobile.features.settings.ProfileModel

class SessionModel(
    val api: CapApi,
    private val cache: SnapshotCache,
    val credentials: CredentialSnapshot,
    val scope: CoroutineScope,
    private val timeSource: TimeSource = TimeSource.Monotonic,
    onDeleted: (String) -> Unit = {},
) {
    val toasts = ToastCenter(scope)

    val foldered = FolderedCaps(api, cache)

    val editSaves = EditSaves(api, scope, toasts, ::capChanged)
    internal val commentDrafts = CommentDrafts(cache, credentials.userId)

    var bootstrap: Bootstrap? by mutableStateOf(null)
        private set

    var bootstrapError: CapApiError? by mutableStateOf(null)
        private set

    var plan: PlanStatus? by mutableStateOf(null)
        private set

    var planError: CapApiError? by mutableStateOf(null)
        private set

    private var planRequest = 0

    var libraryScope: LibraryScope by mutableStateOf(LibraryScope.Personal)
        private set

    var switchingTo: Organization? by mutableStateOf(null)
        private set

    val isSwitchingOrganization: Boolean
        get() = switchingTo != null

    private var started = false
    private var bootstrapRefresh: Job? = null
    private var bootstrapGeneration = 0
    private var switching: Job? = null
    private var scopeRestoredFor: String? = null
    private val libraries = mutableMapOf<LibraryKey, LibraryModel>()
    private val edits = CapEdits(onDeleted)
    val libraryPreferences = LibraryPreferences(cache, credentials.userId, scope)
    val deletions =
        CapDeletions(api, edits, scope, libraries::values) {
            toasts.show(it, icon = CapIcons.Warning, style = Toast.Style.Error)
        }
    private val deleting = mutableSetOf<String>()
    private val visibilityWrites = mutableMapOf<String, Mutex>()
    internal val profileWrites = Mutex()
    internal val organizationWrites = Mutex()

    val organizationId: String?
        get() = bootstrap?.let { it.activeOrganizationId ?: it.user.activeOrganizationId }

    val isPro: Boolean
        get() = plan?.upgraded ?: false

    val spaces: List<Space>
        get() = bootstrap?.spaces.orEmpty()

    val selectedSpace: Space?
        get() = libraryScope.spaceId?.let { id -> spaces.firstOrNull { it.id == id } }

    val showsScopeBar: Boolean
        get() = spaces.isNotEmpty() || (bootstrap?.organizations?.size ?: 0) > 1

    val currentLibraryKey: LibraryKey?
        get() = organizationId?.let { LibraryKey(it, libraryScope, folderId = null) }

    private var organizationAnalytics: AnalyticsModel? = null

    val analytics: AnalyticsModel
        get() =
            organizationAnalytics
                ?: analytics(AnalyticsScope.Organization).also {
                    it.organizationChanged(analyticsOrganizationId)
                    organizationAnalytics = it
                }

    val analyticsOrganizationId: String?
        get() = if (isSwitchingOrganization) null else organizationId

    private val capAnalytics =
        object : LinkedHashMap<AnalyticsScope, AnalyticsModel>(0, 0.75f, true) {
            override fun removeEldestEntry(
                eldest: MutableMap.MutableEntry<AnalyticsScope, AnalyticsModel>
            ): Boolean = size > KEPT_CAP_ANALYTICS
        }

    fun analytics(of: AnalyticsScope): AnalyticsModel =
        capAnalytics.getOrPut(of) { AnalyticsModel(of, api, cache, credentials.userId, scope) }

    fun knownCap(id: String): CapSummary? =
        libraries.values.firstNotNullOfOrNull { library ->
            library.caps.firstOrNull { it.id == id }
        }

    val recentCaps: List<CapSummary>
        get() =
            organizationId
                ?.let { libraries[LibraryKey(it, LibraryScope.Personal, folderId = null)] }
                ?.caps
                .orEmpty()

    fun library(key: LibraryKey): LibraryModel =
        libraries.getOrPut(key) {
            LibraryModel(key, api, cache, credentials.userId, toasts, scope, timeSource, edits) {
                switching?.join()
            }
        }

    fun start(): Job? {
        if (started) return null
        started = true
        return scope.launch {
            libraryPreferences.restore()
            val cached = cache.read(Bootstrap.serializer(), credentials.userId, BOOTSTRAP_KEY)
            if (cached != null && bootstrap == null) apply(cached, bootstrapGeneration)
            joinAll(refreshBootstrap(), refreshPlan())
        }
    }

    fun onEnd(block: () -> Unit) {
        scope.launch(start = CoroutineStart.UNDISPATCHED) {
            try {
                awaitCancellation()
            } finally {
                block()
            }
        }
    }

    fun refreshBootstrap(): Job {
        bootstrapRefresh
            ?.takeIf { it.isActive }
            ?.let {
                return it
            }
        val generation = bootstrapGeneration
        val refresh = scope.launch {
            val fresh =
                try {
                    api.bootstrap()
                } catch (failure: CapApiException) {
                    if (generation == bootstrapGeneration) bootstrapError = failure.error
                    return@launch
                }
            if (!apply(fresh, generation)) return@launch
            bootstrapError = null
            cache.write(Bootstrap.serializer(), fresh, credentials.userId, BOOTSTRAP_KEY)
        }
        bootstrapRefresh = refresh
        return refresh
    }

    fun reloadBootstrap(): Job {
        bootstrapGeneration += 1
        bootstrapRefresh = null
        return refreshBootstrap()
    }

    fun refreshPlan(): Job {
        val request = ++planRequest
        return scope.launch {
            if (plan == null) {
                plan = cache.read(PlanStatus.serializer(), credentials.userId, PLAN_KEY)
            }
            try {
                val fresh = api.plan()
                if (request != planRequest) return@launch
                plan = fresh
                planError = null
                cache.write(PlanStatus.serializer(), fresh, credentials.userId, PLAN_KEY)
            } catch (failure: CapApiException) {
                if (request == planRequest) planError = failure.error
            }
        }
    }

    // The remembered scope is read before anything changes, so that the bootstrap, the dropped
    // libraries and the scope change together and no library is made for a scope about to change.
    private suspend fun apply(fresh: Bootstrap, generation: Int): Boolean {
        val organization = fresh.activeOrganizationId ?: fresh.user.activeOrganizationId
        val remembered =
            if (organization == scopeRestoredFor) {
                null
            } else {
                cache.read(String.serializer(), credentials.userId, scopeKey(organization))
            }
        if (generation != bootstrapGeneration) return false
        if (organizationId != organization) {
            deletions.finish()
            libraries.values.forEach { it.cancel() }
            libraries.clear()
        }
        bootstrap = fresh
        organizationAnalytics?.organizationChanged(analyticsOrganizationId)
        val known = fresh.spaces.mapTo(mutableSetOf()) { it.id }
        if (remembered != null && remembered in known) {
            libraryScope = LibraryScope.Space(remembered)
        } else if (libraryScope.spaceId?.let { it !in known } == true) {
            libraryScope = LibraryScope.Personal
        }
        scopeRestoredFor = organization
        return true
    }

    fun select(selected: LibraryScope): Job? {
        libraryScope = selected
        val organization = organizationId ?: return null
        return scope.launch {
            val spaceId = selected.spaceId
            if (spaceId == null) {
                cache.remove(credentials.userId, scopeKey(organization))
            } else {
                cache.write(
                    String.serializer(),
                    spaceId,
                    credentials.userId,
                    scopeKey(organization),
                )
            }
        }
    }

    fun switchOrganization(organization: Organization): Job? {
        if (organization.id == organizationId || isSwitchingOrganization) return null
        switchingTo = organization
        organizationAnalytics?.organizationChanged(null)
        val switch = scope.launch {
            organizationWrites.withLock {
                try {
                    val fresh = api.setActiveOrganization(organization.id)
                    bootstrapGeneration += 1
                    apply(fresh, bootstrapGeneration)
                    bootstrapError = null
                    toasts.show("Switched to ${organization.name}", icon = CapIcons.Organization)
                    cache.write(Bootstrap.serializer(), fresh, credentials.userId, BOOTSTRAP_KEY)
                } catch (failure: CapApiException) {
                    toasts.show(failure.error)
                } finally {
                    switchingTo = null
                    organizationAnalytics?.organizationChanged(organizationId)
                }
            }
        }
        switching = switch
        return switch
    }

    val notificationSettings by lazy {
        NotificationSettingsModel(
            api,
            scope,
            recall = { recall(NotificationPreferences.serializer(), NOTIFICATIONS_KEY) },
            keep = { keep(NotificationPreferences.serializer(), it, NOTIFICATIONS_KEY) },
        )
    }

    val profile by lazy { ProfileModel(this) }

    fun updateUser(user: CapUser) {
        bootstrapGeneration += 1
        bootstrapRefresh = null
        bootstrap = bootstrap?.copy(user = user)
    }

    internal fun renameOrganization(id: String, name: String) {
        val current = bootstrap ?: return
        bootstrapGeneration += 1
        bootstrapRefresh = null
        bootstrap =
            current.copy(
                organizations =
                    current.organizations.map { if (it.id == id) it.copy(name = name) else it }
            )
    }

    internal suspend fun <T> recall(serializer: KSerializer<T>, key: String): T? =
        cache.read(serializer, credentials.userId, key)

    internal suspend fun <T> keep(serializer: KSerializer<T>, value: T, key: String) =
        cache.write(serializer, value, credentials.userId, key)

    var folderDraft: FolderDraft? by mutableStateOf(null)
        private set

    val canCreateFolder: Boolean
        get() =
            !isSwitchingOrganization &&
                (libraryScope == LibraryScope.Personal || selectedSpace?.canManage == true)

    fun beginFolder() {
        if (canCreateFolder) folderDraft = FolderDraft(libraryScope)
    }

    fun cancelFolder() {
        folderDraft = null
    }

    fun saveFolder(): Job? {
        val draft = folderDraft ?: return null
        val organization = organizationId ?: return null
        val name = draft.name.text.trim().toString()
        if (name.isEmpty() || draft.isSaving || isSwitchingOrganization) return null
        draft.isSaving = true
        draft.error = null
        return scope.launch {
            organizationWrites.withLock {
                try {
                    if (organizationId != organization) return@withLock
                    val folder = api.createFolder(name, draft.color, draft.scope.spaceId)
                    libraries[LibraryKey(organization, draft.scope, folderId = null)]?.insert(
                        folder
                    )
                    toasts.show("Folder created", CapIcons.Folder)
                    if (folderDraft === draft) folderDraft = null
                } catch (failure: CapApiException) {
                    if (folderDraft === draft) {
                        draft.error = failure.error.description
                    } else {
                        toasts.show(failure.error)
                    }
                } finally {
                    draft.isSaving = false
                }
            }
        }
    }

    fun setPublic(
        cap: CapSummary,
        isPublic: Boolean,
        linkAccess: LinkAccess? = null,
    ): Deferred<SharingResult>? {
        val id = CapId.parse(cap.id) ?: return null
        val token = edits.beginVisibility(cap, isPublic)
        libraries.values.forEach { library ->
            library.update(cap.id) {
                it.copy(isPublic = isPublic, linkAccess = linkAccess ?: it.linkAccess)
            }
        }
        val writes = visibilityWrites.getOrPut(cap.id) { Mutex() }
        return scope.async(start = CoroutineStart.UNDISPATCHED) {
            writes.withLock {
                var publishedFirst = false
                try {
                    val updated =
                        if (linkAccess != null && isPublic && !cap.isPublic) {
                            api.updateSharing(id, isPublic)
                            publishedFirst = true
                            api.updateSharing(id, isPublic, linkAccess)
                        } else {
                            api.updateSharing(id, isPublic, linkAccess)
                        }
                    if (!edits.visibilitySaved(cap.id, token, updated.isPublic)) {
                        return@withLock SharingResult.Superseded(edits.latestVisibility(cap.id))
                    }
                    libraries.values.toList().forEach { library ->
                        library.update(cap.id) {
                            it.copy(
                                isPublic = updated.isPublic,
                                linkAccess = updated.linkAccess,
                                linkRestricted = updated.linkRestricted,
                            )
                        }
                        library.saveSnapshot()
                    }
                    val restricted = updated.isPublic && updated.linkRestricted == true
                    if (linkAccess != null) {
                        if (restricted) {
                            toasts.show(
                                "Only your organization's emails can view",
                                CapIcons.Organization,
                            )
                        } else if (updated.isPublic) {
                            toasts.show("Anyone with the link can view", CapIcons.Globe)
                        }
                    } else if (restricted) {
                        toasts.show(
                            "Only your organization's emails can view",
                            CapIcons.Globe,
                        )
                    } else if (isPublic) {
                        toasts.show("Anyone with the link can view", CapIcons.Globe)
                    } else {
                        toasts.show("Only you and your team can view", CapIcons.Lock)
                    }
                    SharingResult.Saved(updated)
                } catch (failure: CapApiException) {
                    var actual: CapSummary? = null
                    var actualVisibility: Boolean? = null
                    if (publishedFirst) {
                        try {
                            actual = api.updateSharing(id, isPublic = false)
                            actualVisibility = false
                        } catch (_: CapApiException) {
                            actual =
                                try {
                                    api.cap(id).cap
                                } catch (_: CapApiException) {
                                    null
                                }
                            actualVisibility = actual?.isPublic ?: true
                        }
                    }
                    val shown =
                        edits.visibilityFailed(cap.id, token, actualVisibility)
                            ?: return@withLock SharingResult.Superseded(
                                edits.latestVisibility(cap.id)
                            )
                    val shownAccess = actual?.linkAccess ?: cap.linkAccess
                    val shownRestricted = actual?.linkRestricted ?: cap.linkRestricted
                    libraries.values.toList().forEach { library ->
                        library.update(cap.id) {
                            it.copy(
                                isPublic = shown,
                                linkAccess = shownAccess,
                                linkRestricted = shownRestricted,
                            )
                        }
                        library.saveSnapshot()
                    }
                    toasts.show(failure.error)
                    SharingResult.Refused(shown, shownAccess, shownRestricted)
                }
            }
        }
    }

    fun refreshLibraries() {
        libraries.values.forEach { it.refresh() }
    }

    fun capChanged(id: String, change: (CapSummary) -> CapSummary) {
        libraries.values.forEach { library -> library.update(id, change) }
    }

    fun rename(cap: CapSummary, title: String): Job? {
        val id = CapId.parse(cap.id) ?: return null
        val name = title.trim().take(MAX_TITLE)
        if (name.isEmpty() || name == cap.title) return null
        capChanged(cap.id) { it.copy(title = name) }
        return scope.launch {
            try {
                api.updateTitle(id, name)
            } catch (failure: CapApiException) {
                capChanged(cap.id) { if (it.title == name) it.copy(title = cap.title) else it }
                toasts.show(failure.error)
            }
        }
    }

    fun delete(cap: CapSummary): Deferred<Boolean>? {
        val id = CapId.parse(cap.id) ?: return null
        if (!deleting.add(cap.id)) return null
        return scope.async {
            try {
                api.deleteCap(id)
                edits.deleted(cap.id)
                libraries.values.toList().forEach {
                    it.remove(cap.id)
                    it.saveSnapshot()
                }
                toasts.show("Cap deleted", CapIcons.Delete)
                true
            } catch (failure: CapApiException) {
                toasts.show(failure.error)
                false
            } finally {
                deleting.remove(cap.id)
            }
        }
    }

    fun ownerBlocked(capId: String) {
        edits.deleted(capId)
        libraries.values.forEach { library ->
            library.remove(capId)
            library.refresh()
        }
    }

    private fun scopeKey(organizationId: String) = "scope-$organizationId"

    internal companion object {
        const val BOOTSTRAP_KEY = "bootstrap"
        private const val PLAN_KEY = "plan"
        private const val NOTIFICATIONS_KEY = "notification-preferences"
        private const val MAX_TITLE = 255
        private const val KEPT_CAP_ANALYTICS = 12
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

sealed interface SharingResult {
    data class Saved(val cap: CapSummary) : SharingResult

    data class Refused(
        val isPublic: Boolean,
        val linkAccess: LinkAccess?,
        val linkRestricted: Boolean?,
    ) : SharingResult

    data class Superseded(val isPublic: Boolean?) : SharingResult
}
