package so.cap.mobile.features.home

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.kit.CapApiError
import so.cap.mobile.R
import so.cap.mobile.app.LibraryModel
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
internal fun SearchLibraryButton(inFolder: Boolean, onClick: () -> Unit) {
    TextButton(onClick = onClick) {
        Icon(
            painterResource(R.drawable.ic_cap_search),
            contentDescription =
                stringResource(
                    if (inFolder) R.string.library_search_folder else R.string.library_search_list
                ),
            tint = CapTheme.colors.onCanvas,
        )
        if (!inFolder) {
            Spacer(Modifier.width(10.dp))
            Text(
                stringResource(R.string.library_search),
                color = CapTheme.colors.onCanvas,
                style = CapType.control,
            )
        }
    }
}

@Composable
internal fun LibrarySearchBar(
    library: LibraryModel,
    scope: String,
    query: String,
    count: Int,
    compact: Boolean,
    onQuery: (String) -> Unit,
    onClose: () -> Unit,
) {
    val inFolder = library.key.folderId != null
    val focus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    val focusManager = LocalFocusManager.current
    val hint =
        stringResource(
            if (inFolder) R.string.library_search_titles
            else R.string.library_search_titles_and_folders
        )
    LaunchedEffect(query.isEmpty()) {
        if (query.isEmpty()) {
            focus.requestFocus()
            keyboard?.show()
        }
    }
    if (!compact) {
        LibraryToolbar(
            title = stringResource(R.string.library_search),
            onBack = onClose,
            backLabel = stringResource(R.string.library_close_search),
        )
    }
    Row(
        modifier =
            Modifier.fillMaxWidth()
                .padding(
                    start = if (compact) 8.dp else CapTheme.compactMargin,
                    end = CapTheme.compactMargin,
                    top = 6.dp,
                ),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (compact) {
            IconButton(onClick = onClose) {
                Icon(
                    painterResource(R.drawable.ic_arrow_back),
                    contentDescription = stringResource(R.string.library_close_search),
                )
            }
        }
        OutlinedTextField(
            value = query,
            onValueChange = onQuery,
            modifier =
                Modifier.weight(1f).focusRequester(focus).semantics { contentDescription = hint },
            placeholder = { Text(hint, maxLines = 1, overflow = TextOverflow.Ellipsis) },
            leadingIcon =
                if (compact) null
                else {
                    { Icon(painterResource(R.drawable.ic_cap_search), contentDescription = null) }
                },
            trailingIcon =
                if (query.isEmpty()) null
                else {
                    {
                        IconButton(onClick = { onQuery("") }) {
                            Icon(
                                painterResource(R.drawable.ic_cap_close),
                                contentDescription = stringResource(R.string.library_clear_search),
                            )
                        }
                    }
                },
            singleLine = true,
            textStyle = CapType.bodyText,
            keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
            keyboardActions = KeyboardActions(onSearch = { focusManager.clearFocus() }),
            shape = RoundedCornerShape(CapTheme.controlRadius),
            colors =
                OutlinedTextFieldDefaults.colors(
                    focusedContainerColor = CapTheme.colors.panel,
                    unfocusedContainerColor = CapTheme.colors.panel,
                    focusedBorderColor = CapTheme.colors.focus,
                    unfocusedBorderColor = CapTheme.colors.hairline,
                    focusedTextColor = CapTheme.colors.onCanvas,
                    unfocusedTextColor = CapTheme.colors.onCanvas,
                ),
        )
    }
    val partial = library.hasMore || library.refreshError != null || library.refreshing
    val summary =
        stringResource(
            when {
                inFolder && partial -> R.string.library_search_loaded_titles
                inFolder -> R.string.library_search_folder_titles
                partial -> R.string.library_search_loaded_items
                else -> R.string.library_search_list_items
            },
            scope,
        )
    val announceCount =
        query.isNotBlank() && count > 0 && !library.refreshing && !library.isLoadingMore
    val matches = pluralStringResource(R.plurals.library_search_results, count, count)
    Text(
        summary,
        modifier =
            Modifier.padding(
                    horizontal = CapTheme.compactMargin,
                    vertical = if (compact) 6.dp else 14.dp,
                )
                .semantics {
                    if (announceCount) {
                        liveRegion = LiveRegionMode.Polite
                        stateDescription = matches
                    }
                },
        maxLines = 2,
        overflow = TextOverflow.Ellipsis,
        color = CapTheme.colors.onCanvasSecondary,
        style = CapType.secondary,
    )
}

@Composable
internal fun LibrarySearchEmpty(library: LibraryModel, scope: String, compact: Boolean) {
    val error = library.refreshError ?: library.loadMoreError
    val partial = library.hasMore || error != null
    Column(
        modifier =
            Modifier.fillMaxWidth()
                .padding(horizontal = CapTheme.compactMargin)
                .padding(top = if (compact) 8.dp else 56.dp, bottom = 28.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (!compact) {
            Box(
                modifier =
                    Modifier.padding(bottom = 12.dp)
                        .size(64.dp)
                        .background(CapTheme.colors.panel, RoundedCornerShape(18.dp)),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    painterResource(R.drawable.ic_cap_search),
                    contentDescription = null,
                    modifier = Modifier.size(30.dp),
                    tint = CapTheme.colors.link,
                )
            }
        }
        Text(
            stringResource(
                if (partial) R.string.library_search_no_loaded_results
                else R.string.library_search_no_results
            ),
            modifier =
                Modifier.semantics {
                    heading()
                    liveRegion = LiveRegionMode.Polite
                },
            style = CapType.section,
            color = CapTheme.colors.onCanvas,
            textAlign = TextAlign.Center,
        )
        Text(
            text =
                when {
                    error == CapApiError.Offline -> stringResource(R.string.library_search_offline)
                    error != null -> error.description
                    library.hasMore -> stringResource(R.string.library_search_more_titles, scope)
                    library.key.folderId != null ->
                        stringResource(R.string.library_search_other_folder)
                    else -> stringResource(R.string.library_search_other_title)
                },
            style = CapType.bodyText,
            color = CapTheme.colors.onCanvasSecondary,
            textAlign = TextAlign.Center,
        )
    }
}
