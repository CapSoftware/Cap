package so.cap.kit

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

@Serializable
enum class CaptionStyle {
    @SerialName("clean") CLEAN,
    @SerialName("highlight") HIGHLIGHT,
    @SerialName("bold") BOLD,
    @SerialName("minimal") MINIMAL,
}

@Serializable
data class CaptionSettings(
    val enabled: Boolean = false,
    val style: CaptionStyle = CaptionStyle.CLEAN,
    /** The space under the captions, as a share of the video's height. */
    val lift: Double = DEFAULT_LIFT,
) {
    companion object {
        const val DEFAULT_LIFT = 0.1
        const val MIN_LIFT = 0.04
        const val MAX_LIFT = 0.84
    }
}

data class CaptionWord(val text: String, val start: Double, val end: Double)

data class CaptionPage(val lines: List<List<CaptionWord>>, val start: Double, val end: Double) {
    val words: List<CaptionWord>
        get() = lines.flatten()
}

data class CaptionFrame(val page: CaptionPage, val active: Int)

class CaptionTrack(
    words: List<SpokenWord>,
    timeline: EditTimeline,
    private val lineLength: Int = LINE_LENGTH,
    private val lines: Int = LINES,
) {
    val pages: List<CaptionPage> = layout(placed(words, timeline))

    fun at(output: Double): CaptionFrame? {
        var low = 0
        var high = pages.lastIndex
        var match = -1
        while (low <= high) {
            val middle = (low + high) / 2
            if (pages[middle].start <= output) {
                match = middle
                low = middle + 1
            } else {
                high = middle - 1
            }
        }
        val page = pages.getOrNull(match)?.takeIf { output < it.end } ?: return null
        val active = page.words.indexOfLast { it.start <= output }.coerceAtLeast(0)
        return CaptionFrame(page, active)
    }

    private fun placed(words: List<SpokenWord>, timeline: EditTimeline): List<CaptionWord> {
        val placed =
            words
                .mapNotNull { word ->
                    val middle = (word.start + word.end) / 2
                    if (timeline.clipIndex(middle) == null) return@mapNotNull null
                    val start = timeline.outputTime(word.start)
                    CaptionWord(word.text, start, maxOf(start, timeline.outputTime(word.end)))
                }
                .sortedBy { it.start }
        return placed.mapIndexed { index, word ->
            val next = placed.getOrNull(index + 1)
            if (word.end > word.start || next == null) word
            else word.copy(end = maxOf(word.start, minOf(next.start, word.start + HOLD)))
        }
    }

    private fun layout(words: List<CaptionWord>): List<CaptionPage> {
        val pages = mutableListOf<CaptionPage>()
        var current = mutableListOf<MutableList<CaptionWord>>()

        fun close(nextStart: Double?) {
            if (current.isEmpty()) return
            val all = current.flatten()
            val held = all.last().end + HOLD
            val end = if (nextStart == null) held else minOf(held, nextStart)
            pages +=
                CaptionPage(
                    current.map { it.toList() },
                    all.first().start,
                    maxOf(end, all.last().end),
                )
            current = mutableListOf()
        }

        words.forEachIndexed { index, word ->
            val previous = words.getOrNull(index - 1)
            val pause = previous != null && word.start - previous.end > PAUSE
            val sentence =
                previous != null && previous.text.last() in ".?!" && current.flatten().size >= 3
            if (pause || sentence) close(word.start)
            val line = current.lastOrNull()
            val length = line?.sumOf { it.text.length + 1 }?.minus(1) ?: 0
            when {
                line == null -> current.add(mutableListOf(word))
                length + 1 + word.text.length <= lineLength -> line.add(word)
                current.size < lines -> current.add(mutableListOf(word))
                else -> {
                    close(word.start)
                    current.add(mutableListOf(word))
                }
            }
        }
        close(null)
        return pages
    }

    companion object {
        const val LINE_LENGTH = 28
        const val LINES = 2
        const val PAUSE = 0.8
        const val HOLD = 0.4
    }
}
