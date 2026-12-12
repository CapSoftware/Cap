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

    fun library(abis: List<String>, features: Set<String>): String? =
        when (abis.firstOrNull()) {
            "arm64-v8a" -> if (features.containsAll(ARM64_EXTENSIONS)) LIBRARY else BASELINE_LIBRARY
            "armeabi-v7a" -> LIBRARY.takeIf { "neon" in features }
            else -> null
        }
}
