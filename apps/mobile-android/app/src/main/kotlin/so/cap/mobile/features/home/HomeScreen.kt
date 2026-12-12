package so.cap.mobile.features.home

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import so.cap.kit.CapId
import so.cap.kit.Folder
import so.cap.mobile.R
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.InkButton

@Composable
fun HomeScreen(
    session: SessionModel,
    uploads: UploadCenter,
    onOpenFolder: (Folder, LibraryScope) -> Unit,
    onOpenCap: (CapId) -> Unit,
    onAdd: (AddAction) -> Unit,
    onClose: (() -> Unit)? = null,
) {
    val add: (AddAction) -> Unit = { action ->
        if (action == AddAction.NewFolder) session.beginFolder() else onAdd(action)
    }
    session.folderDraft?.let { draft ->
        NewFolderSheet(
            draft = draft,
            onSave = { session.saveFolder() },
            onCancel = session::cancelFolder,
        )
    }
    Surface(
        modifier = Modifier.fillMaxSize().statusBarsPadding(),
        color = MaterialTheme.colorScheme.background,
    ) {
        val libraryKey = session.currentLibraryKey
        val error = session.bootstrapError
        if (libraryKey != null) {
            key(libraryKey) {
                LibraryContent(
                    session = session,
                    uploads = uploads,
                    library = session.library(libraryKey),
                    onOpenFolder = { onOpenFolder(it, libraryKey.scope) },
                    onOpenCap = onOpenCap,
                    onAdd = add,
                    onClose = onClose,
                )
            }
        } else if (error != null) {
            Box(Modifier.fillMaxSize(), Alignment.Center) {
                EmptyState(
                    icon = R.drawable.ic_wifi_off,
                    title = stringResource(R.string.home_bootstrap_failed),
                    description = error.description,
                    actions = {
                        InkButton(onClick = { session.refreshBootstrap() }) {
                            Text(stringResource(R.string.home_try_again))
                        }
                    },
                )
            }
        } else {
            LibrarySkeleton()
        }
    }
}
