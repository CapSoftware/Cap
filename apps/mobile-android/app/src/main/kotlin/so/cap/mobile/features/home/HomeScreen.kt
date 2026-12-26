package so.cap.mobile.features.home

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import okhttp3.OkHttpClient
import so.cap.kit.CapId
import so.cap.kit.Folder
import so.cap.mobile.R
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.designsystem.CapTheme

@Composable
fun HomeScreen(
    session: SessionModel,
    uploads: UploadCenter,
    media: OkHttpClient,
    onOpenFolder: (Folder, LibraryScope) -> Unit,
    onOpenCap: (CapId) -> Unit,
    onAdd: (AddAction) -> Unit,
    phone: LibraryPhone,
    onOpenUnsent: (String) -> Unit,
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
        modifier = Modifier.fillMaxSize(),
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
                    media = media,
                    onOpenFolder = { onOpenFolder(it, libraryKey.scope) },
                    onOpenCap = onOpenCap,
                    onAdd = add,
                    onClose = onClose,
                    onOpenUnsent = onOpenUnsent,
                    phone = phone.takeIf { libraryKey.scope == LibraryScope.Personal },
                )
            }
        } else {
            LibraryBootstrap(
                session,
                title = stringResource(R.string.home_title_personal),
                onBack = onClose,
                backLabel = stringResource(R.string.recorder_close),
            )
        }
    }
}

@Composable
internal fun LibraryBootstrap(
    session: SessionModel,
    title: String,
    onBack: (() -> Unit)?,
    backLabel: String,
) {
    val error = session.bootstrapError
    Column(
        Modifier.fillMaxSize()
            .windowInsetsPadding(
                WindowInsets.safeDrawing.only(WindowInsetsSides.Top + WindowInsetsSides.Horizontal)
            )
    ) {
        LibraryBar(
            title = title,
            onBack = onBack,
            backLabel = backLabel,
            grid = null,
            selection = rememberLibrarySelection(),
            onSelectAll = null,
            actions = {},
        )
        Column(Modifier.padding(horizontal = CapTheme.compactMargin)) {
            LibraryTitle(title)
            if (error == null) {
                LibrarySkeleton()
            } else {
                LibraryMessage(
                    stringResource(R.string.home_bootstrap_failed),
                    error.description,
                    Modifier.padding(top = 72.dp),
                    action =
                        stringResource(R.string.home_try_again) to { session.refreshBootstrap() },
                )
            }
        }
    }
}
