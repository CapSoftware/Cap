package so.cap.mobile.features.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.app.LibraryKey
import so.cap.mobile.app.LibraryScope
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun LibraryEmptyState(key: LibraryKey, modifier: Modifier = Modifier) {
    val folder = key.folderId != null
    val message =
        when {
            folder && key.scope == LibraryScope.Personal -> R.string.library_add_in_folder
            folder -> R.string.library_empty_shared_folder
            key.scope == LibraryScope.Personal -> R.string.library_empty_personal
            else -> R.string.home_empty_space
        }
    Column(
        modifier = modifier.padding(CapTheme.pageMargin),
        verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Icon(
            painterResource(if (folder) CapIcons.Folder else CapIcons.Library),
            contentDescription = null,
            modifier =
                Modifier.size(64.dp)
                    .background(CapTheme.colors.panel, RoundedCornerShape(18.dp))
                    .padding(16.dp),
            tint = CapTheme.colors.link,
        )
        Text(
            text =
                stringResource(
                    if (folder) R.string.home_folder_empty_title else R.string.home_empty_title
                ),
            modifier = Modifier.semantics { heading() },
            color = CapTheme.colors.onCanvas,
            style = CapType.section,
            textAlign = TextAlign.Center,
        )
        Text(
            text = stringResource(message),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.bodyText,
            textAlign = TextAlign.Center,
        )
    }
}
