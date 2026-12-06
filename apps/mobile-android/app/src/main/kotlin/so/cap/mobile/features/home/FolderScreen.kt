package so.cap.mobile.features.home

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import so.cap.kit.CapId
import so.cap.mobile.R
import so.cap.mobile.app.LibraryKey
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.app.SessionModel
import so.cap.mobile.app.UploadCenter

@OptIn(ExperimentalMaterial3Api::class)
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
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column {
            TopAppBar(
                title = {
                    Text(
                        text = name,
                        modifier = Modifier.semantics { heading() },
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                },
                navigationIcon = {
                    IconButton(onClick = onBack) {
                        Icon(
                            painterResource(R.drawable.ic_arrow_back),
                            contentDescription = stringResource(R.string.navigate_back),
                        )
                    }
                },
                actions = {
                    if (scope == LibraryScope.Personal) {
                        AddMenu(showsNewFolder = false, onAction = onAdd)
                    }
                },
            )
            val organizationId = session.organizationId
            if (organizationId != null) {
                LibraryContent(
                    session = session,
                    uploads = uploads,
                    library = session.library(LibraryKey(organizationId, scope, folderId)),
                    onOpenFolder = {},
                    onOpenCap = onOpenCap,
                    onAdd = onAdd,
                    showsLibraryChrome = false,
                )
            }
        }
    }
}
