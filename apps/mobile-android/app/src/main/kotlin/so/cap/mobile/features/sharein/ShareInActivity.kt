package so.cap.mobile.features.sharein

import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.viewModels
import androidx.core.content.IntentCompat
import so.cap.mobile.CapApplication
import so.cap.mobile.MainActivity
import so.cap.mobile.R
import so.cap.mobile.services.showOverOtherApps

class ShareInActivity : ComponentActivity() {
    private val model: ShareInModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        model.open(sharedUris(intent), sharedFolderId(intent))
        showOverOtherApps((application as CapApplication).services) {
            ShareInSheet(
                model,
                onClose = ::finish,
                onOpenCap = {
                    startActivity(
                        Intent(this, MainActivity::class.java)
                            .setAction(Intent.ACTION_MAIN)
                            .addCategory(Intent.CATEGORY_LAUNCHER)
                            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    )
                },
                onSent = { sent ->
                    val message =
                        when {
                            sent.isWaiting -> getString(R.string.share_in_waiting)
                            sent.count == 1 -> getString(R.string.share_in_done)
                            else ->
                                resources.getQuantityString(
                                    R.plurals.share_in_done_many,
                                    sent.count,
                                    sent.count,
                                )
                        }
                    // Android 13 and later show what was copied, in the same place.
                    if (sent.isWaiting || Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
                        Toast.makeText(applicationContext, message, Toast.LENGTH_SHORT).show()
                    }
                },
            )
        }
    }
}

private fun sharedUris(intent: Intent): List<Uri> {
    val extras =
        if (intent.action == Intent.ACTION_SEND_MULTIPLE) {
            IntentCompat.getParcelableArrayListExtra(
                    intent,
                    Intent.EXTRA_STREAM,
                    Uri::class.java,
                )
                .orEmpty()
        } else {
            listOfNotNull(
                IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)
            )
        }
    if (extras.isNotEmpty()) return extras.distinct()
    val clip = intent.clipData ?: return emptyList()
    return (0 until clip.itemCount).mapNotNull { clip.getItemAt(it).uri }.distinct()
}
