package so.cap.kit

import kotlin.math.ceil

data class TranscriptCue(val id: Int, val start: Double, val end: Double, val text: String) {
    fun caption(time: Double, maxCharacters: Int = 64): String {
        val phrases = phrases(text, maxCharacters)
        if (phrases.size <= 1 || end <= start) return phrases.firstOrNull() ?: text
        val total = phrases.sumOf { it.length }
        val spoken = (time - start) / (end - start) * total
        var reached = 0.0
        for (phrase in phrases) {
            reached += phrase.length
            if (spoken < reached) return phrase
        }
        return phrases.last()
    }

    companion object {
        fun phrases(text: String, maxCharacters: Int): List<String> {
            val words = text.split(whitespace).filter { it.isNotEmpty() }
            if (words.isEmpty()) return emptyList()
            val length = words.joinToString(" ").length
            if (length <= maxCharacters) return listOf(words.joinToString(" "))
            val count = ceil(length.toDouble() / maxCharacters).toInt()
            val target = length.toDouble() / count
            val phrases = mutableListOf<String>()
            val current = mutableListOf<String>()
            var currentLength = 0
            for (word in words) {
                val added = if (currentLength == 0) word.length else currentLength + 1 + word.length
                val breaks =
                    currentLength > 0 &&
                        (added > maxCharacters ||
                            (added > target &&
                                phrases.size < count - 1 &&
                                currentLength >= target * 0.6))
                if (breaks) {
                    phrases += current.joinToString(" ")
                    current.clear()
                    current += word
                    currentLength = word.length
                } else {
                    current += word
                    currentLength = added
                }
            }
            if (current.isNotEmpty()) phrases += current.joinToString(" ")
            return phrases
        }

        fun active(cues: List<TranscriptCue>, time: Double): TranscriptCue? {
            var low = 0
            var high = cues.size - 1
            var match: Int? = null
            while (low <= high) {
                val mid = (low + high) / 2
                if (cues[mid].start <= time) {
                    match = mid
                    low = mid + 1
                } else {
                    high = mid - 1
                }
            }
            return match?.let(cues::get)?.takeIf { time < it.end }
        }

        private val whitespace = Regex("[\\s\\p{Z}]+")
    }
}

object WebVtt {
    private val markup = Regex("<[^>]+>")

    fun parse(source: String): List<TranscriptCue> {
        val normalized = source.replace("\r\n", "\n").replace("\r", "\n")
        val cues = mutableListOf<TranscriptCue>()
        for (block in normalized.split("\n\n")) {
            val lines = block.split("\n").filter { it.isNotEmpty() }
            val timing = lines.indexOfFirst { "-->" in it }
            if (timing < 0) continue
            val parts = lines[timing].split("-->")
            if (parts.size != 2) continue
            val start = parseTime(parts[0]) ?: continue
            val end =
                parseTime(parts[1].split(" ").firstOrNull { it.isNotEmpty() }.orEmpty()) ?: continue
            val text = lines.drop(timing + 1).joinToString(" ").replace(markup, "").trim()
            if (text.isEmpty()) continue
            cues += TranscriptCue(cues.size, start, end, text)
        }
        return cues
    }

    internal fun parseTime(raw: String): Double? {
        val pieces = raw.trim(' ', '\t').split(":")
        if (pieces.size !in 2..3) return null
        var seconds = 0.0
        for (piece in pieces.dropLast(1)) {
            val number = piece.toIntOrNull() ?: return null
            seconds = seconds * 60 + number
        }
        val last = pieces.last().replace(',', '.').toDoubleOrNull() ?: return null
        return seconds * 60 + last
    }
}
