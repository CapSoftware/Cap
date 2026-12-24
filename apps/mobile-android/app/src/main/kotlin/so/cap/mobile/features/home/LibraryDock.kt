package so.cap.mobile.features.home

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMenu
import so.cap.mobile.designsystem.CapMenuItem
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capFloatingShadow
import so.cap.mobile.designsystem.clearOfCursor

private enum class DockMode {
    REST,
    SEARCH,
    CHOOSE,
}

@Composable
internal fun LibraryDock(
    words: TextFieldState?,
    hint: String,
    onSearch: (String?) -> Unit,
    selection: LibrarySelection,
    onCopy: () -> Unit,
    onShare: () -> Unit,
    onDelete: () -> Unit,
    modifier: Modifier = Modifier,
    add: (@Composable () -> Unit)? = null,
) {
    val mode =
        when {
            selection.isActive -> DockMode.CHOOSE
            words != null -> DockMode.SEARCH
            else -> DockMode.REST
        }
    Row(
        modifier.widthIn(max = DOCK_WIDTH).fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier.weight(1f)
                .capFloatingShadow(DockShape)
                .background(CapTheme.colors.dock, DockShape)
                .heightIn(min = DOCK_HEIGHT),
            contentAlignment = Alignment.Center,
        ) {
            AnimatedContent(
                targetState = mode,
                contentKey = { it == DockMode.CHOOSE },
                transitionSpec = {
                    (fadeIn(CapMotion.fade()) + scaleIn(CapMotion.snappy(), 0.94f)).togetherWith(
                        fadeOut(CapMotion.fade()) + scaleOut(CapMotion.snappy(), 0.94f)
                    )
                },
            ) { shown ->
                if (shown == DockMode.CHOOSE) {
                    ChooseActions(selection.ids.isNotEmpty(), onCopy, onShare, onDelete)
                } else {
                    SearchField(words, hint, onSearch)
                }
            }
        }
        if (add != null) {
            AnimatedVisibility(
                visible = mode == DockMode.REST,
                enter =
                    expandHorizontally(CapMotion.snappy(), clip = false) +
                        scaleIn(CapMotion.bouncy(), 0.4f) +
                        fadeIn(CapMotion.fade()),
                exit =
                    shrinkHorizontally(CapMotion.snappy(), clip = false) +
                        scaleOut(CapMotion.snappy(), 0.4f) +
                        fadeOut(CapMotion.fade()),
            ) {
                Box(Modifier.padding(start = 10.dp)) { add() }
            }
        }
    }
}

internal val DOCK_HEIGHT = 56.dp
internal val DOCK_WIDTH = 560.dp
private val DockShape = RoundedCornerShape(DOCK_HEIGHT / 2)

private val so.cap.mobile.designsystem.CapColors.dock: Color
    get() = if (isDark) quietFill else canvas

@Composable
private fun SearchField(
    words: TextFieldState?,
    hint: String,
    onSearch: (String?) -> Unit,
) {
    val colors = CapTheme.colors
    val focus = remember { FocusRequester() }
    val focusManager = LocalFocusManager.current
    val searching = words != null
    var opened by remember { mutableStateOf(false) }
    LaunchedEffect(searching) {
        if (!searching) focusManager.clearFocus() else if (opened) focus.requestFocus()
        opened = false
    }
    Row(
        Modifier.fillMaxWidth().heightIn(min = DOCK_HEIGHT),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painterResource(CapIcons.Search),
            contentDescription = null,
            modifier = Modifier.padding(start = 18.dp, end = 10.dp).size(20.dp),
            tint = colors.onCanvasSecondary,
        )
        if (words == null) {
            Text(
                hint,
                Modifier.weight(1f)
                    .clickable(
                        interactionSource = remember { MutableInteractionSource() },
                        indication = null,
                        role = Role.Button,
                    ) {
                        opened = true
                        onSearch("")
                    }
                    .padding(vertical = 17.dp),
                color = colors.onCanvasSecondary,
                style = CapType.bodyText,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        } else {
            BasicTextField(
                state = words,
                modifier =
                    Modifier.weight(1f).focusRequester(focus).semantics {
                        contentDescription = hint
                    },
                textStyle = CapType.bodyText.copy(color = colors.onCanvas),
                lineLimits = TextFieldLineLimits.SingleLine,
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                onKeyboardAction = { focusManager.clearFocus() },
                cursorBrush = SolidColor(colors.focus),
                decorator = { field ->
                    Box(contentAlignment = Alignment.CenterStart) {
                        if (words.text.isEmpty()) {
                            Text(
                                hint,
                                Modifier.clearOfCursor(),
                                color = colors.onCanvasSecondary,
                                style = CapType.bodyText,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                        field()
                    }
                },
            )
            if (words.text.isNotEmpty()) {
                CapIconButton(
                    CapIcons.Close,
                    stringResource(R.string.library_clear_search),
                    onClick = { onSearch("") },
                    modifier = Modifier.padding(end = 4.dp),
                )
            }
        }
    }
}

@Composable
private fun ChooseActions(
    enabled: Boolean,
    onCopy: () -> Unit,
    onShare: () -> Unit,
    onDelete: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 8.dp),
        horizontalArrangement = Arrangement.SpaceEvenly,
    ) {
        ChooseAction(R.string.library_copy_links, CapIcons.Link, enabled, onCopy)
        ChooseAction(R.string.cap_action_share, CapIcons.Share, enabled, onShare)
        ChooseAction(R.string.cap_action_delete, CapIcons.Delete, enabled, onDelete)
    }
}

@Composable
private fun ChooseAction(text: Int, icon: Int, enabled: Boolean, onClick: () -> Unit) {
    val label = stringResource(text)
    val showsText = LocalDensity.current.fontScale <= 1.3f
    Row(
        Modifier.clickable(enabled = enabled, role = Role.Button, onClick = onClick)
            .semantics { if (!showsText) contentDescription = label }
            .graphicsLayer { alpha = if (enabled) 1f else 0.4f }
            .heightIn(min = DOCK_HEIGHT)
            .padding(horizontal = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(
            painterResource(icon),
            contentDescription = null,
            modifier = Modifier.size(20.dp),
            tint = CapTheme.colors.onCanvas,
        )
        if (showsText) {
            Text(
                label,
                color = CapTheme.colors.onCanvas,
                style = CapType.secondary.copy(fontWeight = CapType.control.fontWeight),
                maxLines = 1,
            )
        }
    }
}

@Composable
internal fun AddMenu(showsNewFolder: Boolean, onAction: (AddAction) -> Unit) {
    var open by remember { mutableStateOf(false) }
    val label = stringResource(R.string.add_label)
    Box {
        Box(
            Modifier.capFloatingShadow(CircleShape)
                .background(CapTheme.colors.action, CircleShape)
                .clickable(role = Role.Button) { open = true }
                .semantics { contentDescription = label }
                .size(DOCK_HEIGHT),
            contentAlignment = Alignment.Center,
        ) {
            Icon(
                painterResource(CapIcons.Add),
                contentDescription = null,
                modifier = Modifier.size(24.dp),
                tint = CapTheme.colors.onAction,
            )
        }
        CapMenu(open, onDismiss = { open = false }) {
            AddAction.entries
                .filter { showsNewFolder || it != AddAction.NewFolder }
                .forEach { action ->
                    CapMenuItem(
                        stringResource(action.label),
                        icon = action.icon,
                        onClick = {
                            open = false
                            onAction(action)
                        },
                    )
                }
        }
    }
}
