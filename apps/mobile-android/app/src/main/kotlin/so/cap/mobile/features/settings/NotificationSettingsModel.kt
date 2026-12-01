package so.cap.mobile.features.settings

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.NotificationPreferences

class NotificationSettingsModel(private val api: CapApi, private val scope: CoroutineScope) {
    var preferences: NotificationPreferences? by mutableStateOf(null)
        private set

    var loadError: CapApiError? by mutableStateOf(null)
        private set

    var error: String? by mutableStateOf(null)
        private set

    var isSaving: Boolean by mutableStateOf(false)
        private set

    private var confirmed: NotificationPreferences? = null
    private val queue = ArrayDeque<Pair<NotificationPreferences.Kind, Boolean>>()
    private var changes = 0

    fun load(): Job = scope.launch {
        val asked = changes
        try {
            val loaded = api.notificationPreferences()
            if (asked != changes) return@launch
            confirmed = loaded
            if (!isSaving) preferences = loaded
            loadError = null
        } catch (failure: CapApiException) {
            if (preferences == null) loadError = failure.error
        }
    }

    fun set(kind: NotificationPreferences.Kind, enabled: Boolean): Job? {
        val current = preferences ?: return null
        preferences = current.with(kind, enabled)
        changes += 1
        error = null
        queue.addLast(kind to enabled)
        if (isSaving) return null
        isSaving = true
        return scope.launch {
            try {
                while (queue.isNotEmpty()) {
                    val (next, value) = queue.removeFirst()
                    try {
                        val saved = api.setNotification(next, value)
                        confirmed = saved
                        if (queue.isEmpty()) preferences = saved
                    } catch (failure: CapApiException) {
                        queue.clear()
                        error = failure.error.description
                        try {
                            confirmed = api.notificationPreferences()
                        } catch (_: CapApiException) {}
                        preferences = confirmed
                    }
                }
            } finally {
                isSaving = false
            }
        }
    }
}
