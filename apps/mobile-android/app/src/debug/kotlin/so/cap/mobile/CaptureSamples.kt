package so.cap.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.unit.dp
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.record.CaptureMode
import so.cap.mobile.features.record.CaptureModeSwitch
import so.cap.mobile.features.record.RecordButton
import so.cap.mobile.features.record.StudioModePanel
import so.cap.mobile.features.studio.ExportQuality
import so.cap.mobile.features.studio.StudioExportContent

@Composable
fun RecordModeSample(initial: CaptureMode) {
    var mode by remember { mutableStateOf(initial) }
    var camera by remember { mutableStateOf(true) }
    var microphone by remember { mutableStateOf(true) }
    CapTheme(darkTheme = true) {
        Column(
            Modifier.fillMaxSize()
                .background(Color.Black)
                .windowInsetsPadding(WindowInsets.safeDrawing),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Row(
                Modifier.fillMaxWidth().padding(start = 20.dp, end = 20.dp, top = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    Modifier.size(44.dp)
                        .clip(CircleShape)
                        .background(Color.White.copy(alpha = 0.16f)),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        painterResource(R.drawable.ic_close),
                        null,
                        Modifier.size(20.dp),
                        tint = Color.White,
                    )
                }
                Box(Modifier.weight(1f), contentAlignment = Alignment.Center) {
                    CaptureModeSwitch(mode, compact = true, onChoose = { mode = it })
                }
                Spacer(Modifier.size(44.dp))
            }
            Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
                when (mode) {
                    CaptureMode.STUDIO ->
                        StudioModePanel(
                            camera = camera,
                            microphone = microphone,
                            onToggleCamera = { camera = !camera },
                            onToggleMicrophone = { microphone = !microphone },
                            cameraPreview = { SampleCamera(it) },
                        )
                    CaptureMode.INSTANT -> Unit
                }
            }
            Box(Modifier.padding(bottom = 24.dp)) {
                RecordButton(isRecording = false, isBusy = false, enabled = true) {}
            }
        }
    }
}

@Composable
fun StudioExportSample(progress: Float?) {
    CapTheme(darkTheme = true) {
        Box(Modifier.fillMaxSize().background(Color.Black)) {
            StudioEditorSample(so.cap.mobile.features.studio.StudioEditorModel.Tool.BACKGROUND)
            Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.5f)))
            Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.Bottom) {
                StudioExportContent(
                    quality = ExportQuality.FULL_HD,
                    progress = progress,
                    duration = "0:42",
                    onQuality = {},
                    onUpload = {},
                    onShare = {},
                    onSave = {},
                    onCancel = {},
                    modifier =
                        Modifier.clip(RoundedCornerShape(topStart = 28.dp, topEnd = 28.dp))
                            .background(Color(0xFF1C1C1E))
                            .windowInsetsPadding(WindowInsets.navigationBars)
                            .padding(top = 16.dp, bottom = 16.dp),
                )
            }
        }
    }
}
