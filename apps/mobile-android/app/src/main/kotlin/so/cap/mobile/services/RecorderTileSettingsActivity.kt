package so.cap.mobile.services

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.features.record.recorderLaunchMode

class RecorderTileSettingsActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val capture = (application as CapApplication).services.capture
        setContent {
            CapTheme {
                Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    val selection by
                        capture.selectionUpdates.collectAsState(
                            initial = so.cap.mobile.app.CaptureSelection(null, null)
                        )
                    ModeChoice(
                        chosen = recorderLaunchMode(selection.mode) ?: RecorderLaunchMode.INSTANT
                    ) { mode ->
                        capture.setMode(mode.name)
                        startActivity(
                            Intent(
                                    Intent.ACTION_VIEW,
                                    DeepLink.recorderUrl(mode, start = false).toUri(),
                                    this,
                                    MainActivity::class.java,
                                )
                                .addFlags(
                                    Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
                                )
                        )
                        finish()
                    }
                }
            }
        }
    }
}

@Composable
private fun ModeChoice(chosen: RecorderLaunchMode, onChoose: (RecorderLaunchMode) -> Unit) {
    Column(Modifier.padding(vertical = 16.dp)) {
        Text(
            stringResource(R.string.widget_choose_mode),
            modifier = Modifier.padding(horizontal = 24.dp, vertical = 12.dp),
            style = MaterialTheme.typography.titleLarge,
        )
        for (mode in RecorderSurfaceAvailability.modes()) {
            Row(
                Modifier.fillMaxWidth()
                    .clickable { onChoose(mode) }
                    .padding(horizontal = 24.dp, vertical = 14.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                RadioButton(selected = mode == chosen, onClick = null)
                Text(
                    stringResource(
                        when (mode) {
                            RecorderLaunchMode.INSTANT -> R.string.surface_mode_instant
                            RecorderLaunchMode.STUDIO -> R.string.surface_mode_studio
                            RecorderLaunchMode.SCREENSHOT -> R.string.surface_mode_screenshot
                        }
                    ),
                    modifier = Modifier.padding(start = 12.dp),
                    style = MaterialTheme.typography.bodyLarge,
                )
            }
        }
    }
}
