package so.cap.mobile.features.auth

import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.IOException
import kotlin.time.Duration
import kotlin.time.Duration.Companion.milliseconds
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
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
import so.cap.mobile.app.SignInMemory

class SignInModel(
    private val api: CapApi,
    private val scope: CoroutineScope,
    private val memory: SignInMemory,
    private val now: () -> Long = System::currentTimeMillis,
    pending: Pending? = null,
    draft: Draft? = null,
    private val onProviderPending: (Pending?) -> Unit = {},
    private val onDraft: (Draft?) -> Unit = {},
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

    /** A sign-in left part way through. [sentAt] is null until a code is on its way to [email]. */
    data class Draft(val email: String, val sentAt: Long?)

    private data class SentCode(val email: String, val at: Long)

    private val remembered = memory.remembered

    var step: Step by mutableStateOf(Step.Start)
        private set

    val lastMethod: String? = remembered.method

    val email = TextFieldState(draft?.email ?: remembered.email.orEmpty())
    val code = TextFieldState()

    var activity: Activity? by mutableStateOf(pending?.provider?.let(Activity::Provider))
        private set

    var errorMessage: String? by mutableStateOf(null)
        private set

    var providerCancelled by mutableStateOf(false)
        private set

    var config: AuthConfig by mutableStateOf(remembered.config ?: AuthConfig.FALLBACK)
        private set

    var offline by mutableStateOf(false)
        private set

    /** Each try without a connection, so the screen can answer every one of them. */
    var offlineTries by mutableIntStateOf(0)
        private set

    var resendRemaining: Int by mutableIntStateOf(0)
        private set

    var codeNotice: CodeNotice? by mutableStateOf(null)
        private set

    /** The server accepts one try per code, so a refused or expired code needs a new one. */
    var codeSpent by mutableStateOf(false)
        private set

    var codeSentAt: Long? by mutableStateOf(null)
        private set

    /** This screen is on its way out, so its buttons stay as they are instead of coming back. */
    private var signedIn = false
    private var submittedCode: String? by mutableStateOf(null)
    private var sent: SentCode? = null
    private var codeClock: Job? = null

    private var pendingState: String? = pending?.state

    val canSubmitEmail: Boolean
        get() = EmailValidator.isValid(email.text.toString()) && activity == null

    val canVerify: Boolean
        get() =
            VerificationCode.isComplete(code.text.toString()) &&
                activity == null &&
                !codeSpent &&
                code.text.toString() != submittedCode

    val canResend: Boolean
        get() = step is Step.Code && activity == null && resendRemaining == 0

    init {
        when {
            draft == null -> {}
            draft.sentAt == null -> step = Step.Email
            else -> showCode(SentCode(draft.email, draft.sentAt))
        }
    }

    fun showEmail() {
        if (activity != null) return
        enterEmail()
    }

    fun showSignInOptions() {
        if (activity != null) return
        leaveCode()
        step = Step.Start
        onDraft(null)
    }

    fun useDifferentEmail() {
        if (activity != null) return
        enterEmail()
    }

    private fun enterEmail() {
        leaveCode()
        step = Step.Email
        onDraft(Draft(email.text.toString(), sentAt = null))
    }

    private fun leaveCode() {
        codeClock?.cancel()
        code.clearText()
        providerCancelled = false
        errorMessage = null
        codeNotice = null
        submittedCode = null
        codeSpent = false
        codeSentAt = null
        resendRemaining = 0
    }

    private fun showCode(code: SentCode) {
        leaveCode()
        sent = code
        codeSentAt = code.at
        step = Step.Code(code.email)
        onDraft(Draft(code.email, code.at))
        followCodeAge()
    }

    fun noteOnline(online: Boolean) {
        val returned = offline && online
        offline = !online
        if (!returned) return
        offlineTries = 0
        if (errorMessage == CapApiError.Offline.description) errorMessage = null
        loadConfig()
    }

    /** Time passes without the countdown while the phone sleeps. */
    fun noteResumed() {
        if (step is Step.Code && !codeSpent) followCodeAge()
    }

    fun noteCodeEdited() {
        submittedCode = null
        codeNotice = null
        errorMessage = null
    }

    fun pasteCode(copied: String) {
        if (activity != null || codeSpent) return
        val found = VerificationCode.find(copied)
        noteCodeEdited()
        if (VerificationCode.isComplete(found)) code.setTextAndPlaceCursorAtEnd(found)
        else errorMessage = NO_CODE_COPIED
    }

    fun noteEmailEdited(typed: String) {
        providerCancelled = false
        errorMessage = null
        onDraft(Draft(typed, sentAt = null))
    }

    fun loadConfig(): Job = scope.launch {
        try {
            val loaded = api.authConfig()
            config = loaded
            memory.update { it.copy(config = loaded) }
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
        sent
            ?.takeIf { it.email == normalized && age(it) < RESEND_COOLDOWN }
            ?.let {
                showCode(it)
                return null
            }
        return run(Activity.Email, Context.REQUEST) {
            api.requestEmailCode(normalized)
            showCode(SentCode(normalized, now()))
        }
    }

    fun resend(): Job? {
        val current = step as? Step.Code ?: return null
        if (!canResend) return null
        return run(Activity.Resending, Context.REQUEST) {
            api.requestEmailCode(current.email)
            showCode(SentCode(current.email, now()))
            codeNotice = CodeNotice.Resent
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
                codeNotice = null
                when (error) {
                    CapApiError.Forbidden,
                    CapApiError.BadRequest,
                    CapApiError.NotFound -> spendCode()
                    else -> submittedCode = null
                }
            },
        ) {
            val session = api.verifyEmailCode(current.email, typed)
            try {
                onSession(session)
                signedIn = true
                memory.update { it.copy(method = EMAIL, email = current.email) }
            } catch (_: IOException) {
                spendCode()
                errorMessage = SESSION_NOT_SAVED
            }
        }
    }

    private fun spendCode() {
        codeClock?.cancel()
        codeSpent = true
        sent = null
        resendRemaining = 0
    }

    fun startProvider(provider: String): String? {
        if (activity != null) return null
        providerCancelled = false
        errorMessage = null
        if (offline) {
            offlineTries++
            return null
        }
        val state = AuthCallback.newState()
        activity = Activity.Provider(provider)
        pendingState = state
        onProviderPending(Pending(provider, state))
        return api.sessionRequestUrl(provider, state)
    }

    fun finishProvider(callbackUrl: String, fromAuthTab: Boolean): Job? {
        val provider = activity as? Activity.Provider ?: return null
        val expected = pendingState
        if (!fromAuthTab && (expected == null || AuthCallback.state(callbackUrl) != expected)) {
            activity = null
            pendingState = null
            onProviderPending(null)
            errorMessage = signInName(provider.name) + BROWSER_COULD_NOT_FINISH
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
                signedIn = true
                memory.update { it.copy(method = provider.name, email = null) }
            } catch (_: IOException) {
                errorMessage = SESSION_NOT_SAVED
            } finally {
                if (!signedIn) activity = null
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
                if (offline) offlineTries++ else errorMessage = message(error.error, context)
            } finally {
                if (!signedIn) this@SignInModel.activity = null
            }
        }
    }

    private fun age(code: SentCode): Duration = (now() - code.at).coerceAtLeast(0).milliseconds

    private fun followCodeAge() {
        val code = sent ?: return
        codeClock?.cancel()
        codeClock =
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                while (true) {
                    val left = RESEND_COOLDOWN - age(code)
                    if (!left.isPositive()) break
                    val seconds = ((left.inWholeMilliseconds + 999) / 1000).toInt()
                    resendRemaining = seconds
                    delay(maxOf(left - (seconds - 1).seconds, 1.milliseconds))
                }
                resendRemaining = 0
                while (true) {
                    val left = CODE_LIFETIME - age(code)
                    if (!left.isPositive()) break
                    delay(left)
                }
                if (activity == null) {
                    spendCode()
                    codeNotice = null
                    errorMessage = CODE_EXPIRED
                }
            }
    }

    private fun signInName(provider: String): String =
        when (provider) {
            APPLE -> "Apple sign-in"
            SSO -> "Single sign-on"
            else -> "Google sign-in"
        }

    companion object {
        const val GOOGLE = "google"
        const val APPLE = "apple"
        const val SSO = "workos"
        const val EMAIL = "email"

        private val RESEND_COOLDOWN = 30.seconds
        private val CODE_LIFETIME = 10.minutes
        private const val INVALID_EMAIL = "Enter a valid email address."
        private const val TOO_MANY_ATTEMPTS = "Too many attempts. Wait a few minutes and try again."
        private const val WRONG_CODE =
            "That code didn't match. Each code works once, so send a new one."
        private const val NO_CODE_COPIED =
            "There's no six-digit code in what you copied. Copy it from the email."
        private const val CODE_EXPIRED = "That code has expired. Send a new one."
        private const val NO_CODE_SIGN_IN =
            "This email can't sign in with a code. Try another way to sign in."
        private const val COULD_NOT_START =
            "Your browser didn't open. Check that one is turned on and try again."
        private const val SESSION_NOT_SAVED = "Cap couldn't save your session securely. Try again."
        private const val BROWSER_COULD_NOT_FINISH =
            " couldn't finish in this browser. Try Chrome, or use your email."
    }
}
