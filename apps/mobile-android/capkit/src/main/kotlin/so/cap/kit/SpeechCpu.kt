package so.cap.kit

object SpeechCpu {
    const val LIBRARY = "capspeech"
    const val BASELINE_LIBRARY = "capspeech_armv8"

    private val ARM64_EXTENSIONS = setOf("asimddp", "asimdhp")

    fun features(cpuinfo: String): Set<String> =
        cpuinfo
            .lineSequence()
            .filter { it.substringBefore(':').trim() == "Features" }
            .map { line -> line.substringAfter(':').trim().split(Regex("\\s+")).toSet() }
            .reduceOrNull { all, next -> all intersect next }
            .orEmpty()

    // The small cores are slower than waiting for them is worth: every step of the model ends when
    // its slowest thread does.
    fun threads(speeds: List<Long?>): Int {
        val fastest = speeds.filterNotNull().maxOrNull()
        val useful =
            if (fastest == null) minOf(speeds.size, UNKNOWN_THREADS)
            else speeds.count { it != null && it > fastest * BIG_CORE }
        return useful.coerceIn(1, MOST_THREADS)
    }

    /** Leaves a core for whoever is still reading the sound, when the model would take them all. */
    fun sharing(threads: Int, cores: Int): Int =
        if (threads >= cores) (cores - 1).coerceAtLeast(1) else threads

    private const val BIG_CORE = 0.76
    private const val UNKNOWN_THREADS = 4
    private const val MOST_THREADS = 6

    fun runsWell(features: Set<String>): Boolean = features.containsAll(ARM64_EXTENSIONS)

    fun library(abis: List<String>, features: Set<String>): String? =
        when (abis.firstOrNull()) {
            "arm64-v8a" -> if (features.containsAll(ARM64_EXTENSIONS)) LIBRARY else BASELINE_LIBRARY
            "armeabi-v7a" -> LIBRARY.takeIf { "neon" in features }
            else -> null
        }
}
