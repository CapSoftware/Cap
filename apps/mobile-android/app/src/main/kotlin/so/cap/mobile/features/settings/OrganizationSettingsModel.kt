package so.cap.mobile.features.settings

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.withLock
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.OrganizationSettings
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.CapIcons

class OrganizationSettingsModel(private val session: SessionModel) {
    var settings: OrganizationSettings? by mutableStateOf(null)
        private set

    var loadError: CapApiError? by mutableStateOf(null)
        private set

    var error: CapApiError? by mutableStateOf(null)
        private set

    var isSaving: Boolean by mutableStateOf(false)
        private set

    var isUpdatingIcon: Boolean by mutableStateOf(false)
        private set

    val name = TextFieldState()
    val domain = TextFieldState()

    private var loadedFor: String? = null
    private var written = 0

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
            name.setTextAndPlaceCursorAtEnd(loaded.name)
        }
        val domainEdited = normalizedDomain != normalizeRestriction(previous?.allowedEmailDomain)
        if (!keepEdits || previous == null || !domainEdited) {
            domain.setTextAndPlaceCursorAtEnd(loaded.allowedEmailDomain.orEmpty())
        }
    }

    suspend fun load() {
        val organization = session.organizationId
        val seen = written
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
            apply(loaded, keepEdits = sameOrganization)
            loadError = null
        } catch (failure: CapApiException) {
            if (settings == null) loadError = failure.error
        }
    }

    fun save(done: String): Job? {
        if (
            !canManage ||
                isSaving ||
                trimmedName.isEmpty() ||
                trimmedName.length > 255 ||
                !domainIsValid
        ) {
            return null
        }
        val organization = loadedFor
        val newName = trimmedName
        val restriction = normalizedDomain
        isSaving = true
        error = null
        return session.scope.launch {
            session.organizationWrites.withLock {
                try {
                    if (session.organizationId != organization) return@withLock
                    apply(session.api.updateOrganizationSettings(newName, restriction))
                    written += 1
                    session.reloadBootstrap().join()
                    session.toasts.show(done, CapIcons.Organization)
                } catch (failure: CapApiException) {
                    error = failure.error
                } finally {
                    isSaving = false
                }
            }
        }
    }

    fun changeIcon(change: suspend () -> OrganizationSettings, done: String): Job? {
        if (!canManage || isUpdatingIcon) return null
        val organization = loadedFor
        isUpdatingIcon = true
        return session.scope.launch {
            session.organizationWrites.withLock {
                try {
                    if (session.organizationId != organization) return@withLock
                    apply(change(), keepEdits = true)
                    written += 1
                    session.reloadBootstrap().join()
                    session.toasts.show(done, CapIcons.Image)
                } catch (failure: CapApiException) {
                    session.toasts.show(failure.error)
                } finally {
                    isUpdatingIcon = false
                }
            }
        }
    }
}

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
