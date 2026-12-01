package so.cap.mobile.features.auth

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import so.cap.kit.CapApi
import so.cap.kit.CapApiException
import so.cap.kit.EmailValidator

class SignInModel(private val api: CapApi, private val scope: CoroutineScope) {
    sealed interface Step {
        data object Start : Step

        data class Code(val email: String) : Step
    }

    sealed interface Activity {
        data object Email : Activity
    }

    var step: Step by mutableStateOf(Step.Start)
        private set

    val email = TextFieldState()

    var activity: Activity? by mutableStateOf(null)
        private set

    var errorMessage: String? by mutableStateOf(null)
        private set

    val canSubmitEmail: Boolean
        get() = EmailValidator.isValid(email.text.toString()) && activity == null

    fun sendCode(): Job? {
        if (activity != null) return null
        val typed = email.text.toString()
        if (!EmailValidator.isValid(typed)) {
            errorMessage = INVALID_EMAIL
            return null
        }
        val normalized = EmailValidator.normalize(typed)
        activity = Activity.Email
        errorMessage = null
        return scope.launch {
            try {
                api.requestEmailCode(normalized)
                step = Step.Code(normalized)
            } catch (error: CapApiException) {
                errorMessage = error.error.description
            } finally {
                activity = null
            }
        }
    }

    fun useDifferentEmail() {
        step = Step.Start
        errorMessage = null
    }

    private companion object {
        const val INVALID_EMAIL = "Enter a valid email address."
    }
}
