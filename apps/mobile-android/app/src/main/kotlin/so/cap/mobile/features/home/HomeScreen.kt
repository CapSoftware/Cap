package so.cap.mobile.features.home

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import so.cap.kit.CapId
import so.cap.kit.Folder
import so.cap.mobile.R
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.UploadCenter
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.InkButton

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun HomeScreen(
    session: SessionModel,
    uploads: UploadCenter,
    onOpenFolder: (Folder, LibraryScope) -> Unit,
    onOpenCap: (CapId) -> Unit,
    onAdd: (AddAction) -> Unit,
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
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column {
            TopAppBar(
                title = {
                    Text(
                        text =
                            when (session.libraryScope) {
                                LibraryScope.Personal ->
                                    stringResource(R.string.home_title_personal)
                                is LibraryScope.Space ->
                                    session.selectedSpace?.name
                                        ?: stringResource(R.string.home_title_space)
                            },
                        modifier = Modifier.semantics { heading() },
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                },
                actions = {
                    AddMenu(showsNewFolder = session.canCreateFolder, onAction = add)
                },
            )
            if (session.showsScopeBar) ScopeBar(session)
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
}
