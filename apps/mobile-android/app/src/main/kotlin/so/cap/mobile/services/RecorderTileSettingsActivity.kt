package so.cap.mobile.services

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.annotation.StringRes
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import so.cap.kit.DeepLink
import so.cap.kit.RecorderLaunchMode
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.SystemBarIcons
import so.cap.mobile.app.Appearance
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapPrimaryButton
import so.cap.mobile.designsystem.CapRadioRow
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapTopBar
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.features.record.recorderLaunchMode

class RecorderTileSettingsActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val services = (application as CapApplication).services
        setContent {
            val appearance by
                services.settings.appearance.collectAsState(initial = Appearance.System)
            val dark =
                when (appearance) {
                    Appearance.System -> isSystemInDarkTheme()
                    Appearance.Light -> false
                    Appearance.Dark -> true
                }
            CapTheme(darkTheme = dark) {
                SystemBarIcons()
                val selection by services.capture.selectionUpdates.collectAsState(initial = null)
                Surface(Modifier.fillMaxSize(), color = CapTheme.colors.canvas) {
                    ModeChoice(
                        current = recorderLaunchMode(selection?.mode),
                        onBack = ::finish,
                    ) { mode ->
                        services.capture.setMode(mode.name)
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
internal fun ModeChoice(
    current: RecorderLaunchMode?,
    onBack: () -> Unit,
    onChoose: (RecorderLaunchMode) -> Unit,
) {
    var pending by rememberSaveable { mutableStateOf<RecorderLaunchMode?>(null) }
    val selected = RecorderSurfaceAvailability.supported(pending ?: current)
    Box(Modifier.safeDrawingPadding(), contentAlignment = Alignment.TopCenter) {
        Column(Modifier.widthIn(max = 560.dp).fillMaxSize()) {
            Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
                CapTopBar(
                    title = stringResource(R.string.tile_settings_title),
                    navigation = {
                        CapIconButton(
                            CapIcons.Back,
                            stringResource(R.string.navigate_back),
                            onBack,
                        )
                    },
                )
                Column(Modifier.padding(horizontal = CapTheme.compactMargin)) {
                    Text(
                        stringResource(R.string.tile_settings_recorder),
                        modifier = Modifier.padding(top = 16.dp).semantics { heading() },
                        style = CapType.opening,
                    )
                    Text(
                        stringResource(R.string.tile_settings_description),
                        modifier = Modifier.padding(top = 10.dp, bottom = 14.dp),
                        style = CapType.bodyText,
                        color = CapTheme.colors.onCanvasSecondary,
                    )
                    Column(Modifier.selectableGroup()) {
                        for (mode in RecorderSurfaceAvailability.modes()) {
                            CapRadioRow(
                                title = stringResource(mode.title),
                                subtitle =
                                    stringResource(
                                        when (mode) {
                                            RecorderLaunchMode.INSTANT ->
                                                R.string.tile_settings_instant
                                            RecorderLaunchMode.STUDIO ->
                                                R.string.tile_settings_studio
                                            RecorderLaunchMode.SCREENSHOT ->
                                                R.string.tile_settings_screenshot
                                        }
                                    ),
                                selected = selected == mode,
                                onClick = { pending = mode },
                            )
                        }
                    }
                }
            }
            CapPrimaryButton(
                text = stringResource(R.string.cap_done),
                onClick = { if (pending == null) onBack() else onChoose(selected) },
                modifier =
                    Modifier.fillMaxWidth()
                        .padding(horizontal = CapTheme.compactMargin, vertical = 16.dp),
            )
        }
    }
}

@get:StringRes
internal val RecorderLaunchMode.title: Int
    get() =
        when (this) {
            RecorderLaunchMode.INSTANT -> R.string.surface_mode_instant
            RecorderLaunchMode.STUDIO -> R.string.surface_mode_studio
            RecorderLaunchMode.SCREENSHOT -> R.string.surface_mode_screenshot
        }
