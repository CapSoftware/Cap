package so.cap.mobile.features.settings

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import so.cap.kit.CapApiException
import so.cap.kit.CapUser
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel

class ProfileModel(private val session: SessionModel) {
    var isSaving: Boolean by mutableStateOf(false)
        private set

    var isUpdatingImage: Boolean by mutableStateOf(false)
        private set

    var error: String? by mutableStateOf(null)
        private set

    private val writes = Mutex()

    fun save(first: String, last: String, invalid: String, done: String): Job? {
        if (first.isEmpty() || first.length > NAME_LIMIT || last.length > NAME_LIMIT) {
            error = invalid
            return null
        }
        isSaving = true
        error = null
        return session.scope.launch {
            writes.withLock {
                try {
                    session.updateUser(session.api.updateProfile(first, last.ifEmpty { null }))
                    session.toasts.show(done, R.drawable.ic_person)
                } catch (failure: CapApiException) {
                    error = failure.error.description
                } finally {
                    isSaving = false
                }
            }
        }
    }

    fun updateImage(change: suspend () -> CapUser, done: String): Job {
        isUpdatingImage = true
        return session.scope.launch {
            writes.withLock {
                try {
                    session.updateUser(change())
                    session.toasts.show(done, R.drawable.ic_photo_library)
                } catch (failure: CapApiException) {
                    session.toasts.show(failure.error)
                } finally {
                    isUpdatingImage = false
                }
            }
        }
    }

    private companion object {
        const val NAME_LIMIT = 255
    }
}
