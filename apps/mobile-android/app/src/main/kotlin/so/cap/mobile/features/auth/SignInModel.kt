package so.cap.mobile.features.auth

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.IOException
import java.util.Locale
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.seconds
import kotlin.time.TimeSource
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import so.cap.kit.ApiKeySession
import so.cap.kit.AuthCallback
import so.cap.kit.AuthCallbackError
import so.cap.kit.AuthConfig
import so.cap.kit.CapApi
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.EmailValidator
import so.cap.kit.VerificationCode

class SignInModel(
    private val api: CapApi,
    private val scope: CoroutineScope,
    private val timeSource: TimeSource = TimeSource.Monotonic,
    pending: Pending? = null,
    private val onProviderPending: (Pending?) -> Unit = {},
    private val onSession: suspend (ApiKeySession) -> Unit,
) {
    sealed interface Step {
        data object Start : Step

        data object Email : Step

        data class Code(val email: String) : Step
    }

    enum class CodeNotice {
        Resent
    }

    sealed interface Activity {
        data object Email : Activity

        data object Verifying : Activity

        data object Resending : Activity

        data class Provider(val name: String) : Activity
    }

    data class Pending(val provider: String, val state: String)

    var step: Step by mutableStateOf(Step.Start)
        private set

    val email = TextFieldState()
    val code = TextFieldState()

    var activity: Activity? by mutableStateOf(pending?.provider?.let(Activity::Provider))
        private set

    var errorMessage: String? by mutableStateOf(null)
        private set

    var providerCancelled by mutableStateOf(false)
        private set

    var config: AuthConfig by mutableStateOf(AuthConfig.FALLBACK)
        private set

    var resendRemaining: Int by mutableIntStateOf(0)
        private set

    var codeNotice: CodeNotice? by mutableStateOf(null)
        private set

    private var submittedCode: String? by mutableStateOf(null)
    private var cooldown: Job? = null

    private var pendingState: String? = pending?.state

    val canSubmitEmail: Boolean
        get() = EmailValidator.isValid(email.text.toString()) && activity == null

    val canVerify: Boolean
        get() =
            VerificationCode.isComplete(code.text.toString()) &&
                activity == null &&
                code.text.toString() != submittedCode

    val isWrongCodeError: Boolean
        get() = errorMessage == WRONG_CODE

    fun showEmail() {
        if (activity != null) return
        providerCancelled = false
        step = Step.Email
        errorMessage = null
        codeNotice = null
        submittedCode = null
    }

    fun showSignInOptions() {
        if (activity != null) return
        providerCancelled = false
        step = Step.Start
        errorMessage = null
        codeNotice = null
        submittedCode = null
    }

    fun noteCodeEdited() {
        submittedCode = null
        codeNotice = null
        errorMessage = null
    }

    fun noteEmailEdited() {
        providerCancelled = false
        errorMessage = null
    }

    fun loadConfig(): Job = scope.launch {
        try {
            config = api.authConfig()
        } catch (_: CapApiException) {}
    }

    fun sendCode(): Job? {
        if (activity != null) return null
        providerCancelled = false
        val typed = email.text.toString()
        if (!EmailValidator.isValid(typed)) {
            errorMessage = INVALID_EMAIL
            return null
        }
        val normalized = EmailValidator.normalize(typed)
        return run(Activity.Email, Context.REQUEST) {
            api.requestEmailCode(normalized)
            code.clearText()
            submittedCode = null
            codeNotice = null
            startCooldown()
            step = Step.Code(normalized)
        }
    }

    fun resend(): Job? {
        val current = step as? Step.Code ?: return null
        if (activity != null || resendRemaining > 0) return null
        return run(Activity.Resending, Context.REQUEST) {
            api.requestEmailCode(current.email)
            code.clearText()
            submittedCode = null
            codeNotice = CodeNotice.Resent
            startCooldown()
        }
    }

    fun verify(): Job? {
        val current = step as? Step.Code ?: return null
        if (!canVerify) return null
        val typed = code.text.toString()
        submittedCode = typed
        return run(
            Activity.Verifying,
            Context.VERIFY,
            onFailure = { error ->
                if (
                    error != CapApiError.Forbidden &&
                        error != CapApiError.BadRequest &&
                        error != CapApiError.NotFound
                ) {
                    submittedCode = null
                    code.clearText()
                }
                codeNotice = null
                stopCooldown()
            },
        ) {
            val session = api.verifyEmailCode(current.email, typed)
            try {
                onSession(session)
            } catch (_: IOException) {
                stopCooldown()
                errorMessage = SESSION_NOT_SAVED
            }
        }
    }

    fun useDifferentEmail() {
        step = Step.Email
        code.clearText()
        submittedCode = null
        codeNotice = null
        errorMessage = null
    }

    fun startProvider(provider: String): String? {
        if (activity != null) return null
        providerCancelled = false
        val state = AuthCallback.newState()
        activity = Activity.Provider(provider)
        pendingState = state
        onProviderPending(Pending(provider, state))
        errorMessage = null
        return api.sessionRequestUrl(provider, state)
    }

    fun finishProvider(callbackUrl: String, fromAuthTab: Boolean): Job? {
        val provider = activity as? Activity.Provider ?: return null
        val expected = pendingState
        if (!fromAuthTab && (expected == null || AuthCallback.state(callbackUrl) != expected)) {
            activity = null
            pendingState = null
            onProviderPending(null)
            errorMessage =
                provider.name.replaceFirstChar { it.titlecase(Locale.ROOT) } +
                    BROWSER_COULD_NOT_FINISH
            return null
        }
        pendingState = null
        onProviderPending(null)
        val session =
            try {
                AuthCallback.session(callbackUrl)
            } catch (error: AuthCallbackError) {
                activity = null
                errorMessage = error.message
                return null
            }
        activity = Activity.Verifying
        return scope.launch {
            try {
                onSession(session)
            } catch (_: IOException) {
                errorMessage = SESSION_NOT_SAVED
            } finally {
                activity = null
            }
        }
    }

    fun cancelProvider() {
        if (activity !is Activity.Provider) return
        providerCancelled = true
        activity = null
        pendingState = null
        onProviderPending(null)
    }

    fun failProvider() {
        if (activity !is Activity.Provider) return
        activity = null
        pendingState = null
        onProviderPending(null)
        errorMessage = COULD_NOT_START
    }

    private enum class Context {
        REQUEST,
        VERIFY,
    }

    private fun message(error: CapApiError, context: Context): String =
        when (error) {
            CapApiError.RateLimited -> TOO_MANY_ATTEMPTS
            CapApiError.Forbidden -> if (context == Context.VERIFY) WRONG_CODE else NO_CODE_SIGN_IN
            CapApiError.BadRequest -> if (context == Context.VERIFY) WRONG_CODE else INVALID_EMAIL
            CapApiError.NotFound -> if (context == Context.VERIFY) WRONG_CODE else error.description
            else -> error.description
        }

    private fun run(
        activity: Activity,
        context: Context,
        onFailure: (CapApiError) -> Unit = {},
        request: suspend () -> Unit,
    ): Job {
        this.activity = activity
        errorMessage = null
        return scope.launch {
            try {
                request()
            } catch (error: CapApiException) {
                onFailure(error.error)
                errorMessage = message(error.error, context)
            } finally {
                this@SignInModel.activity = null
            }
        }
    }

    private fun startCooldown() {
        cooldown?.cancel()
        val available = timeSource.markNow() + RESEND_COOLDOWN
        cooldown =
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                while (true) {
                    val left = -available.elapsedNow()
                    if (!left.isPositive()) break
                    val seconds = ((left.inWholeMilliseconds + 999) / 1000).toInt()
                    resendRemaining = seconds
                    delay(maxOf(left - (seconds - 1).seconds, 1.milliseconds))
                }
                resendRemaining = 0
            }
    }

    private fun stopCooldown() {
        cooldown?.cancel()
        resendRemaining = 0
    }

    private companion object {
        val RESEND_COOLDOWN = 30.seconds
        const val INVALID_EMAIL = "Enter a valid email address."
        const val TOO_MANY_ATTEMPTS = "Too many attempts. Wait a few minutes and try again."
        const val WRONG_CODE = "That code didn't match. Check the email and enter it again."
        const val NO_CODE_SIGN_IN =
            "This email can't sign in with a code. Try another sign in option."
        const val COULD_NOT_START = "Sign in couldn't start. Check your connection and try again."
        const val SESSION_NOT_SAVED = "Cap couldn't save your session securely. Try again."
        const val BROWSER_COULD_NOT_FINISH =
            " sign-in couldn't finish in this browser. Install or turn on Chrome, " +
                "or sign in with your email."
    }
}
