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
import so.cap.kit.CapApiError
import so.cap.kit.CapApiException
import so.cap.kit.ContentReportReason
import so.cap.kit.LinkAccess
import so.cap.kit.SafeUrl
import so.cap.kit.SharingAudience
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.SharingResult
import so.cap.mobile.app.Toast
import so.cap.mobile.designsystem.CapIcons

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

    var saveProgress by mutableStateOf<Float?>(null)
        private set

    var isGone by mutableStateOf(false)
        private set

    var savingPassword by mutableStateOf(false)
        private set

    var passwordSaved by mutableStateOf(false)
        private set

    var passwordProblem by mutableStateOf<CapApiError?>(null)
        private set

    /** What the open Share sheet has to say. Once it is closed a toast says it instead. */
    var shareNotes by mutableStateOf<ShareNotes?>(null)
        private set

    var sharingAudience by mutableStateOf<SharingAudience?>(null)
        private set

    var sharingAudienceError by mutableStateOf<CapApiError?>(null)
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
            sharingAudienceError = null
            try {
                sharingAudience = api.sharingAudience(model.id)
            } catch (failure: CapApiException) {
                sharingAudienceError = failure.error
            }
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
        val saving =
            session.setPublic(cap, isPublic, linkAccess, isShown = { shareNotes != null })
                ?: return null
        note { it.copy(sharing = null) }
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
                    is SharingResult.Refused -> {
                        model.capUpdated {
                            it.copy(
                                isPublic = result.isPublic,
                                linkAccess = result.linkAccess,
                                linkRestricted = result.linkRestricted,
                            )
                        }
                        note { it.copy(sharing = result.error) }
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

    fun rename(title: String): Deferred<CapApiError?>? {
        val cap = model.detail?.cap ?: return null
        val trimmed = title.trim()
        if (trimmed.isEmpty() || trimmed == cap.title) return null
        val wanted = trimmed.take(MAX_TITLE)
        model.capUpdated { it.copy(title = wanted) }
        return scope.async {
            try {
                val updated = api.updateTitle(model.id, wanted)
                model.capUpdated { it.copy(title = updated.title) }
                session.capChanged(updated.id) { it.copy(title = updated.title) }
                null
            } catch (failure: CapApiException) {
                model.capUpdated { if (it.title == wanted) it.copy(title = cap.title) else it }
                failure.error
            }
        }
    }

    fun setPassword(password: String?): Deferred<Boolean>? {
        if (model.detail == null || savingPassword) return null
        if (password != null && password.length > MAX_PASSWORD) return null
        val wasProtected = model.detail?.cap?.isProtected == true
        savingPassword = true
        passwordProblem = null
        note { it.copy(password = null) }
        if (password == null) model.capUpdated { it.copy(isProtected = false) }
        return scope.async {
            try {
                val updated = api.updatePassword(model.id, password)
                model.capUpdated { it.copy(isProtected = updated.isProtected) }
                session.capChanged(updated.id) { it.copy(isProtected = updated.isProtected) }
                if (password != null) passwordSaved = true
                else if (shareNotes == null) {
                    session.toasts.show("Password removed", CapIcons.Unlock)
                }
                true
            } catch (failure: CapApiException) {
                model.capUpdated { it.copy(isProtected = wasProtected) }
                when {
                    password != null -> passwordProblem = failure.error
                    shareNotes != null -> note { it.copy(password = failure.error) }
                    else -> session.toasts.show(failure.error)
                }
                false
            } finally {
                savingPassword = false
            }
        }
    }

    fun forgetPasswordOutcome() {
        passwordSaved = false
        passwordProblem = null
    }

    fun shareOpened() {
        shareNotes = ShareNotes()
    }

    fun shareClosed() {
        shareNotes = null
    }

    private fun note(change: (ShareNotes) -> ShareNotes) {
        shareNotes = shareNotes?.let(change)
    }

    fun report(reason: ContentReportReason): Deferred<CapApiError?> = scope.async {
        try {
            api.reportCap(model.id, reason)
            null
        } catch (failure: CapApiException) {
            failure.error
        }
    }

    fun blockOwner(): Deferred<CapApiError?>? {
        val ownerId = model.detail?.cap?.ownerId ?: return null
        return scope.async {
            try {
                api.blockUser(ownerId)
                session.ownerBlocked(model.id.rawValue)
                session.toasts.show("User blocked", CapIcons.Block)
                isGone = true
                null
            } catch (failure: CapApiException) {
                failure.error
            }
        }
    }

    fun saveToDevice(videos: DeviceVideos): Job? {
        if (isSaving) return null
        isSaving = true
        saveProgress = null
        note { it.copy(save = null, isSaved = false) }
        return scope.launch {
            val saved =
                try {
                    val link = api.download(model.id)
                    val url =
                        SafeUrl.web(link.url)
                            ?: SafeUrl.media(link.url, api.environment)
                            ?: throw IOException("Refused the download address")
                    val file =
                        media.downloadVideo(url, link.fileName, videos.scratch) {
                            saveProgress = it
                        }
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
            if (saved) saved(videos.savedMessage)
            else notSaved("The video couldn't be saved. Try again.")
        }
    }

    fun saveToDevice(pictures: DevicePictures): Job? {
        val cap = model.detail?.cap ?: return null
        if (isSaving) return null
        isSaving = true
        saveProgress = null
        note { it.copy(save = null, isSaved = false) }
        return scope.launch {
            try {
                val url =
                    SafeUrl.media(cap.thumbnailUrl, api.environment)
                        ?: throw IOException("The Cap has no picture")
                pictures.add(cap, url)
                saved(pictures.savedMessage)
            } catch (_: IOException) {
                notSaved("The picture couldn't be saved. Try again.")
            } finally {
                isSaving = false
            }
        }
    }

    private fun saved(message: String) {
        if (shareNotes != null) note { it.copy(isSaved = true) }
        else session.toasts.show(message, CapIcons.CheckCircle)
    }

    private fun notSaved(message: String) {
        if (shareNotes != null) note { it.copy(save = message) }
        else session.toasts.show(message, CapIcons.Warning, Toast.Style.Error)
    }

    data class ShareNotes(
        val sharing: CapApiError? = null,
        val password: CapApiError? = null,
        val save: String? = null,
        val isSaved: Boolean = false,
    )

    internal companion object {
        private const val MAX_TITLE = 255
        const val MAX_PASSWORD = 512
    }
}
