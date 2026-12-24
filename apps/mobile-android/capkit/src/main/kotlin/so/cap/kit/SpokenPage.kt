package so.cap.kit

import java.text.Normalizer
import kotlinx.serialization.Serializable

@Serializable data class WordFix(val start: Double, val heard: String, val text: String)

data class PageToken(
    val kind: Kind,
    val text: String,
    val start: Double,
    val end: Double,
    val filler: Boolean = false,
    val said: SpokenWord? = null,
) {
    enum class Kind {
        WORD,
        PAUSE,
        SPEECH,
    }

    val duration: Double
        get() = end - start

    val timed: Boolean
        get() = end > start
}

class SpokenPage(
    val tokens: List<PageToken>,
    val paragraphs: List<IntRange>,
    val duration: Double,
) {
    val hasWords: Boolean = tokens.any { it.kind == PageToken.Kind.WORD }

    /** Nothing was said that is known of, so all there could be on the page is pauses. */
    val isSilent: Boolean = tokens.all { it.kind == PageToken.Kind.PAUSE }

    fun gone(timeline: EditTimeline): BooleanArray {
        val clips = timeline.clips.sortedBy { it.start }
        var clip = 0
        return BooleanArray(tokens.size) { index ->
            val token = tokens[index]
            val middle = (token.start + token.end) / 2
            while (clip < clips.size && clips[clip].end < middle) clip++
            token.kind != PageToken.Kind.SPEECH &&
                (clip == clips.size || middle < clips[clip].start)
        }
    }

    fun at(source: Double): Int? {
        var low = 0
        var high = tokens.lastIndex
        var match = 0
        while (low <= high) {
            val middle = (low + high) / 2
            if (tokens[middle].start <= source) {
                match = middle
                low = middle + 1
            } else {
                high = middle - 1
            }
        }
        return match.takeIf { tokens.isNotEmpty() }
    }

    fun paragraphOf(token: Int): Int = paragraphs.binarySearch {
        if (it.last < token) -1 else if (it.first > token) 1 else 0
    }

    fun plan(selection: List<IntRange>, gone: BooleanArray): List<EditRange> {
        val ranges = mutableListOf<EditRange>()
        var previous: IntRange? = null
        for (run in selection) {
            val range = cut(run, gone) ?: continue
            val before = ranges.lastOrNull()
            val room = before?.let { range.start - it.end }
            if (before == null || room == null || room >= SHORTEST_KEPT) {
                ranges += range
            } else if (previous != null && keeps(previous.last + 1 until run.first, gone)) {
                val missing = (SHORTEST_KEPT - room) / 2
                ranges[ranges.lastIndex] = before.copy(end = before.end - missing)
                ranges += range.copy(start = range.start + missing)
            } else {
                ranges[ranges.lastIndex] = before.copy(end = range.end)
            }
            previous = run
        }
        return ranges.filter { it.duration >= EditTimeline.MINIMUM_CLIP }
    }

    fun cut(run: IntRange, gone: BooleanArray): EditRange? {
        val picked = run.map { tokens[it] }.filter { it.kind != PageToken.Kind.SPEECH }
        val words = picked.filter { it.kind == PageToken.Kind.WORD }
        if (picked.isEmpty()) return null
        if (words.isEmpty()) return EditRange(picked.first().start, picked.last().end)

        val previous = neighbour(run.first - 1 downTo 0, gone)
        val next = neighbour(run.last + 1..tokens.lastIndex, gone)
        val floor = previous?.end ?: 0.0
        val ceiling = next?.start ?: duration
        if (words.none { it.timed } && !fits(ceiling - floor, words.size, previous, next)) {
            return null
        }
        val first = picked.first().let { if (it.timed) it.start else floor }.coerceAtLeast(floor)
        val last = picked.last().let { if (it.timed) it.end else ceiling }.coerceAtMost(ceiling)
        val before = first - floor
        val after = ceiling - last
        val rest = minOf(REST, maxOf(before, after))
        val trailing = minOf(after, rest / 2)
        val leading = minOf(before, rest - trailing)
        val start =
            when {
                previous == null -> if (before <= REST) 0.0 else first - LEAD
                !previous.timed -> first
                previous.kind != PageToken.Kind.WORD -> first - minOf(before, LEAD)
                else -> floor + leading
            }
        val end =
            when {
                next == null -> if (after <= REST) duration else last + LEAD
                !next.timed -> last
                next.kind != PageToken.Kind.WORD -> last + minOf(after, LEAD)
                else -> ceiling - minOf(after, rest - leading)
            }
        return EditRange(start, end).takeIf { it.duration > 0 }
    }

    fun restoring(run: IntRange, gone: BooleanArray): EditRange =
        EditRange(
            neighbour(run.first - 1 downTo 0, gone)?.end ?: 0.0,
            neighbour(run.last + 1..tokens.lastIndex, gone)?.start ?: duration,
        )

    fun goneRun(token: Int, gone: BooleanArray): IntRange {
        var first = token
        var last = token
        while (first > 0 && gone[first - 1]) first--
        while (last < tokens.lastIndex && gone[last + 1]) last++
        return first..last
    }

    fun fillers(gone: BooleanArray): List<IntRange> =
        tokens.indices
            .filter { tokens[it].filler && !gone[it] }
            .runs()
            .filter { cut(it, gone) != null }

    fun pauses(gone: BooleanArray): List<IntRange> =
        tokens.indices
            .filter { tokens[it].kind == PageToken.Kind.PAUSE && !gone[it] }
            .map { it..it }

    /** Filler words that were cut on their own, so they can come back on their own. */
    fun cutFillers(gone: BooleanArray): List<IntRange> = cutRuns(gone) { it.filler }

    fun cutPauses(gone: BooleanArray): List<IntRange> =
        cutRuns(gone) { it.kind == PageToken.Kind.PAUSE }

    private fun cutRuns(gone: BooleanArray, wanted: (PageToken) -> Boolean): List<IntRange> =
        tokens.indices.filter { gone[it] }.runs().filter { run -> run.all { wanted(tokens[it]) } }

    fun search(query: String): List<IntRange> {
        val wanted = searchable(query)
        if (wanted.isEmpty()) return emptyList()
        val text = StringBuilder()
        val owners = mutableListOf<Int>()
        var previous: PageToken? = null
        tokens.forEachIndexed { index, token ->
            if (token.kind != PageToken.Kind.WORD) return@forEachIndexed
            val plain = searchable(token.text)
            if (plain.isEmpty()) return@forEachIndexed
            val before = previous
            if (before != null && !Script.joins(before.text, token.text)) {
                text.append(' ')
                owners += index
            }
            text.append(plain)
            repeat(plain.length) { owners += index }
            previous = token
        }
        val found = mutableListOf<IntRange>()
        var from = text.indexOf(wanted)
        while (from >= 0) {
            found += owners[from]..owners[from + wanted.length - 1]
            from = text.indexOf(wanted, from + wanted.length)
        }
        return found
    }

    /** Every place the word at [token] is written the same way, [token] included. */
    fun sameWords(token: Int): List<Int> {
        val wanted = searchable(tokens[token].text)
        if (wanted.isEmpty()) return listOf(token)
        return tokens.indices.filter {
            it == token ||
                (tokens[it].kind == PageToken.Kind.WORD && searchable(tokens[it].text) == wanted)
        }
    }

    /**
     * Writes the word at [token] as [text] without moving it in time. [everywhere] also changes the
     * other places it is written the same way. Each keeps its own punctuation, unless [text] brings
     * some for [token].
     */
    fun fixing(
        token: Int,
        text: String,
        everywhere: Boolean,
        fixes: List<WordFix>,
    ): List<WordFix> {
        val typed = text.trim().replace(Regex("\\s+"), " ")
        if (typed.isEmpty()) return fixes
        val changed =
            (if (everywhere) sameWords(token) else listOf(token)).mapNotNull { index ->
                val said = tokens[index].said ?: return@mapNotNull null
                WordFix(said.start, said.text, dressed(typed, index, index == token))
            }
        val replaced = changed.mapTo(mutableSetOf()) { it.start to it.heard }
        return (fixes.filter { (it.start to it.heard) !in replaced } +
                changed.filter { it.text != it.heard })
            .sortedBy { it.start }
    }

    private fun dressed(typed: String, index: Int, asTyped: Boolean): String {
        val now = tokens[index].text
        val core = bare(typed)
        if (core.isEmpty()) return typed
        val own = bare(now)
        val at = now.indexOf(own)
        val before = if (asTyped) typed.substringBefore(core) else ""
        val after = if (asTyped) typed.substringAfter(core) else ""
        return before.ifEmpty { now.take(at) } + core + after.ifEmpty { now.drop(at + own.length) }
    }

    fun text(run: IntRange): String {
        val text = StringBuilder()
        var previous: PageToken? = null
        for (index in run) {
            val token = tokens[index]
            if (token.kind != PageToken.Kind.WORD) continue
            val before = previous
            if (before != null && !Script.joins(before.text, token.text)) text.append(' ')
            text.append(token.text)
            previous = token
        }
        return text.toString()
    }

    private fun neighbour(indices: IntProgression, gone: BooleanArray): PageToken? =
        indices.firstOrNull { !gone[it] }?.let(tokens::get)

    private fun keeps(between: IntRange, gone: BooleanArray): Boolean = between.any {
        !gone[it] && tokens[it].kind == PageToken.Kind.WORD
    }

    private fun fits(room: Double, words: Int, previous: PageToken?, next: PageToken?): Boolean =
        previous?.timed != false &&
            next?.timed != false &&
            room in EditTimeline.MINIMUM_CLIP..words * LONGEST_UNTIMED

    companion object {
        const val REST = 0.3
        const val LEAD = 0.06
        const val LONG_PAUSE = 0.8
        const val PAUSE_KEPT = 0.1
        const val SHORTEST_KEPT = 0.12
        private const val LONGEST_UNTIMED = 1.0
        private const val NEW_THOUGHT = 1.2
        private const val SCENE_CHANGE = 6.0
        private const val FULL_PARAGRAPH = 25
        private const val LONG_PARAGRAPH = 50
        private const val LONGEST_PARAGRAPH = 90

        fun build(
            words: List<SpokenWord>,
            silences: List<EditRange>,
            duration: Double,
            speech: List<EditRange> = emptyList(),
            heardUntil: Double = duration,
            fixes: List<WordFix> = emptyList(),
        ): SpokenPage {
            val pauses = silences.filter { pause ->
                pause.duration >= LONG_PAUSE &&
                    words.none { it.start > pause.start && it.end < pause.end }
            }
            val tokens =
                (words.zip(words.fixedWith(fixes)) { said, shown -> word(said, shown, pauses) } +
                        pauses.map { pause ->
                            PageToken(
                                PageToken.Kind.PAUSE,
                                "",
                                if (pause.start <= 0) 0.0 else pause.start + PAUSE_KEPT,
                                if (pause.end >= duration) duration else pause.end - PAUSE_KEPT,
                            )
                        } +
                        speech
                            .filter { it.end > heardUntil }
                            .map {
                                PageToken(
                                    PageToken.Kind.SPEECH,
                                    "",
                                    maxOf(it.start, heardUntil),
                                    it.end,
                                )
                            })
                    .sortedBy { it.start }
            return SpokenPage(tokens, paragraphs(tokens), duration)
        }

        private fun word(
            word: SpokenWord,
            shown: SpokenWord,
            pauses: List<EditRange>,
        ): PageToken {
            var start = word.start
            var end = word.end
            for (pause in pauses) {
                if (pause.end <= start || pause.start >= end) continue
                if (start <= pause.start) end = pause.start else start = pause.end
            }
            return PageToken(
                PageToken.Kind.WORD,
                shown.text,
                start,
                maxOf(start, end),
                shown.filler,
                word,
            )
        }

        private fun paragraphs(tokens: List<PageToken>): List<IntRange> {
            val paragraphs = mutableListOf<IntRange>()
            var first = 0
            var words = 0
            var spoken: PageToken? = null
            for (index in tokens.indices) {
                val token = tokens[index]
                if (token.kind == PageToken.Kind.PAUSE) continue
                val before = spoken
                if (before != null && breaks(before, token.start - before.end, words)) {
                    paragraphs += first until index
                    first = index
                    words = 0
                }
                words++
                spoken = token
            }
            if (tokens.isNotEmpty()) paragraphs += first..tokens.lastIndex
            return paragraphs
        }

        private fun breaks(before: PageToken, pause: Double, words: Int): Boolean {
            val sentence = before.text.trimEnd('"', '”', '’', ')').lastOrNull() in SENTENCE_ENDS
            return pause >= SCENE_CHANGE ||
                words >= LONGEST_PARAGRAPH ||
                (sentence && words >= LONG_PARAGRAPH) ||
                (pause >= NEW_THOUGHT && words >= FULL_PARAGRAPH)
        }

        private val SENTENCE_ENDS = setOf('.', '?', '!', '…', '。', '？', '！', '؟', '।')
        private const val PUNCTUATION = ".,?!¿¡;:…\"'“”‘’«»()[]。、，？！；：「」『』؟،؛"

        /** The word without the punctuation around it. */
        fun bare(text: String): String = text.trim { it in PUNCTUATION }.ifEmpty { text }

        private val marks = Regex("\\p{Mn}+")

        private fun searchable(text: String): String =
            marks
                .replace(Normalizer.normalize(text, Normalizer.Form.NFKD), "")
                .lowercase()
                .filter { it.isLetterOrDigit() || it.isWhitespace() }
                .split(Regex("\\s+"))
                .filter { it.isNotEmpty() }
                .joinToString(" ")
    }
}

fun List<SpokenWord>.fixedWith(fixes: List<WordFix>): List<SpokenWord> {
    if (fixes.isEmpty()) return this
    val byStart = fixes.associateBy { it.start to it.heard }
    return map { word ->
        byStart[word.start to word.text]?.let { fix ->
            SpokenWord(fix.text, word.start, word.end, word.confidence)
        } ?: word
    }
}

fun List<Int>.runs(): List<IntRange> {
    val runs = mutableListOf<IntRange>()
    for (index in this) {
        val last = runs.lastOrNull()
        if (last != null && index == last.last + 1) runs[runs.lastIndex] = last.first..index
        else runs += index..index
    }
    return runs
}

object Script {
    private val unspaced =
        setOf(
            Character.UnicodeScript.HAN,
            Character.UnicodeScript.HIRAGANA,
            Character.UnicodeScript.KATAKANA,
            Character.UnicodeScript.THAI,
            Character.UnicodeScript.LAO,
            Character.UnicodeScript.KHMER,
            Character.UnicodeScript.MYANMAR,
        )

    enum class Direction {
        LEFT_TO_RIGHT,
        RIGHT_TO_LEFT,
        NEUTRAL,
    }

    fun joins(before: String, after: String): Boolean {
        val last = before.lastOrNull() ?: return true
        val first = after.firstOrNull() ?: return true
        return isUnspaced(last) && isUnspaced(first)
    }

    private fun isUnspaced(character: Char): Boolean =
        Character.UnicodeScript.of(character.code) in unspaced ||
            Character.UnicodeBlock.of(character) in fullWidth

    private val fullWidth =
        setOf(
            Character.UnicodeBlock.CJK_SYMBOLS_AND_PUNCTUATION,
            Character.UnicodeBlock.HALFWIDTH_AND_FULLWIDTH_FORMS,
        )

    fun direction(text: String): Direction {
        for (character in text) {
            when (Character.getDirectionality(character)) {
                Character.DIRECTIONALITY_LEFT_TO_RIGHT -> return Direction.LEFT_TO_RIGHT
                Character.DIRECTIONALITY_RIGHT_TO_LEFT,
                Character.DIRECTIONALITY_RIGHT_TO_LEFT_ARABIC -> return Direction.RIGHT_TO_LEFT
            }
        }
        return Direction.NEUTRAL
    }
}
