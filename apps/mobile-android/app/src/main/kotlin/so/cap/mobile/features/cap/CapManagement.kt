package so.cap.mobile.features.cap

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Job
import kotlinx.coroutines.async
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import so.cap.kit.CapApi
import so.cap.kit.CapApiException
import so.cap.kit.ContentReportReason
import so.cap.kit.LinkAccess
import so.cap.kit.SafeUrl
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SharingResult
import so.cap.mobile.app.Toast

data class SharingAudience(
    val hasOrganizationRestriction: Boolean,
    val canOpenToAnyone: Boolean,
)

class CapManagement(
    private val model: CapDetailModel,
    private val api: CapApi,
    private val media: OkHttpClient,
    private val session: SessionModel,
    private val scope: CoroutineScope,
) {
    var updatingSharing by mutableStateOf(false)
        private set

    var isSaving by mutableStateOf(false)
        private set

    var isGone by mutableStateOf(false)
        private set

    var savingPassword by mutableStateOf(false)
        private set

    var passwordSaved by mutableStateOf(false)
        private set

    var sharingAudience by mutableStateOf<SharingAudience?>(null)
        private set

    private var sharingAudienceLoad: Job? = null

    fun loadSharingAudience(): Job? {
        if (sharingAudience != null) return null
        sharingAudienceLoad
            ?.takeIf { it.isActive }
            ?.let {
                return it
            }
        val load = scope.launch {
            try {
                val settings = api.organizationSettings()
                val restricted = !settings.allowedEmailDomain.isNullOrBlank()
                sharingAudience =
                    SharingAudience(
                        hasOrganizationRestriction = restricted,
                        canOpenToAnyone = restricted && settings.allowPublicLinkOverride,
                    )
            } catch (_: CapApiException) {}
        }
        sharingAudienceLoad = load
        return load
    }

    fun setPublic(isPublic: Boolean): Job? = updateSharing(isPublic, linkAccess = null)

    fun setLinkAccess(linkAccess: LinkAccess): Job? =
        if (model.detail?.cap?.isPublic == true) updateSharing(isPublic = true, linkAccess)
        else null

    fun setAudience(isPublic: Boolean, linkAccess: LinkAccess? = null): Job? =
        updateSharing(isPublic, linkAccess)

    private fun updateSharing(isPublic: Boolean, linkAccess: LinkAccess?): Job? {
        val cap = model.detail?.cap ?: return null
        if (updatingSharing || (linkAccess != null && !isPublic)) return null
        val saving = session.setPublic(cap, isPublic, linkAccess) ?: return null
        updatingSharing = true
        model.capUpdated { it.copy(isPublic = isPublic, linkAccess = linkAccess ?: it.linkAccess) }
        return scope.launch {
            try {
                when (val result = saving.await()) {
                    is SharingResult.Saved ->
                        model.capUpdated {
                            it.copy(
                                isPublic = result.cap.isPublic,
                                linkAccess = result.cap.linkAccess,
                                linkRestricted = result.cap.linkRestricted,
                            )
                        }
                    is SharingResult.Refused ->
                        model.capUpdated {
                            it.copy(
                                isPublic = result.isPublic,
                                linkAccess = result.linkAccess,
                                linkRestricted = result.linkRestricted,
                            )
                        }
                    is SharingResult.Superseded ->
                        result.isPublic?.let { isPublic ->
                            model.capUpdated { it.copy(isPublic = isPublic) }
                        }
                }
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
                model.capUpdated { it.copy(title = updated.title) }
                session.capChanged(updated.id) { it.copy(title = updated.title) }
                session.toasts.show("Title updated", R.drawable.ic_edit)
            } catch (failure: CapApiException) {
                session.toasts.show(failure.error)
            }
        }
    }

    fun setPassword(password: String?): Deferred<Boolean>? {
        if (model.detail == null || savingPassword) return null
        if (password != null && password.length > MAX_PASSWORD) return null
        savingPassword = true
        return scope.async {
            try {
                val updated = api.updatePassword(model.id, password)
                model.capUpdated { it.copy(isProtected = updated.isProtected) }
                session.capChanged(updated.id) { it.copy(isProtected = updated.isProtected) }
                if (password == null) {
                    session.toasts.show("Password removed", R.drawable.ic_lock_open)
                } else {
                    session.toasts.show("Password set", R.drawable.ic_lock)
                }
                passwordSaved = true
                true
            } catch (failure: CapApiException) {
                session.toasts.show(failure.error)
                false
            } finally {
                savingPassword = false
            }
        }
    }

    fun forgetPasswordSaved() {
        passwordSaved = false
    }

    fun report(reason: ContentReportReason): Job = scope.launch {
        try {
            api.reportCap(model.id, reason)
            session.toasts.show("Thanks. Cap Support will review this.", R.drawable.ic_flag)
        } catch (failure: CapApiException) {
            session.toasts.show(failure.error)
        }
    }

    fun delete(): Deferred<Boolean>? {
        val deleting = session.delete(model.detail?.cap ?: return null) ?: return null
        return scope.async { deleting.await().also { if (it) isGone = true } }
    }

    fun blockOwner(): Deferred<Boolean>? {
        val ownerId = model.detail?.cap?.ownerId ?: return null
        return scope.async {
            try {
                api.blockUser(ownerId)
                session.ownerBlocked(model.id.rawValue)
                session.toasts.show("User blocked", R.drawable.ic_back_hand)
                isGone = true
                true
            } catch (failure: CapApiException) {
                session.toasts.show(failure.error)
                false
            }
        }
    }

    fun saveToDevice(videos: DeviceVideos): Job? {
        if (isSaving) return null
        isSaving = true
        session.toasts.show("Saving to your device…", R.drawable.ic_download, Toast.Style.Info)
        return scope.launch {
            val saved =
                try {
                    val link = api.download(model.id)
                    val url =
                        SafeUrl.web(link.url)
                            ?: SafeUrl.media(link.url, api.environment)
                            ?: throw IOException("Refused the download address")
                    val file = media.downloadVideo(url, link.fileName, videos.scratch)
                    try {
                        videos.add(file, videoDisplayName(link.fileName))
                    } finally {
                        file.delete()
                    }
                    true
                } catch (_: CapApiException) {
                    false
                } catch (_: IOException) {
                    false
                } finally {
                    isSaving = false
                }
            if (saved) {
                session.toasts.show("Saved to your device", R.drawable.ic_check_circle)
            } else {
                session.toasts.show(
                    "The video couldn't be saved. Try again.",
                    R.drawable.ic_warning,
                    Toast.Style.Error,
                )
            }
        }
    }

    internal companion object {
        private const val MAX_TITLE = 255
        const val MAX_PASSWORD = 512
    }
}
