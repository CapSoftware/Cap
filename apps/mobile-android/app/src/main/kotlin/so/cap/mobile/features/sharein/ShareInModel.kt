package so.cap.mobile.features.sharein

import android.app.Application
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentResolver
import android.graphics.Bitmap
import android.media.MediaMetadataRetriever
import android.net.Uri
import android.util.Size
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.Bootstrap
import so.cap.kit.CapApiException
import so.cap.kit.CapFormat
import so.cap.kit.Folder
import so.cap.kit.SharedName
import so.cap.mobile.CapApplication
import so.cap.mobile.R
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.UploadJob
import so.cap.mobile.app.UploadOwner
import so.cap.mobile.app.UploadPhase
import so.cap.mobile.app.UploadPreparationException
import so.cap.mobile.app.displayName
import so.cap.mobile.app.pickedType
import so.cap.mobile.app.readPicked

class SharedItem(
    val uri: Uri,
    val isVideo: Boolean,
    val name: String,
    val picture: Bitmap?,
    val duration: String?,
)

sealed interface ShareInStatus {
    data object Opening : ShareInStatus

    data object Ready : ShareInStatus

    data object SignedOut : ShareInStatus

    data object Unreadable : ShareInStatus

    data object Sending : ShareInStatus

    class Sent(val count: Int) : ShareInStatus
}

internal fun acceptsShared(scheme: String?, authority: String?, packageName: String): Boolean =
    scheme == ContentResolver.SCHEME_CONTENT &&
        authority != null &&
        authority.substringAfterLast('@').let {
            it != packageName && !it.startsWith("$packageName.")
        }

class ShareInModel(application: Application) : AndroidViewModel(application) {
    private val services = (application as CapApplication).services
    private var owner: UploadOwner? = null
    private val links = linkedMapOf<Uri, String>()
    private var closed = false

    val name = TextFieldState()
    var items: List<SharedItem> by mutableStateOf(emptyList())
        private set

    var folders: List<Folder> by mutableStateOf(emptyList())
        private set

    var folder: Folder? by mutableStateOf(null)
    var status: ShareInStatus by mutableStateOf(ShareInStatus.Opening)
        private set

    var error: String? by mutableStateOf(null)
        private set

    fun open(uris: List<Uri>, folderId: String?) {
        if (status != ShareInStatus.Opening) return
        val credentials = services.vault.credentials
        if (credentials == null) {
            status = ShareInStatus.SignedOut
            return
        }
        viewModelScope.launch {
            val accepted = uris.filter {
                acceptsShared(it.scheme, it.authority, getApplication<Application>().packageName)
            }
            items = withContext(Dispatchers.IO) { accepted.take(MOST_ITEMS).mapNotNull(::read) }
            if (items.isEmpty()) {
                status = ShareInStatus.Unreadable
                return@launch
            }
            name.setTextAndPlaceCursorAtEnd(items.first().name)
            status = ShareInStatus.Ready
            val bootstrap =
                services.cache.read(
                    Bootstrap.serializer(),
                    credentials.userId,
                    SessionModel.BOOTSTRAP_KEY,
                ) ?: fetchBootstrap()
            folders = bootstrap?.rootFolders.orEmpty()
            folder = folders.firstOrNull { it.id == folderId }
            owner =
                UploadOwner(
                    credentials.userId,
                    bootstrap?.let { it.activeOrganizationId ?: it.user.activeOrganizationId },
                )
        }
    }

    fun send() {
        if (status != ShareInStatus.Ready) return
        val credentials = services.vault.credentials
        if (credentials == null) {
            status = ShareInStatus.SignedOut
            return
        }
        error = null
        status = ShareInStatus.Sending
        val owner = owner ?: UploadOwner(credentials.userId, null)
        viewModelScope.launch {
            for (item in items.filterNot { it.uri in links }) {
                val title = name.text.toString().trim().takeIf { items.size == 1 }
                val job =
                    services.uploadCenter.share(
                        item.uri,
                        title?.ifEmpty { null } ?: item.name,
                        item.isVideo,
                        owner,
                        folder?.id,
                    ) {
                        linked(item.uri, it)
                    }
                val failure = handedOver(job)
                if (failure != null) {
                    services.uploadCenter.dismiss(job)
                    error = failure
                    status = ShareInStatus.Ready
                    if (links.isNotEmpty()) copyLinks()
                    return@launch
                }
            }
            folder?.let { rememberShareTarget(getApplication(), it) }
            status = ShareInStatus.Sent(items.size)
        }
    }

    private suspend fun handedOver(job: UploadJob): String? {
        val phase = snapshotFlow { job.phase }.first { it != UploadPhase.Preparing }
        return (phase as? UploadPhase.Failed)?.message
    }

    private fun linked(uri: Uri, link: String) {
        links[uri] = link
        if (closed || links.size == items.size) copyLinks()
    }

    // A sheet swiped away while it sends has still promised the links of what went.
    override fun onCleared() {
        closed = true
        if (status == ShareInStatus.Sending && links.isNotEmpty()) copyLinks()
    }

    private fun copyLinks() {
        val application = getApplication<Application>()
        application
            .getSystemService(ClipboardManager::class.java)
            .setPrimaryClip(
                ClipData.newPlainText(
                    application.getString(R.string.cap_link_clip_label),
                    links.values.joinToString("\n"),
                )
            )
    }

    private suspend fun fetchBootstrap(): Bootstrap? =
        try {
            services.api.bootstrap()
        } catch (_: CapApiException) {
            null
        }

    private fun read(uri: Uri): SharedItem? {
        val application = getApplication<Application>()
        val resolver = application.contentResolver
        return try {
            readPicked {
                val type = pickedType(resolver, uri)
                val video = type.startsWith("video/")
                if (!video && !type.startsWith("image/")) return@readPicked null
                SharedItem(
                    uri,
                    video,
                    SharedName.readable(displayName(resolver, uri))
                        ?: application.getString(
                            if (video) R.string.share_in_video else R.string.share_in_photo
                        ),
                    picture(resolver, uri),
                    if (video) duration(uri) else null,
                )
            }
        } catch (_: UploadPreparationException) {
            null
        }
    }

    private fun picture(resolver: ContentResolver, uri: Uri): Bitmap? =
        try {
            resolver.loadThumbnail(uri, Size(PICTURE, PICTURE), null)
        } catch (_: IOException) {
            withRetriever(uri) { it.frameAtTime }
        } catch (_: UnsupportedOperationException) {
            withRetriever(uri) { it.frameAtTime }
        }

    private fun duration(uri: Uri): String? =
        withRetriever(uri) {
            it.extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION)?.toLongOrNull()?.let {
                millis ->
                CapFormat.duration(millis / 1000.0)
            }
        }

    private fun <T> withRetriever(uri: Uri, read: (MediaMetadataRetriever) -> T?): T? {
        val retriever = MediaMetadataRetriever()
        return try {
            retriever.setDataSource(getApplication(), uri)
            read(retriever)
        } catch (_: RuntimeException) {
            null
        } finally {
            retriever.release()
        }
    }

    private companion object {
        const val MOST_ITEMS = 10
        const val PICTURE = 960
    }
}
