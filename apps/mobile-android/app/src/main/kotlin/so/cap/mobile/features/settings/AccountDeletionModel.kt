package so.cap.mobile.features.settings

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import so.cap.kit.CapApiException
import so.cap.mobile.app.SessionModel

class AccountDeletionModel(private val session: SessionModel) {
    var isDeleting: Boolean by mutableStateOf(false)
        private set

    var error: String? by mutableStateOf(null)
        private set

    fun delete(onSignOut: () -> Unit): Job? {
        if (isDeleting) return null
        isDeleting = true
        error = null
        return session.scope.launch {
            try {
                session.api.requestAccountDeletion()
                onSignOut()
            } catch (failure: CapApiException) {
                error = failure.error.description
            } finally {
                isDeleting = false
            }
        }
    }
}
