package so.cap.mobile.features.cap

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.ceil
import so.cap.kit.CapFormat
import so.cap.kit.Chapter
import so.cap.kit.SummaryBlock
import so.cap.kit.SummaryText
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.rememberCapHaptics

internal class SummaryContents(val blocks: List<SummaryBlock>, val chapters: List<Chapter>)

@Composable
internal fun rememberSummaryContents(model: CapDetailModel): SummaryContents {
    val detail = model.detail
    val settings = detail?.viewer?.settings
    val summary = detail?.summary?.takeUnless { settings?.disableSummary == true }.orEmpty()
    val chapters =
        if (settings?.disableChapters == true) emptyList() else detail?.chapters.orEmpty()
    return remember(summary, chapters) { SummaryContents(SummaryText.blocks(summary), chapters) }
}

internal fun LazyListScope.summarySection(
    model: CapDetailModel,
    player: CapPlayer?,
    contents: SummaryContents,
    active: State<Int?>,
    appear: Modifier,
) {
    if (contents.blocks.isEmpty() && contents.chapters.isEmpty()) {
        item(key = SUMMARY_EMPTY_KEY) { NoSummary(model.isGeneratingSummary, appear) }
        return
    }
    itemsIndexed(
        contents.blocks,
        key = { index, _ -> "summary-$index" },
        contentType = { _, block -> block::class },
    ) { index, block ->
        SummaryLine(block, appear.padding(top = if (index == 0) 16.dp else 0.dp))
    }
    if (contents.chapters.isNotEmpty()) {
        item(key = CHAPTERS_KEY) {
            Text(
                stringResource(R.string.summary_chapters),
                modifier =
                    appear
                        .padding(horizontal = MARGIN)
                        .padding(
                            top = if (contents.blocks.isEmpty()) 16.dp else 24.dp,
                            bottom = 4.dp,
                        )
                        .semantics { heading() },
                color = CapTheme.colors.onCanvas,
                style = ChaptersHeading,
            )
        }
        itemsIndexed(
            contents.chapters,
            key = { index, _ -> chapterKey(index) },
            contentType = { _, _ -> "chapter" },
        ) { index, chapter ->
            ChapterRow(index, chapter, player, active, appear)
        }
    }
}

internal fun chapterKey(index: Int) = "chapter-$index"

@Composable
private fun NoSummary(generating: Boolean, modifier: Modifier) {
    EmptyState(
        icon = if (generating) CapIcons.Clock else CapIcons.Document,
        title =
            stringResource(if (generating) R.string.summary_generating else R.string.summary_none),
        modifier = modifier,
        description =
            stringResource(
                if (generating) R.string.summary_generating_hint else R.string.summary_none_hint
            ),
        actions =
            if (generating) {
                { CircularProgressIndicator(Modifier.size(22.dp), strokeWidth = 2.dp) }
            } else null,
    )
}

@Composable
private fun SummaryLine(block: SummaryBlock, modifier: Modifier) {
    val colors = CapTheme.colors
    val text = remember(block) { summaryText(block.text) }
    val dot = colors.onCanvasSecondary
    val line = modifier.fillMaxWidth().padding(horizontal = MARGIN)
    SelectionContainer {
        when (block) {
            is SummaryBlock.Lead ->
                Text(
                    text,
                    modifier = line.padding(bottom = 12.dp),
                    color = colors.onCanvas,
                    style = LeadStyle,
                )
            is SummaryBlock.Heading ->
                Text(
                    text,
                    modifier = line.padding(top = 12.dp, bottom = 4.dp).semantics { heading() },
                    color = colors.onCanvas,
                    style = CapType.control,
                )
            is SummaryBlock.Body ->
                Text(
                    text,
                    modifier = line.padding(bottom = 10.dp),
                    color = colors.onCanvasSecondary,
                    style = CapType.reading,
                )
            is SummaryBlock.Bullet ->
                Text(
                    text,
                    modifier =
                        line
                            .drawBehind {
                                val rtl = layoutDirection == LayoutDirection.Rtl
                                val x = 4.dp.toPx()
                                drawCircle(
                                    dot,
                                    2.dp.toPx(),
                                    Offset(if (rtl) size.width - x else x, 12.5.sp.toPx()),
                                )
                            }
                            .padding(start = 18.dp, bottom = 8.dp),
                    color = colors.onCanvasSecondary,
                    style = CapType.reading,
                )
        }
    }
}

internal fun activeChapter(chapters: List<Chapter>, time: Double): Int? =
    chapters.indexOfLast { time >= it.start && time > 0 }.takeIf { it >= 0 }

private val emphasis = Regex("""\*\*(.+?)\*\*|\*(.+?)\*""")

internal fun summaryText(markdown: String): AnnotatedString = buildAnnotatedString {
    var at = 0
    for (match in emphasis.findAll(markdown)) {
        append(markdown, at, match.range.first)
        val (bold, italic) = match.destructured
        if (bold.isNotEmpty()) {
            withStyle(SpanStyle(fontWeight = FontWeight.Medium)) { append(bold) }
        } else {
            withStyle(SpanStyle(fontStyle = FontStyle.Italic)) { append(italic) }
        }
        at = match.range.last + 1
    }
    append(markdown, at, markdown.length)
}

@Composable
private fun ChapterRow(
    index: Int,
    chapter: Chapter,
    player: CapPlayer?,
    active: State<Int?>,
    modifier: Modifier,
) {
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val current by remember(index, active) { derivedStateOf { active.value == index } }
    val time = CapFormat.timestamp(chapter.start)
    val label = stringResource(R.string.summary_chapter_label, chapter.title, time)
    val play = stringResource(R.string.transcript_play_from, spokenTime(chapter.start))
    val leader = colors.onCanvas.copy(alpha = if (CapTheme.isDark) 0.28f else 0.20f)
    var title by remember { mutableStateOf<TextLayoutResult?>(null) }
    Row(
        modifier
            .fillMaxWidth()
            .heightIn(min = 52.dp)
            .then(
                if (player == null) Modifier
                else
                    Modifier.clickable(role = Role.Button, onClickLabel = play) {
                        haptics.tick()
                        player.seek(chapter.start)
                    }
            )
            .semantics(mergeDescendants = true) {
                selected = current
                contentDescription = label
            }
            .padding(horizontal = MARGIN, vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.Bottom,
    ) {
        Text(
            chapter.title,
            modifier =
                Modifier.weight(1f)
                    .clearAndSetSemantics {}
                    .drawBehind {
                        val layout = title ?: return@drawBehind
                        val last = layout.lineCount - 1
                        val y = layout.getLineBaseline(last) - 1.dp.toPx()
                        val gap = 8.dp.toPx()
                        val step = 6.dp.toPx()
                        val rtl = layoutDirection == LayoutDirection.Rtl
                        var x = if (rtl) 0f else layout.getLineRight(last) + gap
                        val until = if (rtl) layout.getLineLeft(last) - gap else size.width
                        x = step * ceil(x / step)
                        while (x <= until) {
                            drawLine(
                                leader,
                                Offset(x, y),
                                Offset(x, y),
                                1.5.dp.toPx(),
                                StrokeCap.Round,
                            )
                            x += step
                        }
                    },
            color = colors.onCanvas,
            style = if (current) CapType.control else CapType.bodyText,
            onTextLayout = { title = it },
        )
        Text(
            time,
            modifier = Modifier.clearAndSetSemantics {},
            color =
                when {
                    player == null -> colors.onCanvasSecondary
                    else -> colors.link
                },
            style = (if (current) CapType.control else CapType.bodyText).monospacedDigit(),
        )
    }
}

private val LeadStyle = CapType.reading.copy(fontSize = 20.sp, lineHeight = 29.sp)
private val ChaptersHeading = CapType.panelHeading.copy(fontSize = 21.sp, lineHeight = 27.sp)
private const val CHAPTERS_KEY = "chapters"
private const val SUMMARY_EMPTY_KEY = "summary-empty"
