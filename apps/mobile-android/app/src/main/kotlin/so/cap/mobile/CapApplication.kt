package so.cap.mobile

import android.app.Application
import androidx.work.Configuration
import kotlin.concurrent.thread
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import so.cap.kit.CapEnvironment
import so.cap.mobile.app.AppServices
import so.cap.mobile.app.CapWindow
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.app.Connectivity
import so.cap.mobile.app.PlaybackPreferences
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.app.SpeechPreferences
import so.cap.mobile.app.imageDiskCache
import so.cap.mobile.designsystem.prepareType
import so.cap.mobile.features.cap.NowPlaying
import so.cap.mobile.services.QuietRecording

open class CapApplication : Application(), Configuration.Provider {
    private val imageCache by lazy { imageDiskCache(this) }
    private val playback by lazy {
        PlaybackPreferences(filesDir.resolve("datastore/playback.preferences_pb"))
    }
    private val capture by lazy {
        CapturePreferences(filesDir.resolve("datastore/capture.preferences_pb"))
    }
    private val speech by lazy {
        SpeechModels(this, SpeechPreferences(filesDir.resolve("datastore/speech.preferences_pb")))
    }
    private val settings by lazy {
        SettingsPreferences(filesDir.resolve("datastore/settings.preferences_pb"))
    }
    val quietRecording by lazy { QuietRecording(this, settings) }
    val connectivity by lazy { Connectivity(this) }
    val nowPlaying = NowPlaying()
    val window = CapWindow()
    open val overlayFoldMillis: Long? = 3_000L
    private var provider = lazy {
        AppServices(
            this,
            startEnvironment(),
            imageCache,
            playback,
            capture,
            speech,
            settings,
        )
    }

    // Work that waits for a network can use up every listener Android 10 gives Cap, so Cap has to
    // have its own before WorkManager starts.
    override val workManagerConfiguration: Configuration
        get() {
            connectivity
            return Configuration.Builder().build()
        }

    // The activity needs the saved session, settings and mode before it can draw anything. Reading
    // them starts here, alongside the platform's own work to launch it.
    override fun onCreate() {
        super.onCreate()
        registerActivityLifecycleCallbacks(window)
        thread(name = "preferences") {
            settings
            capture
            quietRecording.follow(CoroutineScope(SupervisorJob() + Dispatchers.Default))
        }
        thread(name = "services") {
            connectivity
            services.prepare()
        }
        thread(name = "type") { prepareType(this) }
    }

    val services: AppServices
        get() = provider.value

    protected open fun startEnvironment(): CapEnvironment = CapEnvironment.PRODUCTION

    protected fun pointAt(environment: CapEnvironment) {
        if (provider.isInitialized() && services.environment == environment) return
        provider = lazy {
            AppServices(this, environment, imageCache, playback, capture, speech, settings)
        }
    }
}
