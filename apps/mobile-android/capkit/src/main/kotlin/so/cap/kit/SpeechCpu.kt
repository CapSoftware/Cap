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

    fun library(abi: String?, features: Set<String>): String? =
        when (abi) {
            "arm64-v8a" -> if (features.containsAll(ARM64_EXTENSIONS)) LIBRARY else BASELINE_LIBRARY
            "armeabi-v7a" -> LIBRARY.takeIf { "neon" in features }
            "x86_64" -> LIBRARY
            else -> null
        }
}
