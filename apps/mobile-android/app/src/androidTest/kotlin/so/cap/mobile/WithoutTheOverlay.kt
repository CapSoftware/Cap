package so.cap.mobile

import android.os.ParcelFileDescriptor
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking

fun recordWithoutTheOverlay(app: CapApplication) {
    ParcelFileDescriptor.AutoCloseInputStream(
            InstrumentationRegistry.getInstrumentation()
                .uiAutomation
                .executeShellCommand("appops set ${app.packageName} SYSTEM_ALERT_WINDOW deny")
        )
        .use { it.readBytes() }
    app.services.capture.setOverlayDeclined(true)
    runBlocking { app.services.capture.overlayDeclined.first { it } }
}
