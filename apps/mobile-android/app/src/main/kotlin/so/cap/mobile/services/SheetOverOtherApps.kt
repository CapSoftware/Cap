package so.cap.mobile.services

import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import so.cap.mobile.app.AppServices
import so.cap.mobile.app.Appearance
import so.cap.mobile.designsystem.CapTheme

internal fun ComponentActivity.showOverOtherApps(
    services: AppServices,
    content: @Composable () -> Unit,
) {
    enableEdgeToEdge()
    setContent {
        val appearance by services.settings.appearance.collectAsState(initial = Appearance.System)
        val dark =
            when (appearance) {
                Appearance.System -> isSystemInDarkTheme()
                Appearance.Light -> false
                Appearance.Dark -> true
            }
        CapTheme(darkTheme = dark, content = content)
    }
}
