package so.cap.mobile.features.edit

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.media3.common.util.UnstableApi
import androidx.media3.ui.compose.PlayerSurface
import so.cap.kit.CapFormat
import so.cap.kit.TrimTrack
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.InkButton

enum class EditorOutcome {
    Cancelled,
    Saved,
    Restored,
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun EditorScreen(
    model: EditorModel,
    preview: EditorPreview?,
    onFinished: (EditorOutcome) -> Unit,
) {
    LaunchedEffect(model) { model.load() }
    DisposableEffect(model) { onDispose { model.close() } }
    val cancel = { onFinished(EditorOutcome.Cancelled) }
    BackHandler(onBack = cancel)
    CapTheme(darkTheme = true) {
        Column(Modifier.fillMaxSize().background(Color.Black)) {
            TopAppBar(
                title = { Text(stringResource(R.string.editor_title)) },
                navigationIcon = {
                    TextButton(onClick = cancel) { Text(stringResource(R.string.action_cancel)) }
                },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = Color.Black),
            )
            Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                when (val phase = model.phase) {
                    EditorModel.Phase.Loading -> CircularProgressIndicator(color = Color.White)
                    is EditorModel.Phase.Failed ->
                        EmptyState(
                            icon = R.drawable.ic_warning,
                            title = stringResource(R.string.editor_open_failed),
                            description = phase.message,
                            actions = {
                                InkButton(onClick = { model.load() }) {
                                    Text(stringResource(R.string.home_try_again))
                                }
                            },
                        )
                    EditorModel.Phase.Ready -> EditorContent(model, preview)
                }
            }
        }
    }
}

@androidx.annotation.OptIn(UnstableApi::class)
@Composable
private fun EditorContent(model: EditorModel, preview: EditorPreview?) {
    Column(
        modifier = Modifier.fillMaxSize().padding(bottom = 8.dp),
        verticalArrangement = Arrangement.spacedBy(18.dp),
    ) {
        Box(
            Modifier.weight(1f).fillMaxWidth().clearAndSetSemantics {},
            contentAlignment = Alignment.Center,
        ) {
            if (preview != null) {
                PlayerSurface(
                    player = preview.player,
                    modifier = Modifier.aspectRatio(preview.videoAspect),
                )
            }
        }
        val length = CapFormat.timestamp(model.timeline.outputDuration)
        val label = stringResource(R.string.editor_length_label, length)
        Text(
            text = "${CapFormat.timestamp(model.outputTime)} / $length",
            style = CapType.subheadline.copy(fontFeatureSettings = "tnum"),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.End,
            modifier =
                Modifier.fillMaxWidth().padding(horizontal = CapTheme.spacing).semantics {
                    contentDescription = label
                },
        )
        BoxWithConstraints(
            Modifier.fillMaxWidth().padding(horizontal = CapTheme.spacing).height(41.dp)
        ) {
            FilmStrip(
                filmstrip = preview?.filmstrip,
                track = TrimTrack(model.timeline.sourceDuration, maxWidth.value.toDouble()),
                aspect = preview?.videoAspect ?: (9f / 16f),
                inset = 0.dp,
                modifier = Modifier.fillMaxSize(),
            )
        }
    }
}
