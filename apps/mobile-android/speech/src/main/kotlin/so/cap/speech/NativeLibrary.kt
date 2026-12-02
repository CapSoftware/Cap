package so.cap.speech

import java.io.File

internal object NativeLibrary {
    private const val REQUIRED_ARM64 = "asimddp"
    private const val REQUIRED_FP16 = "asimdhp"

    @Volatile
    var failure: Throwable? = null
        private set

    private val loaded: Boolean by lazy {
        if (!supported()) {
            failure = UnsupportedOperationException("The CPU lacks the dot product extension")
            return@lazy false
        }
        try {
            System.loadLibrary("capspeech")
            true
        } catch (error: UnsatisfiedLinkError) {
            failure = error
            false
        }
    }

    fun load(): Boolean = loaded

    private fun supported(): Boolean {
        val abi = android.os.Build.SUPPORTED_ABIS.firstOrNull()
        if (abi != "arm64-v8a") return true
        val features = runCatching {
            File("/proc/cpuinfo").readLines()
        }
            .getOrDefault(emptyList())
            .firstOrNull { it.startsWith("Features") }
            ?.substringAfter(':')
            ?.split(' ')
            .orEmpty()
        return REQUIRED_ARM64 in features && REQUIRED_FP16 in features
    }
}
