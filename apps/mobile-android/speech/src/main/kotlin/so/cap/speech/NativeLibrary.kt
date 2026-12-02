package so.cap.speech

import android.os.Build
import java.io.File
import so.cap.kit.SpeechCpu

internal object NativeLibrary {
    @Volatile var baselineOnly = false

    @Volatile
    var failure: Throwable? = null
        private set

    @Volatile
    var name: String? = null
        private set

    private val loaded: Boolean by lazy {
        val features = runCatching {
            SpeechCpu.features(File("/proc/cpuinfo").readText())
        }
            .getOrDefault(emptySet())
            .let { if (baselineOnly) it - "asimddp" else it }
        val library = SpeechCpu.library(Build.SUPPORTED_ABIS.firstOrNull(), features)
        if (library == null) {
            failure = UnsupportedOperationException("On-device speech does not support this CPU")
            return@lazy false
        }
        try {
            System.loadLibrary(library)
            name = library
            true
        } catch (error: UnsatisfiedLinkError) {
            failure = error
            false
        }
    }

    fun load(): Boolean = loaded
}
