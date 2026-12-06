package so.cap.mobile.features.cap

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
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
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.capCardBackground
import so.cap.mobile.designsystem.monospacedDigit

internal fun LazyListScope.summarySection(model: CapDetailModel, player: CapPlayer?) {
    val detail = model.detail ?: return
    val settings = detail.viewer.settings
    val summary = detail.summary?.trim()?.takeUnless { settings.disableSummary || it.isEmpty() }
    val chapters = if (settings.disableChapters) emptyList() else detail.chapters
    if (summary != null) {
        item(key = SUMMARY_KEY) {
            Column(
                Modifier.padding(horizontal = CapTheme.spacing)
                    .fillMaxWidth()
                    .capCardBackground()
                    .padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text(stringResource(R.string.summary_title), style = CapType.headline)
                SelectionContainer {
                    Text(
                        summaryText(summary),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = CapType.body,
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
                    Modifier.padding(horizontal = CapTheme.spacing)
                        .padding(top = if (summary != null) 12.dp else 0.dp, bottom = 6.dp),
                style = CapType.headline,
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
                icon = if (generating) R.drawable.ic_hourglass else R.drawable.ic_subject,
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
            withStyle(SpanStyle(fontWeight = FontWeight.SemiBold)) { append(bold) }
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
                player != null && activeChapter(chapters, player.currentTime) == index
            }
        }
    val accent = MaterialTheme.colorScheme.primary
    val stamp = CapFormat.timestamp(chapter.start)
    val label = stringResource(R.string.summary_chapter_label, chapter.title, stamp)
    val play = stringResource(R.string.summary_chapter_play)
    val seek = { player?.seek(chapter.start) }
    Row(
        modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(12.dp))
            .background(if (isActive) accent.copy(alpha = 0.1f) else Color.Transparent)
            .clickable { seek() }
            .clearAndSetSemantics {
                contentDescription = label
                role = Role.Button
                selected = isActive
                onClick(play) {
                    seek()
                    true
                }
            }
            .padding(horizontal = 12.dp, vertical = 10.dp),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            stamp,
            modifier = Modifier.widthIn(min = 52.dp),
            color = accent,
            style = CapType.subheadline.copy(fontWeight = FontWeight.SemiBold).monospacedDigit(),
        )
        Text(
            chapter.title,
            modifier = Modifier.weight(1f),
            color = MaterialTheme.colorScheme.onSurface,
            style = CapType.subheadline,
        )
        if (isActive) {
            Icon(
                painterResource(R.drawable.ic_graphic_eq),
                contentDescription = null,
                modifier = Modifier.size(20.dp),
                tint = accent,
            )
        }
    }
}

private const val SUMMARY_KEY = "summary"
private const val CHAPTERS_KEY = "chapters"
private const val SUMMARY_EMPTY_KEY = "summary-empty"
