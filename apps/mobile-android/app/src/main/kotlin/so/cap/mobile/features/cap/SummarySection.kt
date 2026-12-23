package so.cap.mobile.features.cap

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import so.cap.kit.CapFormat
import so.cap.kit.Chapter
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState

internal fun LazyListScope.summarySection(model: CapDetailModel, player: CapPlayer?) {
    val detail = model.detail ?: return
    val settings = detail.viewer.settings
    val summary = detail.summary?.trim()?.takeUnless { settings.disableSummary || it.isEmpty() }
    val chapters = if (settings.disableChapters) emptyList() else detail.chapters
    if (summary != null) {
        item(key = SUMMARY_KEY) {
            Column(
                Modifier.padding(horizontal = CapTheme.compactMargin)
                    .fillMaxWidth()
                    .padding(top = 10.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(
                    detail.cap.title.ifBlank { stringResource(R.string.summary_title) },
                    color = CapTheme.colors.onCanvas,
                    style = CapType.panelHeading,
                )
                SelectionContainer {
                    Text(
                        summaryText(summary),
                        color = CapTheme.colors.onCanvasSecondary,
                        style = CapType.reading,
                    )
                }
            }
        }
    }
    if (chapters.isNotEmpty()) {
        item(key = CHAPTERS_KEY) {
            Text(
                stringResource(R.string.summary_chapters),
                modifier =
                    Modifier.padding(horizontal = CapTheme.compactMargin)
                        .padding(top = if (summary != null) 12.dp else 0.dp, bottom = 6.dp),
                color = CapTheme.colors.onCanvasSecondary,
                style = CapType.secondary,
            )
        }
        itemsIndexed(chapters, key = { index, _ -> "chapter-$index" }) { index, chapter ->
            ChapterRow(
                index,
                chapter,
                chapters,
                player,
                Modifier.padding(horizontal = CapTheme.spacing),
            )
        }
    }
    if (summary == null && chapters.isEmpty()) {
        item(key = SUMMARY_EMPTY_KEY) {
            val generating = model.isGeneratingSummary
            EmptyState(
                icon = if (generating) CapIcons.Clock else CapIcons.Transcript,
                title =
                    stringResource(
                        if (generating) R.string.summary_generating else R.string.summary_none
                    ),
                description =
                    stringResource(
                        if (generating) {
                            R.string.summary_generating_hint
                        } else {
                            R.string.summary_none_hint
                        }
                    ),
                actions =
                    if (generating) {
                        { CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp) }
                    } else {
                        null
                    },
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
    chapters: List<Chapter>,
    player: CapPlayer?,
    modifier: Modifier,
) {
    val isActive by
        remember(index, chapters, player) {
            derivedStateOf {
                player != null &&
                    activeChapter(chapters, player.scrubTime ?: player.currentTime) == index
            }
        }
    TimedTextRow(
        chapter.start,
        chapter.title,
        isActive,
        player,
        modifier,
        label =
            stringResource(
                R.string.summary_chapter_label,
                chapter.title,
                CapFormat.timestamp(chapter.start),
            ),
    )
}

private const val SUMMARY_KEY = "summary"
private const val CHAPTERS_KEY = "chapters"
private const val SUMMARY_EMPTY_KEY = "summary-empty"
