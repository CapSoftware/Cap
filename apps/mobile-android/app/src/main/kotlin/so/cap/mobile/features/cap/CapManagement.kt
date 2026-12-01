package so.cap.mobile.features.cap

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import so.cap.kit.LinkAccess
import so.cap.mobile.app.SessionModel

class CapManagement(
    private val model: CapDetailModel,
    private val session: SessionModel,
    private val scope: CoroutineScope,
) {
    var updatingSharing by mutableStateOf(false)
        private set

    fun setPublic(isPublic: Boolean): Job? = updateSharing(isPublic, linkAccess = null)

    fun setLinkAccess(linkAccess: LinkAccess): Job? =
        updateSharing(isPublic = true, linkAccess = linkAccess)

    private fun updateSharing(isPublic: Boolean, linkAccess: LinkAccess?): Job? {
        val cap = model.detail?.cap ?: return null
        if (updatingSharing || (linkAccess != null && !cap.isPublic)) return null
        val saving = session.setPublic(cap, isPublic, linkAccess) ?: return null
        updatingSharing = true
        model.capUpdated(cap.copy(isPublic = isPublic, linkAccess = linkAccess ?: cap.linkAccess))
        return scope.launch {
            try {
                model.capUpdated(saving.await() ?: cap)
            } finally {
                updatingSharing = false
            }
        }
    }
}
