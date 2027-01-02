package so.cap.mobile.features.settings

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.OrganizationSettings
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.Toast

class OrganizationSettingsModel(private val session: SessionModel) {
    var settings: OrganizationSettings? by mutableStateOf(null)
        private set

    /** Why the last load failed, also while [settings] still shows an earlier one. */
    var loadError: CapApiError? by mutableStateOf(null)
        private set

    var isSaving: Boolean by mutableStateOf(false)
        private set

    var isUpdatingIcon: Boolean by mutableStateOf(false)
        private set

    var icon: ImageBitmap? by mutableStateOf(null)
        private set

    val name = TextFieldState()
    val domain = TextFieldState()

    private var loadedFor: String? = null
    private var written = 0
    private var saves = 0
    private var saved: OrganizationSettings? = null

    private val isCurrent: Boolean
        get() = !session.isSwitchingOrganization && loadedFor == session.organizationId

    val canManage: Boolean
        get() {
            val current = settings ?: return false
            return isCurrent &&
                current.canManage &&
                current.role.canManage &&
                session.bootstrap?.organizations?.any {
                    it.id == current.id && it.role.canManage
                } == true
        }

    val trimmedName: String
        get() = name.text.trim().toString()

    val normalizedDomain: String?
        get() = normalizeRestriction(domain.text.toString())

    val domainIsValid: Boolean
        get() {
            val value = normalizedDomain ?: return true
            return value.length <= 255 &&
                value.split(", ").all { isEmailShape(it) || domainPattern.matches(it) }
        }

    val canSave: Boolean
        get() {
            val current = settings ?: return false
            if (!canManage || trimmedName.length > 255) return false
            val changed =
                trimmedName != current.name ||
                    normalizedDomain != normalizeRestriction(current.allowedEmailDomain)
            return changed && domainIsValid && trimmedName.isNotEmpty()
        }

    private fun apply(loaded: OrganizationSettings, keepEdits: Boolean = false) {
        val previous = settings
        settings = loaded
        if (!keepEdits || previous == null || trimmedName == previous.name) {
            name.show(loaded.name)
        }
        val domainEdited = normalizedDomain != normalizeRestriction(previous?.allowedEmailDomain)
        if (!keepEdits || previous == null || !domainEdited) {
            domain.show(loaded.allowedEmailDomain.orEmpty())
        }
    }

    fun revertName() {
        settings?.let { name.show(it.name) }
    }

    fun revertDomain() {
        settings?.let { domain.show(it.allowedEmailDomain.orEmpty()) }
    }

    private fun TextFieldState.show(value: String) {
        if (text.toString() != value) setTextAndPlaceCursorAtEnd(value)
    }

    suspend fun load() {
        val organization = session.organizationId ?: return
        val seen = written
        if (loadedFor != organization) {
            val cached = session.recall(OrganizationSettings.serializer(), key(organization))
            if (
                cached?.id == organization &&
                    organization == session.organizationId &&
                    loadedFor != organization
            ) {
                loadedFor = organization
                apply(cached)
            }
        }
        try {
            val loaded = session.api.organizationSettings()
            if (organization != session.organizationId || seen != written) return
            if (loaded.id != organization) {
                settings = null
                loadedFor = null
                loadError = CapApiError.Forbidden
                return
            }
            val sameOrganization = loadedFor == organization
            loadedFor = organization
            if (!isSaving) apply(loaded, keepEdits = sameOrganization)
            loadError = null
            session.keep(OrganizationSettings.serializer(), loaded, key(organization))
        } catch (failure: CapApiException) {
            if (organization == session.organizationId) loadError = failure.error
        }
    }

    fun save(done: String?, undo: String? = null): Job? {
        val current = settings ?: return null
        if (!canSave) return null
        val organization = current.id
        val next = current.copy(name = trimmedName, allowedEmailDomain = normalizedDomain)
        if (!isSaving) saved = current
        val save = ++saves
        isSaving = true
        settings = next
        session.renameOrganization(organization, next.name)
        return session.scope.launch {
            session.organizationWrites.withLock {
                try {
                    if (session.organizationId != organization) return@withLock
                    val answer =
                        session.api.updateOrganizationSettings(next.name, next.allowedEmailDomain)
                    saved = answer
                    written += 1
                    if (save != saves) return@withLock
                    apply(answer, keepEdits = true)
                    session.keep(OrganizationSettings.serializer(), answer, key(organization))
                    session.reloadBootstrap().join()
                    done?.let { message ->
                        session.toasts.show(
                            message,
                            action = undo?.let { Toast.Action(it) { restore(current) } },
                        )
                    }
                } catch (failure: CapApiException) {
                    if (save == saves) {
                        saved?.let {
                            apply(it)
                            session.renameOrganization(organization, it.name)
                        }
                        session.toasts.show(failure.error)
                    }
                } finally {
                    if (save == saves) isSaving = false
                }
            }
        }
    }

    private fun restore(earlier: OrganizationSettings) {
        if (settings?.id != earlier.id) return
        name.show(earlier.name)
        domain.show(earlier.allowedEmailDomain.orEmpty())
        save(done = null)
    }

    fun changeIcon(
        change: suspend () -> OrganizationSettings,
        done: String,
        chosen: ImageBitmap? = null,
    ): Job? {
        if (!canManage || isUpdatingIcon) return null
        val organization = loadedFor
        val before = settings?.iconUrl
        val shownBefore = icon
        isUpdatingIcon = true
        icon = chosen
        if (chosen == null) showIcon(null)
        return session.scope.launch {
            session.organizationWrites.withLock {
                try {
                    if (session.organizationId != organization) return@withLock
                    showIcon(change().iconUrl)
                    written += 1
                    session.reloadBootstrap().join()
                    session.toasts.show(done)
                } catch (failure: CapApiException) {
                    icon = shownBefore
                    showIcon(before)
                    session.toasts.show(failure.error)
                } finally {
                    isUpdatingIcon = false
                }
            }
        }
    }

    private fun showIcon(url: String?) {
        settings = settings?.copy(iconUrl = url)
        saved = saved?.copy(iconUrl = url)
    }
}

private fun key(organizationId: String) = "organization-settings-$organizationId"

private val domainPattern = Regex("^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\\.)+[a-z]{2,63}$")

private fun normalizeRestriction(value: String?): String? {
    if (value.isNullOrBlank()) return null
    return value.split(',').joinToString(", ") { it.trim().lowercase() }
}

private fun isEmailShape(value: String): Boolean {
    if (value.any { it.isWhitespace() }) return false
    val at = value.indexOf('@')
    if (at < 1 || at != value.lastIndexOf('@')) return false
    val dot = value.indexOf('.', at + 2)
    return dot != -1 && dot < value.length - 1
}
