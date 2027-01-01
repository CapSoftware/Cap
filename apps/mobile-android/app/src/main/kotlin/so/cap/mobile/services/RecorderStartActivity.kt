package so.cap.mobile.services

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import androidx.core.net.toUri
import so.cap.kit.DeepLink
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.app.RecorderSurfaceCenter

class RecorderStartActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val requested = (intent.dataString?.let(DeepLink::parse) as? DeepLink.OpenRecorder)?.mode
        val mode = requested?.let(RecorderSurfaceAvailability::supported)
        val token = (application as CapApplication).services.recorderSurfaces.prepareStart(mode)
        startActivity(
            Intent(
                    Intent.ACTION_VIEW,
                    DeepLink.recorderUrl(mode, start = true).toUri(),
                    this,
                    MainActivity::class.java,
                )
                .putExtra(RecorderSurfaceCenter.EXTRA_START_TOKEN, token)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        )
        finish()
    }
}
