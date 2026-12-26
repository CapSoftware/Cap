package so.cap.speech

internal object WhisperNative {
    external fun load(path: String): Long

    external fun free(handle: Long)

    external fun cancel(handle: Long)

    external fun arm(handle: Long)

    external fun progress(handle: Long): Int

    external fun transcribe(handle: Long, samples: FloatArray, threads: Int, prompt: String?): Int

    external fun text(handle: Long): ByteArray?

    external fun layout(handle: Long): IntArray?

    external fun probabilities(handle: Long): FloatArray?

    external fun systemInfo(): String
}
