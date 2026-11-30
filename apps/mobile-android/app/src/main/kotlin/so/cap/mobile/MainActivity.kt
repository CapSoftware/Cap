package so.cap.mobile

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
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
                CapTheme {
                    Scaffold(
                        topBar = { TopAppBar(title = { Text(stringResource(R.string.app_name)) }) }
                    ) { padding ->
                        Box(Modifier.fillMaxSize().padding(padding))
                    }
                }
            }
        }
    }
}
