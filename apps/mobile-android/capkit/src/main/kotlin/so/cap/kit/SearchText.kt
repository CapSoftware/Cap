package so.cap.kit

import java.text.Normalizer

class SearchText(text: String) {
    private val folded: String
    private val starts: IntArray
    private val length = text.length

    init {
        val letters = StringBuilder(text.length)
        val origins = ArrayList<Int>(text.length)
        var index = 0
        while (index < text.length) {
            val size = Character.charCount(text.codePointAt(index))
            for (letter in fold(text.substring(index, index + size))) {
                letters.append(letter)
                origins += index
            }
            index += size
        }
        folded = letters.toString()
        starts = origins.toIntArray()
    }

    fun find(query: SearchQuery): List<IntRange>? {
        val found = ArrayList<IntRange>(query.words.size)
        for (word in query.words) {
            val at = folded.indexOf(word)
            if (at < 0) return null
            found += starts[at] until endOf(at + word.length)
        }
        return joined(found)
    }

    private fun endOf(end: Int): Int {
        if (end >= starts.size) return length
        var next = end
        while (next < starts.size && starts[next] == starts[end - 1]) next += 1
        return if (next < starts.size) starts[next] else length
    }

    private fun joined(ranges: List<IntRange>): List<IntRange> {
        val result = ArrayList<IntRange>(ranges.size)
        for (range in ranges.sortedBy { it.first }) {
            val last = result.lastOrNull()
            if (last != null && range.first <= last.last + 1) {
                result[result.lastIndex] = last.first..maxOf(last.last, range.last)
            } else {
                result += range
            }
        }
        return result
    }

    internal companion object {
        private val marks = Regex("\\p{Mn}+")

        fun fold(text: String): String =
            Normalizer.normalize(text, Normalizer.Form.NFD).replace(marks, "").lowercase()
    }
}

class SearchQuery(text: String) {
    val words: List<String> =
        SearchText.fold(text).split(whitespace).filter { it.isNotEmpty() }.distinct()

    val isEmpty: Boolean
        get() = words.isEmpty()

    private companion object {
        val whitespace = Regex("\\s+")
    }
}

object RecentSearches {
    const val LIMIT = 6

    fun adding(query: String, recent: List<String>): List<String> {
        val trimmed = query.trim()
        if (trimmed.length < 2) return recent
        return (listOf(trimmed) + recent.filterNot { it.equals(trimmed, ignoreCase = true) }).take(
            LIMIT
        )
    }
}
