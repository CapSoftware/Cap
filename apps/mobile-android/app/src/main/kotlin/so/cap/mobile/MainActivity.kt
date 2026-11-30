package so.cap.mobile

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.CompositionLocalProvider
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
