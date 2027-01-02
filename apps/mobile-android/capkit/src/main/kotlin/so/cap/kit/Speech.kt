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
    val aligned: Boolean = false,
) {
    val text: String
        get() = words.joinToString(" ") { it.text }
}

@Serializable
data class SpeechAnalysis(
    val silences: List<EditRange>,
    val transcript: Transcript? = null,
    val speech: List<EditRange> = emptyList(),
    val heardUntil: Double? = null,
) {
    val finished: Boolean
        get() = transcript != null && transcript.aligned && heardUntil == null
}

interface SpeechEngine {
    val id: String
    val model: String

    suspend fun transcribe(audio: FloatArray): List<HeardWord>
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

    fun words(): List<HeardWord> {
        val words = mutableListOf<HeardWord>()
        var bytes = ByteArrayOutputStream()
        var first = 0.0
        var last = 0.0
        var confidence = 1.0
        var segment = -1
        var timed = false
        var heard = 0.0

        fun flush() {
            val word = bytes.toByteArray().decodeToString().trim()
            if (word.any { it.isLetterOrDigit() } && !annotation.matches(word)) {
                words += HeardWord(word, first, maxOf(first, last), confidence)
            }
            bytes = ByteArrayOutputStream()
            confidence = 1.0
            timed = false
        }

        var from = 0
        for (index in 0 until count) {
            val to = layout[index * FIELDS]
            layout[index * FIELDS + 1].takeIf { it >= 0 }?.let { heard = it / MILLIS }
            val tokenSegment = layout[index * FIELDS + 2]
            val piece = text.copyOfRange(from, to)
            from = to
            val opensWord =
                piece.firstOrNull() == SPACE || tokenSegment != segment || opensUnspaced(piece)
            val spoken = piece.decodeToString().any { it.isLetterOrDigit() }
            if (opensWord) flush()
            segment = tokenSegment
            bytes.write(piece)
            if (!spoken) continue
            if (!timed) {
                first = heard
                timed = true
            }
            last = heard
            confidence = minOf(confidence, probabilities[index].toDouble())
        }
        flush()
        return words
    }

    // Chinese, Japanese, Thai and Lao have no spaces, so each token there is a word of its own. A
    // token can hold part of a character, so this reads the first bytes instead of decoding them.
    private fun opensUnspaced(piece: ByteArray): Boolean {
        val lead = (piece.getOrNull(0) ?: return false).toInt() and 0xFF
        val next = (piece.getOrNull(1) ?: 0).toInt() and 0xFF
        return when (lead) {
            0xE0 -> next in 0xB8..0xBB
            0xE3 -> next != 0x80
            in 0xE4..0xE9 -> true
            else -> false
        }
    }

    companion object {
        const val FIELDS = 3
        private val annotation = Regex("""^[\[(].*[\])]\W*$""")
        private const val MILLIS = 1000.0
        private const val SPACE = ' '.code.toByte()
    }
}

object SpeechCleanup {
    private const val SHORTEST_PHRASE = 2

    fun collapseRepeats(words: List<SpokenWord>): List<SpokenWord> {
        val kept = mutableListOf<SpokenWord>()
        var index = 0
        while (index < words.size) {
            val phrase =
                (SHORTEST_PHRASE..(words.size - index) / 2).lastOrNull {
                    repeatsAfterNoDuration(words, index, it)
                }
            if (phrase == null) {
                kept += words[index]
                index++
            } else {
                index += phrase
            }
        }
        return kept
    }

    private fun repeatsAfterNoDuration(words: List<SpokenWord>, from: Int, length: Int) =
        (0 until length).all {
            val first = words[from + it]
            first.end <= first.start && key(first.text) == key(words[from + length + it].text)
        }

    private fun key(text: String) = text.lowercase().filter { it.isLetterOrDigit() }
}

object TranscriptionEstimate {
    fun refine(previous: Double?, measured: Double): Double =
        previous?.let { (it + measured) / 2 } ?: measured

    private const val ENOUGH = 45.0

    /**
     * Null until enough was heard. The first pieces are short and wait for the sound to be read, so
     * they cost several times more per second than the rest.
     */
    fun rate(wallSeconds: Double, audioSeconds: Double): Double? =
        if (audioSeconds >= ENOUGH) wallSeconds / audioSeconds else null

    fun remaining(rate: Double?, audioSeconds: Double, elapsedSeconds: Double): Double? =
        rate?.let {
            maxOf(0.0, audioSeconds * it - elapsedSeconds)
        }
}

object Fillers {
    private val hesitations =
        setOf("um", "umm", "uh", "uhh", "uhm", "erm", "er", "ah", "hmm", "hm", "mm", "mhm", "eh")

    fun isFiller(word: String): Boolean = normalized(word) in hesitations

    fun normalized(word: String): String = word.lowercase().filter { it.isLetter() }
}
