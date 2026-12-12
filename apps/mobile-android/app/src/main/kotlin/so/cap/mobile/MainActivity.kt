package so.cap.mobile

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.core.view.WindowCompat
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.LocalImageLoader

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val services = (application as CapApplication).services
        setContent {
            CompositionLocalProvider(
                LocalImageLoader provides services.images,
                LocalCapEnvironment provides services.environment,
            ) {
                CapTheme { MainShell() }
            }
        }
    }
}

@Composable
internal fun SystemBarIcons(
    darkStatusBar: Boolean = CapTheme.isDark,
    darkNavigationBar: Boolean = CapTheme.isDark,
) {
    val window = LocalActivity.current?.window ?: return
    SideEffect {
        val insets = WindowCompat.getInsetsController(window, window.decorView)
        insets.isAppearanceLightStatusBars = !darkStatusBar
        insets.isAppearanceLightNavigationBars = !darkNavigationBar
    }
}
