package so.cap.mobile.app

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import kotlin.time.Duration.Companion.minutes
import kotlin.time.Duration.Companion.seconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import so.cap.kit.ApiKeySession
import so.cap.kit.CapApi
import so.cap.kit.CapApiException
import so.cap.kit.CredentialSnapshot
import so.cap.kit.DeepLink
import so.cap.kit.ShareTarget
import so.cap.mobile.features.auth.SignInModel

sealed interface Phase {
    class SignedOut(val signIn: SignInModel, val notice: String?) : Phase

    data class SignedIn(val credentials: CredentialSnapshot) : Phase
}

class AppModel(
    private val vault: CredentialVault,
    private val api: CapApi,
    private val scope: CoroutineScope,
    unauthorized: Flow<CredentialSnapshot>,
    private val removeLocalData: suspend () -> Unit,
    private val saved: SavedStateHandle,
    private val now: () -> Long = System::currentTimeMillis,
) : ViewModel(scope) {
    private val state =
        MutableStateFlow(
            vault.credentials?.let(Phase::SignedIn)
                ?: signedOut(notice = null, pendingProvider = restoredProvider())
        )

    val phase: StateFlow<Phase> = state.asStateFlow()

    var isSigningOut: Boolean by mutableStateOf(false)
        private set

    var pendingShareLink: ShareTarget? by mutableStateOf(null)

    init {
        scope.launch { unauthorized.collect(::handleUnauthorized) }
    }

    private fun signedOut(notice: String?, pendingProvider: String? = null): Phase =
        Phase.SignedOut(
            SignInModel(
                api,
                scope,
                pendingProvider = pendingProvider,
                onProviderPending = ::rememberProvider,
                onSession = ::completeSignIn,
            ),
            notice,
        )

    private fun restoredProvider(): String? {
        val provider = saved.get<String>(PENDING_PROVIDER)
        val age = saved.get<Long>(PENDING_SINCE)?.let { now() - it }
        if (provider != null && age != null && age in 0..PENDING_LIFETIME.inWholeMilliseconds) {
            return provider
        }
        rememberProvider(null)
        return null
    }

    private fun rememberProvider(provider: String?) {
        if (provider == null) {
            saved.remove<String>(PENDING_PROVIDER)
            saved.remove<Long>(PENDING_SINCE)
            return
        }
        saved[PENDING_PROVIDER] = provider
        saved[PENDING_SINCE] = now()
    }

    private fun handleUnauthorized(snapshot: CredentialSnapshot) {
        if (!vault.clear(ifMatching = snapshot)) return
        finishSignOut(notice = SESSION_EXPIRED)
    }

    private fun finishSignOut(notice: String?) {
        state.value = signedOut(notice)
        scope.launch { removeLocalData() }
    }

    fun signOut(): Job? {
        if (isSigningOut || state.value !is Phase.SignedIn) return null
        isSigningOut = true
        return scope.launch {
            try {
                withTimeoutOrNull(REVOKE_TIMEOUT) {
                    try {
                        api.revokeSession()
                    } catch (_: CapApiException) {}
                }
            } finally {
                vault.clear()
                isSigningOut = false
                finishSignOut(notice = null)
            }
        }
    }

    fun open(url: String): Job? {
        when (val link = DeepLink.parse(url)) {
            is DeepLink.Share -> pendingShareLink = link.target
            is DeepLink.AuthCallback ->
                return (state.value as? Phase.SignedOut)?.signIn?.finishProvider(url)
            DeepLink.StopScreenRecording,
            null -> {}
        }
        return null
    }

    suspend fun completeSignIn(session: ApiKeySession) {
        val credentials = CredentialSnapshot(session.apiKey, session.userId)
        withContext(Dispatchers.IO) { vault.replace(credentials) }
        state.value = Phase.SignedIn(credentials)
    }

    private companion object {
        val REVOKE_TIMEOUT = 4.seconds
        val PENDING_LIFETIME = 10.minutes
        const val PENDING_PROVIDER = "pendingProvider"
        const val PENDING_SINCE = "pendingProviderSince"
        const val SESSION_EXPIRED = "Your session expired. Sign in again."
    }
}
