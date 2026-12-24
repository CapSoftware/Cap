package so.cap.mobile.features.home

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.text
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.delay
import so.cap.kit.CapFormat
import so.cap.kit.CapSummary
import so.cap.kit.UploadPhase
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capIconSize

// A date at the end of a title stays together on its own line.
internal fun TextStyle.balanced() = copy(lineBreak = LineBreak.Heading)

@Composable
internal fun CapCaption(
    cap: CapSummary,
    stamp: String,
    owned: Boolean,
    titleLines: Int,
    modifier: Modifier = Modifier,
    titleStyle: TextStyle = CapType.control,
    marks: List<IntRange> = emptyList(),
    status: String? = null,
) {
    val title = cap.title.ifEmpty { stringResource(R.string.cap_untitled) }
    Column(modifier) {
        Text(
            text = marked(title, marks),
            color = CapTheme.colors.onCanvas,
            maxLines = titleLines,
            overflow = TextOverflow.Ellipsis,
            style = titleStyle.balanced(),
        )
        CaptionDetail(cap, stamp, owned, Modifier.padding(top = 1.dp), status = status)
    }
}

@Composable
internal fun CaptionDetail(
    cap: CapSummary,
    stamp: String,
    owned: Boolean,
    modifier: Modifier = Modifier,
    style: TextStyle = CapType.caption,
    status: String? = null,
) {
    val colors = CapTheme.colors
    val shown = status ?: uploadDetail(cap)
    if (shown != null) {
        Text(
            shown,
            modifier,
            color = colors.onCanvasSecondary,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            style = style,
        )
        return
    }
    val access = CapAccess.of(cap)
    val isOpen = access == CapAccess.Public
    val more = captionMore(cap, owned)
    // Who can open it is already the state of the whole card.
    val spoken = stamp + more.orEmpty()
    AccessLine(
        modifier.clearAndSetSemantics { text = AnnotatedString(spoken) },
        content = {
            Icon(
                painterResource(access.icon),
                contentDescription = null,
                modifier = Modifier.size(capIconSize(14.dp)),
                tint = if (isOpen) colors.onCanvasSecondary else colors.onCanvas,
            )
            Text(
                if (isOpen) "" else stringResource(access.label),
                color = colors.onCanvas,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                style = style,
            )
            Text(
                if (isOpen) stamp else " · $stamp",
                color = colors.onCanvasSecondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                style = style,
            )
            Text(
                more.orEmpty(),
                color = colors.onCanvasSecondary,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                style = style,
            )
        },
    )
}

// A narrow card has no room for everything. Who can open it always shows, then the time, then the
// views. A word cut in half says nothing, so what doesn't fit is left out; only a name may end in
// dots.
@Composable
private fun AccessLine(modifier: Modifier, content: @Composable () -> Unit) {
    Layout(content = content, modifier = modifier) { (icon, word, stamp, more), constraints ->
        val gap = 4.dp.roundToPx()
        val mark = icon.measure(Constraints())
        var left = (constraints.maxWidth - mark.width - gap).coerceAtLeast(0)
        val said = word.measure(Constraints(maxWidth = left))
        left -= said.width
        val time =
            if (said.width == 0 || stamp.maxIntrinsicWidth(Constraints.Infinity) <= left)
                stamp.measure(Constraints(maxWidth = left))
            else null
        left -= time?.width ?: left
        val rest =
            if (more.maxIntrinsicWidth(Constraints.Infinity) <= left || left >= 72.dp.roundToPx())
                more.measure(Constraints(maxWidth = left))
            else null
        val height = maxOf(mark.height, said.height, time?.height ?: 0)
        layout(constraints.maxWidth, height) {
            var x = 0
            mark.placeRelative(x, (height - mark.height) / 2)
            x += mark.width + gap
            for (part in listOfNotNull(said, time, rest)) {
                part.placeRelative(x, (height - part.height) / 2)
                x += part.width
            }
        }
    }
}

@Composable
internal fun marked(text: String, marks: List<IntRange>): AnnotatedString {
    val colors = CapTheme.colors
    val style = SpanStyle(color = colors.link, background = colors.blueSoft.copy(alpha = 0.28f))
    return remember(text, marks, style) {
        buildAnnotatedString {
            append(text)
            marks.forEach { addStyle(style, it.first, (it.last + 1).coerceAtMost(text.length)) }
        }
    }
}

private fun uploadDetail(cap: CapSummary): String? {
    val upload = cap.upload ?: return null
    return when {
        upload.phase == UploadPhase.ERROR -> upload.processingError ?: upload.statusText
        cap.isProcessing -> upload.statusText
        else -> null
    }
}

@Composable
private fun captionMore(cap: CapSummary, owned: Boolean): String? =
    when {
        !owned && cap.ownerName.isNotEmpty() -> " · ${cap.ownerName}"
        cap.viewCount == 0 -> null
        else ->
            " · " +
                pluralStringResource(
                    R.plurals.library_views,
                    cap.viewCount,
                    CapFormat.count(cap.viewCount),
                )
    }

@Composable
internal fun CopyLinkButton(title: String, onCopy: () -> Unit, modifier: Modifier = Modifier) {
    var copies by remember { mutableIntStateOf(0) }
    var shown by remember { mutableIntStateOf(0) }
    val copied = copies != shown
    LaunchedEffect(copies) {
        if (copies > 0) {
            delay(COPIED_FOR)
            shown = copies
        }
    }
    val label = stringResource(R.string.library_copy_title_link, title)
    val done = stringResource(R.string.cap_link_copied)
    Box(
        modifier =
            modifier
                .size(CapTheme.touchTarget)
                .clickable(role = Role.Button) {
                    copies += 1
                    onCopy()
                }
                .semantics {
                    contentDescription = label
                    if (copied) {
                        stateDescription = done
                        liveRegion = LiveRegionMode.Polite
                    }
                },
        contentAlignment = Alignment.Center,
    ) {
        AnimatedContent(
            targetState = copied,
            transitionSpec = {
                (scaleIn(CapMotion.bouncy(), initialScale = 0.4f) + fadeIn(CapMotion.fade()))
                    .togetherWith(scaleOut(CapMotion.snappy(), 0.6f) + fadeOut(CapMotion.fade()))
            },
        ) { isCopied ->
            Icon(
                painterResource(if (isCopied) CapIcons.Check else CapIcons.Link),
                contentDescription = null,
                modifier = Modifier.size(20.dp),
                tint = if (isCopied) CapTheme.colors.link else CapTheme.colors.onCanvasSecondary,
            )
        }
    }
}

private val COPIED_FOR = 1600.milliseconds
