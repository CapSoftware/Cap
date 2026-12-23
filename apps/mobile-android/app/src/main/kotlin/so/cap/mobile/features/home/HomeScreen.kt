package so.cap.mobile.features.home

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.statusBarsPadding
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
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTopBar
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
        modifier = Modifier.fillMaxSize().statusBarsPadding().navigationBarsPadding(),
        color = CapTheme.colors.canvas,
        contentColor = CapTheme.colors.onCanvas,
    ) {
        val libraryKey = session.currentLibraryKey
        if (libraryKey != null) {
            key(session.credentials.userId, libraryKey) {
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
        } else {
            Column {
                LibraryToolbar(title = stringResource(R.string.library_title), onBack = onClose)
                LibraryBootstrap(session)
            }
        }
    }
}

@Composable
internal fun LibraryBootstrap(session: SessionModel) {
    val error = session.bootstrapError
    if (error == null) {
        LibrarySkeleton()
    } else {
        Box(Modifier.fillMaxSize(), Alignment.Center) {
            EmptyState(
                icon = CapIcons.Offline,
                title = stringResource(R.string.home_bootstrap_failed),
                description = error.description,
                actions = {
                    InkButton(onClick = { session.refreshBootstrap() }) {
                        Text(stringResource(R.string.home_try_again))
                    }
                },
            )
        }
    }
}

@Composable
internal fun LibraryToolbar(
    title: String? = null,
    onBack: (() -> Unit)? = null,
    inFolder: Boolean = false,
    backLabel: String =
        stringResource(if (inFolder) R.string.navigate_back else R.string.recorder_close),
    onSearch: (() -> Unit)? = null,
    actions: @Composable () -> Unit = {},
) {
    CapTopBar(
        title = title,
        navigation = {
            if (onBack != null) CapIconButton(CapIcons.Back, backLabel, onBack)
        },
        actions = {
            if (onSearch != null) SearchLibraryButton(inFolder, onSearch)
            actions()
        },
    )
}
