package so.cap.mobile.features.cap

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.launch
import so.cap.kit.CapApi
import so.cap.kit.CapApiException
import so.cap.kit.ContentReportReason
import so.cap.kit.LinkAccess
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel

class CapManagement(
    private val model: CapDetailModel,
    private val api: CapApi,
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

    fun rename(title: String): Job? {
        val cap = model.detail?.cap ?: return null
        val trimmed = title.trim()
        if (trimmed.isEmpty() || trimmed == cap.title) return null
        return scope.launch {
            try {
                val updated = api.updateTitle(model.id, trimmed.take(MAX_TITLE))
                model.capUpdated(updated)
                session.capChanged(updated)
                session.toasts.show("Title updated", R.drawable.ic_edit)
            } catch (failure: CapApiException) {
                session.toasts.show(failure.error)
            }
        }
    }

    fun setPassword(password: String?): Deferred<Boolean>? {
        if (model.detail == null) return null
        return scope.async {
            try {
                val updated = api.updatePassword(model.id, password)
                model.capUpdated(updated)
                session.capChanged(updated)
                if (password == null) {
                    session.toasts.show("Password removed", R.drawable.ic_lock_open)
                } else {
                    session.toasts.show("Password set", R.drawable.ic_lock)
                }
                true
            } catch (failure: CapApiException) {
                session.toasts.show(failure.error)
                false
            }
        }
    }

    fun report(reason: ContentReportReason): Job = scope.launch {
        try {
            api.reportCap(model.id, reason)
            session.toasts.show("Thanks. Cap Support will review this.", R.drawable.ic_flag)
        } catch (failure: CapApiException) {
            session.toasts.show(failure.error)
        }
    }

    fun blockOwner(): Deferred<Boolean>? {
        val ownerId = model.detail?.cap?.ownerId ?: return null
        return scope.async {
            try {
                api.blockUser(ownerId)
                session.ownerBlocked(model.id.rawValue)
                session.toasts.show("User blocked", R.drawable.ic_back_hand)
                true
            } catch (failure: CapApiException) {
                session.toasts.show(failure.error)
                false
            }
        }
    }

    private companion object {
        const val MAX_TITLE = 255
    }
}
