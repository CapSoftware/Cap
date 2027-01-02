package so.cap.kit

import java.text.Bidi
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WordFlowTest {
    private fun token(text: String, kind: PageToken.Kind = PageToken.Kind.WORD) =
        PageToken(kind, text, 0.0, 0.0)

    private fun lay(
        vararg words: String,
        width: Float = 100f,
        gone: Set<Int> = emptySet(),
    ): WordFlow {
        val tokens = words.map { token(it) }
        return WordFlow.lay(
            tokens,
            tokens.indices,
            BooleanArray(tokens.size) { it in gone },
            FloatArray(tokens.size) { tokens[it].text.length * 10f },
            FlowMetrics(width, space = 5f, mark = 8f),
        )
    }

    private fun WordFlow.visual(line: Int = 0) =
        boxes.filter { it.line == line }.sortedBy { it.left }.map { it.tokens.first }

    @Test
    fun wordsFillALineAndCarryOnToTheNext() {
        val flow = lay("aaaa", "bbbb", "cccc")

        assertEquals(listOf(0, 0, 1), flow.boxes.map { it.line })
        assertEquals(listOf(0f, 45f, 0f), flow.boxes.map { it.left })
        assertEquals(2, flow.lines)
    }

    @Test
    fun aWordWiderThanThePageIsFittedToIt() {
        val flow = lay("a", "incomprehensibilities", "b")

        assertEquals(listOf(0, 1, 2), flow.boxes.map { it.line })
        assertEquals(100f, flow.boxes[1].width)
    }

    @Test
    fun cutWordsFoldIntoOneMarkAndTheRestClosesUp() {
        val flow = lay("aa", "bb", "cc", "dd", gone = setOf(1, 2))

        assertEquals(listOf(0..0, 1..2, 3..3), flow.boxes.map { it.tokens })
        assertEquals(listOf(false, true, false), flow.boxes.map { it.cut })
        assertEquals(listOf(0f, 20f, 28f), flow.boxes.map { it.left })
        assertEquals(flow.box(1), flow.box(2))
    }

    @Test
    fun aWholeParagraphCanBeCut() {
        val flow = lay("aa", "bb", gone = setOf(0, 1))

        assertEquals(1, flow.lines)
        assertEquals(0..1, flow.boxes.single().tokens)
    }

    @Test
    fun languagesWithoutSpacesAreSetWithoutThem() {
        val flow = lay("今日", "は", "天気", "OK", "です")

        assertEquals(listOf(0f, 20f, 30f, 55f, 80f), flow.boxes.map { it.left })
    }

    @Test
    fun hebrewStartsAtTheRight() {
        val flow = lay("שלום", "לך", width = 100f)

        assertTrue(flow.rightToLeft)
        assertEquals(60f, flow.boxes[0].left)
        assertEquals(35f, flow.boxes[1].left)
    }

    @Test
    fun mixedDirectionsAreOrderedAsUnicodeOrdersThem() {
        val sentences =
            listOf(
                listOf("Say", "שלום", "לכולם", "today"),
                listOf("אני", "use", "Cap", "כל", "יום"),
                listOf("Call", "שלום", "42", "לכולם", "now"),
                listOf("مرحبا", "iPhone", "Pro", "جديد"),
                listOf("one", "two", "three"),
            )
        for (words in sentences) {
            val flow = lay(*words.toTypedArray(), width = 1_000f)

            assertEquals(words.toString(), unicodeOrder(words), flow.visual())
        }
    }

    private fun unicodeOrder(words: List<String>): List<Int> {
        val text = words.joinToString(" ")
        val bidi = Bidi(text, Bidi.DIRECTION_DEFAULT_LEFT_TO_RIGHT)
        val owners = words.flatMapIndexed { index, word -> List(word.length + 1) { index } }
        val levels = ByteArray(text.length) { bidi.getLevelAt(it).toByte() }
        val order = Array<Any>(text.length) { it }
        Bidi.reorderVisually(levels, 0, order, 0, order.size)
        return order
            .map { owners[it as Int] to text[it] }
            .filter { it.second != ' ' }
            .map { it.first }
            .distinct()
    }

    @Test
    fun theNearestWordIsFoundFromAnywhereOnItsLine() {
        val flow = lay("aaaa", "bbbb", "cccc")

        assertEquals(0, flow.nearest(0, -20f)?.tokens?.first)
        assertEquals(1, flow.nearest(0, 44f)?.tokens?.first)
        assertEquals(1, flow.nearest(0, 400f)?.tokens?.first)
        assertEquals(2, flow.nearest(9, 90f)?.tokens?.first)
        assertNull(WordFlow(emptyList(), 0, false).nearest(0, 1f))
    }

    @Test
    fun aMarkIsEasierToHitThanItLooks() {
        val flow = lay("aaaa", "bb", "cccc", gone = setOf(1))

        assertEquals(1..1, flow.mark(0, 54f, reach = 12f)?.tokens)
        assertNull(flow.mark(0, 70f, reach = 12f))
    }

    @Test
    fun aSelectionIsOneBandOnEachLine() {
        val flow = lay("aaaa", "bbbb", "cccc", "dddd")

        assertEquals(
            listOf(FlowBand(0, 45f, 85f), FlowBand(1, 0f, 40f)),
            flow.bands(1..2),
        )
    }

    @Test
    fun aSelectionAcrossDirectionsIsAsManyBandsAsItLooks() {
        val flow = lay("ab", "שלום", "לך", "cd", width = 400f)

        assertEquals(2, flow.bands(0..1).size)
    }
}
