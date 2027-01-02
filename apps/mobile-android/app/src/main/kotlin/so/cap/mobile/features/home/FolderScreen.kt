package so.cap.mobile.features.home

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import okhttp3.OkHttpClient
import so.cap.kit.CapId
import so.cap.mobile.R
import so.cap.mobile.app.LibraryKey
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.designsystem.CapTheme

internal class LibraryFolder(val id: String, val name: String, val onBack: () -> Unit)

@Composable
fun FolderScreen(
    session: SessionModel,
    uploads: UploadCenter,
    media: OkHttpClient,
    folderId: String,
    name: String,
    scope: LibraryScope,
    onBack: () -> Unit,
    onOpenCap: (CapId) -> Unit,
    onAdd: (AddAction) -> Unit,
    onOpenUnsent: (String) -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxSize(),
        color = CapTheme.colors.canvas,
        contentColor = CapTheme.colors.onCanvas,
    ) {
        val organizationId = session.organizationId
        if (organizationId == null) {
            LibraryBootstrap(session, name, onBack, stringResource(R.string.navigate_back))
        } else {
            val libraryKey = LibraryKey(organizationId, scope, folderId)
            key(session.credentials.userId, libraryKey) {
                LibraryContent(
                    session = session,
                    uploads = uploads,
                    library = session.library(libraryKey),
                    media = media,
                    onOpenFolder = {},
                    onOpenCap = onOpenCap,
                    onAdd = onAdd,
                    onOpenUnsent = onOpenUnsent,
                    folder = LibraryFolder(folderId, name, onBack),
                )
            }
        }
    }
}
