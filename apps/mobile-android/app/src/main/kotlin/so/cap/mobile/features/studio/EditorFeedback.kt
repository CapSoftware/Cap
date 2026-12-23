package so.cap.mobile.features.studio

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPanelScaffold
import so.cap.mobile.designsystem.CapRadioRow
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTopBar
import so.cap.mobile.designsystem.CapType

internal sealed interface EditorLoad<out T> {
    data object Loading : EditorLoad<Nothing>

    data object Missing : EditorLoad<Nothing>

    data class Ready<T>(val item: T) : EditorLoad<T>
}

@Composable
internal fun EditorOpening(title: String, message: String, missing: Boolean, onClose: () -> Unit) {
    CapTheme(darkTheme = true) {
        CompositionLocalProvider(LocalContentColor provides Color.White) {
            Column(
                Modifier.fillMaxSize()
                    .background(CapTheme.colors.viewer)
                    .windowInsetsPadding(WindowInsets.safeDrawing)
            ) {
                CapTopBar(
                    title = title,
                    navigation = {
                        EditorIcon(
                            CapIcons.Close,
                            stringResource(R.string.studio_close),
                            true,
                            onClose,
                        )
                    },
                )
                Column(
                    Modifier.weight(1f)
                        .fillMaxWidth()
                        .verticalScroll(rememberScrollState())
                        .padding(20.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.Center,
                ) {
                    if (!missing) CircularProgressIndicator(color = CapTheme.colors.link)
                    EditorMessage(message)
                    if (missing) {
                        EditorAction(
                            stringResource(R.string.studio_close),
                            onClose,
                            Modifier.fillMaxWidth(),
                            background = CapTheme.colors.action,
                        )
                    }
                }
            }
        }
    }
}

@Composable
internal fun EditorMessage(title: String, detail: String? = null) {
    Column(
        Modifier.fillMaxWidth().padding(vertical = 14.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(title, style = CapType.panelHeading, color = Color.White, textAlign = TextAlign.Center)
        if (detail != null)
            Text(
                detail,
                style = CapType.bodyText,
                color = CapTheme.colors.onCanvasSecondary,
                textAlign = TextAlign.Center,
            )
    }
}

@Composable
internal fun EditorProgress(fraction: Float, modifier: Modifier = Modifier) {
    val shown = fraction.coerceIn(0f, 1f)
    val color = CapTheme.colors.link
    androidx.compose.foundation.layout.Box(
        modifier
            .fillMaxWidth()
            .padding(vertical = 12.dp)
            .height(6.dp)
            .clip(RoundedCornerShape(50))
            .semantics { progressBarRangeInfo = ProgressBarRangeInfo(shown, 0f..1f) }
            .background(CapTheme.colors.selectedTray)
            .drawBehind { drawRect(color, size = Size(size.width * shown, size.height)) }
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun <T> EditorPicker(
    title: String,
    selected: T,
    options: List<Pair<T, String>>,
    onSelect: (T) -> Unit,
    tag: String,
    modifier: Modifier = Modifier,
) {
    var open by remember { mutableStateOf(false) }
    Row(
        modifier
            .fillMaxWidth()
            .heightIn(min = 52.dp)
            .clip(RoundedCornerShape(12.dp))
            .testTag(tag)
            .clickable(role = Role.Button) { open = true },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(title, Modifier.weight(1f), style = CapType.control, color = Color.White)
        Text(
            options.first { it.first == selected }.second,
            style = CapType.bodyText,
            color = CapTheme.colors.onCanvasSecondary,
        )
        Icon(painterResource(CapIcons.ChevronDown), null, tint = CapTheme.colors.link)
    }
    if (open) {
        ModalBottomSheet(
            onDismissRequest = { open = false },
            containerColor = CapTheme.colors.tray,
            contentColor = Color.White,
        ) {
            CapPanelScaffold(
                title,
                onDone = { open = false },
                modifier =
                    Modifier.fillMaxWidth()
                        .verticalScroll(rememberScrollState())
                        .padding(horizontal = 20.dp),
            ) {
                options.forEach { (value, label) ->
                    CapRadioRow(
                        label,
                        selected == value,
                        onClick = {
                            open = false
                            onSelect(value)
                        },
                    )
                }
            }
        }
    }
}
