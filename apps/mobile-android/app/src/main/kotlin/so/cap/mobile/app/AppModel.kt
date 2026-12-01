package so.cap.mobile.app

import androidx.lifecycle.ViewModel
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import so.cap.kit.ApiKeySession
import so.cap.kit.CapApi
import so.cap.kit.CredentialSnapshot
import so.cap.kit.DeepLink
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
) : ViewModel(scope) {
    private val state =
        MutableStateFlow(vault.credentials?.let(Phase::SignedIn) ?: signedOut(notice = null))

    val phase: StateFlow<Phase> = state.asStateFlow()

    init {
        scope.launch { unauthorized.collect(::handleUnauthorized) }
    }

    private fun signedOut(notice: String?): Phase =
        Phase.SignedOut(SignInModel(api, scope, onSession = ::completeSignIn), notice)

    private fun handleUnauthorized(snapshot: CredentialSnapshot) {
        if (!vault.clear(ifMatching = snapshot)) return
        finishSignOut(notice = SESSION_EXPIRED)
    }

    private fun finishSignOut(notice: String?) {
        state.value = signedOut(notice)
        scope.launch { removeLocalData() }
    }

    fun open(url: String) {
        if (DeepLink.parse(url) !is DeepLink.AuthCallback) return
        (state.value as? Phase.SignedOut)?.signIn?.finishProvider(url)
    }

    fun completeSignIn(session: ApiKeySession) {
        val credentials = CredentialSnapshot(session.apiKey, session.userId)
        vault.replace(credentials)
        state.value = Phase.SignedIn(credentials)
    }

    private companion object {
        const val SESSION_EXPIRED = "Your session expired. Sign in again."
    }
}
