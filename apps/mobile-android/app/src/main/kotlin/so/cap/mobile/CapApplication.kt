package so.cap.mobile

import android.app.Application
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import so.cap.kit.CapEnvironment
import so.cap.mobile.app.AppServices
import so.cap.mobile.app.CapturePreferences
import so.cap.mobile.app.PlaybackPreferences
import so.cap.mobile.app.SettingsPreferences
import so.cap.mobile.app.SpeechModels
import so.cap.mobile.app.SpeechPreferences
import so.cap.mobile.app.imageDiskCache
import so.cap.mobile.features.cap.NowPlaying
import so.cap.mobile.services.QuietRecording

open class CapApplication : Application() {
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
    val nowPlaying = NowPlaying()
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

    override fun onCreate() {
        super.onCreate()
        quietRecording.follow(CoroutineScope(SupervisorJob() + Dispatchers.Default))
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
