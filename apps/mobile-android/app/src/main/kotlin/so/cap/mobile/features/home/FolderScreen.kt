package so.cap.mobile.features.home

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import so.cap.kit.CapId
import so.cap.mobile.app.LibraryKey
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.designsystem.CapTheme

internal class LibraryFolder(val name: String, val onBack: () -> Unit)

@Composable
fun FolderScreen(
    session: SessionModel,
    uploads: UploadCenter,
    folderId: String,
    name: String,
    scope: LibraryScope,
    onBack: () -> Unit,
    onOpenCap: (CapId) -> Unit,
    onAdd: (AddAction) -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxSize().statusBarsPadding().navigationBarsPadding(),
        color = CapTheme.colors.canvas,
        contentColor = CapTheme.colors.onCanvas,
    ) {
        val organizationId = session.organizationId
        if (organizationId == null) {
            Column {
                LibraryToolbar(name, onBack, inFolder = true)
                LibraryBootstrap(session)
            }
        } else {
            val libraryKey = LibraryKey(organizationId, scope, folderId)
            key(session.credentials.userId, libraryKey) {
                LibraryContent(
                    session = session,
                    uploads = uploads,
                    library = session.library(libraryKey),
                    onOpenFolder = {},
                    onOpenCap = onOpenCap,
                    onAdd = onAdd,
                    folder = LibraryFolder(name, onBack),
                )
            }
        }
    }
}
