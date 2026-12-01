package so.cap.mobile.app

import androidx.lifecycle.ViewModel
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import so.cap.kit.ApiKeySession
import so.cap.kit.CapApi
import so.cap.kit.CredentialSnapshot
import so.cap.kit.DeepLink
import so.cap.mobile.features.auth.SignInModel

sealed interface Phase {
    class SignedOut(val signIn: SignInModel) : Phase

    data class SignedIn(val credentials: CredentialSnapshot) : Phase
}

class AppModel(
    private val vault: CredentialVault,
    private val api: CapApi,
    private val scope: CoroutineScope,
) : ViewModel(scope) {
    private val state = MutableStateFlow(vault.credentials?.let(Phase::SignedIn) ?: signedOut())

    val phase: StateFlow<Phase> = state.asStateFlow()

    private fun signedOut(): Phase =
        Phase.SignedOut(SignInModel(api, scope, onSession = ::completeSignIn))

    fun open(url: String) {
        if (DeepLink.parse(url) !is DeepLink.AuthCallback) return
        (state.value as? Phase.SignedOut)?.signIn?.finishProvider(url)
    }

    fun completeSignIn(session: ApiKeySession) {
        val credentials = CredentialSnapshot(session.apiKey, session.userId)
        vault.replace(credentials)
        state.value = Phase.SignedIn(credentials)
    }
}
