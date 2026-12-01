package so.cap.mobile.app

import androidx.lifecycle.ViewModel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import so.cap.kit.ApiKeySession
import so.cap.kit.CredentialSnapshot

sealed interface Phase {
    data object SignedOut : Phase

    data class SignedIn(val credentials: CredentialSnapshot) : Phase
}

class AppModel(private val vault: CredentialVault) : ViewModel() {
    private val state = MutableStateFlow(vault.credentials?.let(Phase::SignedIn) ?: Phase.SignedOut)

    val phase: StateFlow<Phase> = state.asStateFlow()

    fun completeSignIn(session: ApiKeySession) {
        val credentials = CredentialSnapshot(session.apiKey, session.userId)
        vault.replace(credentials)
        state.value = Phase.SignedIn(credentials)
    }
}
