package so.cap.mobile.features.studio

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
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
