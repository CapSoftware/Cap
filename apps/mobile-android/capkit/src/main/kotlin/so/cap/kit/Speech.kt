package so.cap.kit

import java.io.ByteArrayOutputStream
import kotlinx.serialization.Serializable

@Serializable
data class SpokenWord(
    val text: String,
    val start: Double,
    val end: Double,
    val confidence: Double,
    val filler: Boolean = Fillers.isFiller(text),
)

@Serializable
data class Transcript(
    val engine: String,
    val model: String,
    val language: String,
    val words: List<SpokenWord>,
) {
    val text: String
        get() = words.joinToString(" ") { it.text }
}

interface SpeechEngine {
    val id: String
    val model: String

    suspend fun transcribe(audio: FloatArray): Transcript
}

class SpeechTokens(
    val text: ByteArray,
    val layout: IntArray,
    val probabilities: FloatArray,
) {
    val count: Int
        get() = probabilities.size

    init {
        require(layout.size == count * FIELDS) { "Token layout does not match the token count" }
        var previous = 0
        for (index in 0 until count) {
            val end = layout[index * FIELDS]
            require(end in previous..text.size) { "Token text bounds are out of range" }
            previous = end
        }
    }

    fun words(): List<SpokenWord> {
        val words = mutableListOf<SpokenWord>()
        var bytes = ByteArrayOutputStream()
        var start = 0.0
        var end = 0.0
        var confidence = 1.0
        var segment = -1
        var timed = false

        fun flush() {
            val word = bytes.toByteArray().decodeToString().trim()
            if (word.any { it.isLetterOrDigit() } && !annotation.matches(word)) {
                words += SpokenWord(word, start, maxOf(start, end), confidence)
            }
            bytes = ByteArrayOutputStream()
            confidence = 1.0
            timed = false
        }

        var from = 0
        for (index in 0 until count) {
            val to = layout[index * FIELDS]
            val tokenStart = layout[index * FIELDS + 1] / MILLIS
            val tokenEnd = layout[index * FIELDS + 2] / MILLIS
            val tokenSegment = layout[index * FIELDS + 3]
            val piece = text.copyOfRange(from, to)
            from = to
            val opensWord = piece.firstOrNull() == SPACE || tokenSegment != segment
            val spoken = piece.decodeToString().any { it.isLetterOrDigit() }
            if (opensWord && spoken) flush()
            segment = tokenSegment
            bytes.write(piece)
            if (!spoken) continue
            if (!timed) {
                start = tokenStart
                timed = true
            }
            end = tokenEnd
            confidence = minOf(confidence, probabilities[index].toDouble())
        }
        flush()
        return words
    }

    companion object {
        const val FIELDS = 4
        private val annotation = Regex("""^[\[(].*[\])]\W*$""")
        private const val MILLIS = 1000.0
        private const val SPACE = ' '.code.toByte()
    }
}

object Fillers {
    private val hesitations =
        setOf("um", "umm", "uh", "uhh", "uhm", "erm", "er", "ah", "hmm", "hm", "mm", "mhm", "eh")

    fun isFiller(word: String): Boolean = normalized(word) in hesitations

    fun normalized(word: String): String = word.lowercase().filter { it.isLetter() }
}
