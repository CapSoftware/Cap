package so.cap.mobile.features.cap

import androidx.compose.foundation.gestures.animateScrollBy
import androidx.compose.foundation.interaction.DragInteraction
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.text.TextLayoutResult
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.filterNotNull
import so.cap.kit.Sentence
import so.cap.kit.TranscriptText
import so.cap.mobile.designsystem.CapMotion

internal class PlacedParagraph {
    var row: LayoutCoordinates? = null
    var body: LayoutCoordinates? = null
    var text: TextLayoutResult? = null

    val origin: Offset?
        get() {
            val row = row?.takeIf { it.isAttached } ?: return null
            val body = body?.takeIf { it.isAttached } ?: return null
            return row.localPositionOf(body, Offset.Zero)
        }
}

@Stable
internal class TranscriptReading(val list: LazyListState, val field: TextFieldState) {
    val placed = HashMap<Int, PlacedParagraph>()

    var follows by mutableStateOf(true)

    var selection: IntRange? by mutableStateOf(null)
        private set

    var lead = 0

    private var anchor = 0

    val query by derivedStateOf { field.text.toString().trim() }

    fun select(sentence: Int) {
        anchor = sentence
        selection = sentence..sentence
    }

    fun extend(sentence: Int) {
        selection = minOf(anchor, sentence)..maxOf(anchor, sentence)
    }

    fun clearSelection() {
        selection = null
    }

    fun sentenceAt(text: TranscriptText, y: Float, x: Float): Sentence? {
        val rows = list.layoutInfo.visibleItemsInfo
        val row =
            rows.lastOrNull { it.offset <= y && paragraphOf(it.key) != null }
                ?: rows.firstOrNull { paragraphOf(it.key) != null }
                ?: return null
        val index = paragraphOf(row.key) ?: return null
        val place = placed[index] ?: return null
        val origin = place.origin ?: return null
        val layout = place.text ?: return null
        val at = Offset(x - origin.x, y - row.offset - origin.y)
        return text.paragraphs[index].sentenceAt(layout.getOffsetForPosition(at))
    }

    fun lineCenter(text: TranscriptText, sentence: Sentence): Float? {
        val place = placed[sentence.paragraph] ?: return null
        val origin = place.origin ?: return null
        val layout = place.text ?: return null
        if (layout.layoutInput.text.length != text.paragraphs[sentence.paragraph].text.length)
            return null
        val line = layout.getLineForOffset(sentence.offset)
        return origin.y + (layout.getLineTop(line) + layout.getLineBottom(line)) / 2
    }

    suspend fun reveal(text: TranscriptText, sentence: Sentence, firmly: Boolean) {
        val key = paragraphKey(sentence.paragraph)
        val info = list.layoutInfo
        val height = info.viewportSize.height
        if (info.visibleItemsInfo.none { it.key == key }) {
            list.animateScrollToItem(lead + sentence.paragraph, -height * 2 / 5)
        }
        val row = list.layoutInfo.visibleItemsInfo.firstOrNull { it.key == key } ?: return
        val y = row.offset + (lineCenter(text, sentence) ?: return)
        val top =
            list.layoutInfo.visibleItemsInfo
                .firstOrNull { it.key == SECTIONS_KEY }
                ?.let { it.offset + it.size } ?: 0
        val room = height - top
        val comfortable = y > top + room * 0.08f && y < top + room * 0.62f
        if (comfortable && !firmly) return
        list.animateScrollBy(y - (top + room * 0.34f), CapMotion.gentle())
    }

    companion object {
        fun paragraphKey(index: Int) = "paragraph-$index"

        private fun paragraphOf(key: Any): Int? =
            (key as? String)?.takeIf { it.startsWith("paragraph-") }?.substringAfter('-')?.toInt()
    }
}

@Composable
internal fun FollowTheVideo(
    reading: TranscriptReading,
    text: TranscriptText?,
    player: CapPlayer?,
    shown: Boolean,
) {
    LaunchedEffect(reading) {
        reading.list.interactionSource.interactions.collect {
            if (it is DragInteraction.Start) reading.follows = false
        }
    }
    LaunchedEffect(reading, text, player, shown) {
        if (text == null || player == null || !shown) return@LaunchedEffect
        snapshotFlow {
                if (reading.follows && reading.query.isEmpty() && reading.selection == null) {
                    text.sentenceAt(player.scrubTime ?: player.currentTime)
                } else null
            }
            .filterNotNull()
            .collectLatest { reading.reveal(text, it, firmly = false) }
    }
}
