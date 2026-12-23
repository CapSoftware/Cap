package so.cap.kit

import java.text.Normalizer

data class Sentence(
    val index: Int,
    val start: Double,
    val end: Double,
    val text: String,
    val paragraph: Int,
    val offset: Int,
) {
    val range: IntRange
        get() = offset until offset + text.length
}

data class Paragraph(
    val index: Int,
    val heading: String?,
    val text: String,
    val sentences: List<Sentence>,
) {
    val start: Double
        get() = sentences.first().start

    fun sentenceAt(offset: Int): Sentence =
        sentences.lastOrNull {
            it.offset <= offset
        } ?: sentences.first()
}

data class TranscriptMatch(val sentence: Sentence, val ranges: List<IntRange>)

class TranscriptText(val paragraphs: List<Paragraph>) {
    val sentences: List<Sentence> = paragraphs.flatMap { it.sentences }

    private val folded by lazy { sentences.map { Folded.of(it.text) } }

    fun sentenceAt(time: Double): Sentence? {
        var low = 0
        var high = sentences.lastIndex
        var match: Sentence? = null
        while (low <= high) {
            val middle = (low + high) / 2
            if (sentences[middle].start <= time) {
                match = sentences[middle]
                low = middle + 1
            } else {
                high = middle - 1
            }
        }
        return match
    }

    fun search(query: String): List<TranscriptMatch> {
        val needle = Folded.of(query.trim()).text
        if (needle.isEmpty()) return emptyList()
        return sentences.mapNotNull { sentence ->
            val ranges = folded[sentence.index].find(needle)
            if (ranges.isEmpty()) null else TranscriptMatch(sentence, ranges)
        }
    }

    fun plain(selection: IntRange = sentences.indices): String =
        chosen(selection).joinToString("\n\n") { it.joinText() }

    fun timed(selection: IntRange = sentences.indices): String =
        chosen(selection).joinToString("\n\n") {
            "[${CapFormat.timestamp(it.first().start)}] ${it.joinText()}"
        }

    private fun chosen(selection: IntRange): List<List<Sentence>> =
        sentences.filter { it.index in selection }.groupBy { it.paragraph }.values.toList()

    private fun List<Sentence>.joinText(): String {
        val whole = paragraphs[first().paragraph].text
        return whole.substring(first().offset, last().offset + last().text.length)
    }

    companion object {
        private const val PAUSE_SECONDS = 1.6
        private const val PARAGRAPH_PAUSE_SECONDS = 2.5
        private const val LONGEST_SENTENCE = 260
        private const val PARAGRAPH_LENGTH = 360

        fun of(cues: List<TranscriptCue>, chapters: List<Chapter> = emptyList()): TranscriptText {
            val headings = chapters.sortedBy { it.start }.toMutableList()
            val paragraphs = mutableListOf<Paragraph>()
            var heading: String? = null
            var group = mutableListOf<Spoken>()
            var length = 0
            var number = 0

            fun close() {
                if (group.isEmpty()) return
                val text = StringBuilder()
                val sentences = group.map { spoken ->
                    if (text.needsSpaceBefore(spoken.text)) text.append(' ')
                    val offset = text.length
                    text.append(spoken.text)
                    Sentence(
                        number++,
                        spoken.start,
                        spoken.end,
                        spoken.text,
                        paragraphs.size,
                        offset,
                    )
                }
                paragraphs += Paragraph(paragraphs.size, heading, text.toString(), sentences)
                heading = null
                group = mutableListOf()
                length = 0
            }

            for (spoken in spoken(cues)) {
                val pause = group.lastOrNull()?.let { spoken.start - it.end } ?: 0.0
                var begins: String? = null
                while (headings.isNotEmpty() && headings.first().start <= middle(spoken)) {
                    begins = headings.removeAt(0).title
                }
                if (
                    begins != null ||
                        pause >= PARAGRAPH_PAUSE_SECONDS ||
                        length + spoken.text.length > PARAGRAPH_LENGTH
                ) {
                    close()
                }
                if (begins != null) heading = begins
                group += spoken
                length += spoken.text.length + 1
            }
            close()
            return TranscriptText(paragraphs)
        }

        private data class Spoken(val start: Double, val end: Double, val text: String)

        private fun middle(spoken: Spoken) = (spoken.start + spoken.end) / 2

        private fun spoken(cues: List<TranscriptCue>): List<Spoken> {
            val sentences = mutableListOf<Spoken>()
            val open = StringBuilder()
            var start = 0.0
            var end = 0.0

            fun close() {
                if (open.isNotEmpty()) sentences += Spoken(start, end, open.toString())
                open.clear()
            }

            for (cue in cues) {
                val text = cue.text.trim()
                if (text.isEmpty()) continue
                if (open.isNotEmpty() && cue.start - end >= PAUSE_SECONDS) close()
                val length = text.length.toDouble()
                for (part in Sentences.ranges(text)) {
                    val from = cue.start + (cue.end - cue.start) * (part.first / length)
                    val piece = text.substring(part)
                    if (open.length + piece.length > LONGEST_SENTENCE) close()
                    if (open.isEmpty()) start = from
                    if (open.needsSpaceBefore(piece)) open.append(' ')
                    open.append(piece)
                    end = cue.start + (cue.end - cue.start) * ((part.last + 1) / length)
                    if (Sentences.ends(piece)) close()
                }
            }
            close()
            return sentences
        }

        private fun StringBuilder.needsSpaceBefore(next: String): Boolean =
            isNotEmpty() && !(isWide(last()) && isWide(next.first()))

        private fun isWide(char: Char): Boolean =
            char in '\u3000'..'\u9FFF' || char in '\uFF00'..'\uFFEF'
    }
}

object Sentences {
    private const val STOPS = ".!?…؟।。！？"
    private const val WIDE_STOPS = "。！？"
    private const val CLOSERS = "\"'”’)]»」』"

    fun ends(text: String): Boolean =
        text.trimEnd { it in CLOSERS }.lastOrNull()?.let { it in STOPS } == true

    fun ranges(text: String): List<IntRange> {
        val ranges = mutableListOf<IntRange>()
        var from = 0
        var at = 0

        fun close(until: Int) {
            var first = from
            var last = until - 1
            while (first <= last && text[first].isWhitespace()) first += 1
            while (last >= first && text[last].isWhitespace()) last -= 1
            if (first <= last) ranges += first..last
            from = until
        }

        while (at < text.length) {
            if (text[at] !in STOPS) {
                at += 1
                continue
            }
            val wide = text[at] in WIDE_STOPS
            while (at < text.length && text[at] in STOPS) at += 1
            while (at < text.length && text[at] in CLOSERS) at += 1
            if (wide || at == text.length || text[at].isWhitespace()) close(at)
        }
        close(text.length)
        return ranges
    }
}

private class Folded(val text: String, private val origins: IntArray, private val length: Int) {
    fun find(needle: String): List<IntRange> {
        val ranges = mutableListOf<IntRange>()
        var from = text.indexOf(needle)
        while (from >= 0) {
            val until = from + needle.length
            val end = if (until < origins.size) origins[until] else length
            ranges += origins[from] until end
            from = text.indexOf(needle, until)
        }
        return ranges
    }

    companion object {
        fun of(source: String): Folded {
            val text = StringBuilder(source.length)
            val origins = ArrayList<Int>(source.length)
            var at = 0
            while (at < source.length) {
                val point = source.codePointAt(at)
                val size = Character.charCount(point)
                val plain =
                    if (point < 0x80) Character.toLowerCase(point).toChar().toString()
                    else
                        Normalizer.normalize(source.substring(at, at + size), Normalizer.Form.NFD)
                            .filterNot {
                                Character.getType(it) == Character.NON_SPACING_MARK.toInt()
                            }
                            .lowercase()
                for (char in plain) {
                    text.append(char)
                    origins += at
                }
                at += size
            }
            return Folded(text.toString(), origins.toIntArray(), source.length)
        }
    }
}
