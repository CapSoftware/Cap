package so.cap.kit

sealed interface SummaryBlock {
    val text: String

    data class Lead(override val text: String) : SummaryBlock

    data class Body(override val text: String) : SummaryBlock

    data class Heading(override val text: String) : SummaryBlock

    data class Bullet(override val text: String) : SummaryBlock
}

object SummaryText {
    private const val LONGEST_LEAD = 220
    private const val BODY_LENGTH = 240
    private val bullet = Regex("""^(?:[-*•]|\d{1,2}[.)])\s+(.+)$""")
    private val heading = Regex("""^#{1,6}\s+(.+?)\s*#*$""")
    private val boldLine = Regex("""^\*\*([^*]+?):?\*\*:?$""")

    fun blocks(markdown: String): List<SummaryBlock> {
        val blocks = mutableListOf<SummaryBlock>()
        val open = mutableListOf<String>()

        fun close() {
            if (open.isEmpty()) return
            val text = open.joinToString(" ")
            open.clear()
            val sentences = Sentences.ranges(text).map { text.substring(it) }.toMutableList()
            if (blocks.isEmpty() && sentences.first().length <= LONGEST_LEAD) {
                blocks += SummaryBlock.Lead(sentences.removeAt(0))
            }
            val body = StringBuilder()
            for (sentence in sentences) {
                if (body.isNotEmpty() && body.length + sentence.length > BODY_LENGTH) {
                    blocks += SummaryBlock.Body(body.toString())
                    body.clear()
                }
                if (body.isNotEmpty()) body.append(' ')
                body.append(sentence)
            }
            if (body.isNotEmpty()) blocks += SummaryBlock.Body(body.toString())
        }

        for (raw in markdown.lines()) {
            val line = raw.trim()
            val item = bullet.matchEntire(line)
            val title = heading.matchEntire(line) ?: boldLine.matchEntire(line)
            when {
                line.isEmpty() -> close()
                title != null -> {
                    close()
                    blocks += SummaryBlock.Heading(title.groupValues[1])
                }
                item != null -> {
                    close()
                    blocks += SummaryBlock.Bullet(item.groupValues[1])
                }
                else -> open += line
            }
        }
        close()
        return blocks
    }
}
