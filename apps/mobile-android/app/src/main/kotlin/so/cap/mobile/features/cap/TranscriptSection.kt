package so.cap.mobile.features.cap

import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.scaleOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.clearText
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.dropShadow
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.shadow.Shadow
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.abs
import kotlinx.coroutines.launch
import so.cap.kit.CapFormat
import so.cap.kit.Paragraph
import so.cap.kit.Sentence
import so.cap.kit.TranscriptMatch
import so.cap.kit.TranscriptText
import so.cap.mobile.R
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.features.cap.CapDetailModel.Transcript

internal fun LazyListScope.transcriptSection(
    model: CapDetailModel,
    player: CapPlayer?,
    reading: TranscriptReading,
    matches: List<TranscriptMatch>?,
    active: State<Sentence?>,
    appear: Modifier,
) {
    when (val transcript = model.transcript) {
        Transcript.Idle,
        Transcript.Loading -> item(key = TRANSCRIPT_LOADING_KEY) { TranscriptPlaceholder(appear) }
        is Transcript.Unavailable ->
            item(key = TRANSCRIPT_NONE_KEY) { NoTranscript(model, transcript, appear) }
        is Transcript.Loaded ->
            if (matches == null) {
                items(
                    transcript.text.paragraphs,
                    key = { TranscriptReading.paragraphKey(it.index) },
                    contentType = { if (it.heading == null) "paragraph" else "chapter" },
                ) {
                    ParagraphRow(it, transcript.text, player, reading, active, appear)
                }
            } else {
                matchedSentences(matches, player, reading, active, appear)
            }
    }
}

@Composable
private fun TranscriptPlaceholder(modifier: Modifier) {
    val ink = CapTheme.colors.panel
    val label = stringResource(R.string.transcript_loading)
    Column(
        modifier
            .fillMaxWidth()
            .semantics { contentDescription = label }
            .padding(horizontal = MARGIN, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        for (width in listOf(0.96f, 0.9f, 0.98f, 0.54f, 0f, 0.92f, 0.97f, 0.7f)) {
            Box(
                Modifier.fillMaxWidth(width)
                    .size(height = 16.dp, width = 1.dp)
                    .fillMaxWidth()
                    .background(ink, RoundedCornerShape(8.dp))
            )
        }
    }
}

@Composable
private fun NoTranscript(
    model: CapDetailModel,
    transcript: Transcript.Unavailable,
    modifier: Modifier,
) {
    val waiting = transcript.message == R.string.transcript_processing
    val failed = transcript.message == R.string.transcript_failed
    EmptyState(
        icon = if (waiting) R.drawable.ic_hourglass else R.drawable.ic_closed_caption,
        title =
            stringResource(
                when (transcript.message) {
                    R.string.transcript_processing -> R.string.viewer_preparing_transcript
                    R.string.transcript_failed -> R.string.viewer_transcript_failed
                    R.string.transcript_no_audio -> R.string.viewer_no_audio
                    R.string.transcript_empty -> R.string.transcript_no_speech
                    else -> R.string.transcript_none
                }
            ),
        modifier = modifier,
        description = stringResource(transcript.message),
        actions =
            if (failed) {
                {
                    TextButton(onClick = { model.refresh() }) {
                        Text(
                            stringResource(R.string.home_try_again),
                            color = CapTheme.colors.link,
                            style = CapType.control,
                        )
                    }
                }
            } else if (waiting) {
                { CircularProgressIndicator(Modifier.size(22.dp), strokeWidth = 2.dp) }
            } else null,
    )
}

@Composable
private fun ParagraphRow(
    paragraph: Paragraph,
    text: TranscriptText,
    player: CapPlayer?,
    reading: TranscriptReading,
    active: State<Sentence?>,
    modifier: Modifier,
) {
    val colors = CapTheme.colors
    val haptics = rememberCapHaptics()
    val place =
        remember(reading, paragraph.index) {
            reading.placed.getOrPut(paragraph.index) { PlacedParagraph() }
        }
    val isActive by
        remember(paragraph.index, active) {
            derivedStateOf { active.value?.paragraph == paragraph.index }
        }
    val mark = colors.focus.copy(alpha = if (CapTheme.isDark) 0.30f else 0.16f)
    val chosen = colors.link.copy(alpha = if (CapTheme.isDark) 0.34f else 0.22f)
    val play = stringResource(R.string.transcript_play_from, spokenTime(paragraph.start))
    val pick = stringResource(R.string.transcript_select)
    Column(modifier.fillMaxWidth().onPlaced { place.row = it }) {
        if (paragraph.heading != null) {
            Text(
                paragraph.heading.orEmpty(),
                modifier =
                    Modifier.padding(start = MARGIN, end = MARGIN, top = 20.dp).semantics {
                        heading()
                    },
                color = colors.onCanvas,
                style = CapType.panelHeading.copy(fontSize = 21.sp, lineHeight = 27.sp),
            )
        }
        Text(
            CapFormat.timestamp(paragraph.start),
            modifier = Modifier.padding(start = MARGIN, end = MARGIN, top = 14.dp, bottom = 2.dp),
            color = colors.onCanvasSecondary,
            style = CapType.secondary.monospacedDigit(),
        )
        Text(
            paragraph.text,
            modifier =
                Modifier.fillMaxWidth()
                    .padding(horizontal = MARGIN)
                    .onPlaced { place.body = it }
                    .drawBehind {
                        val layout = place.text ?: return@drawBehind
                        val selection = reading.selection
                        if (selection != null) {
                            val picked = paragraph.sentences.filter { it.index in selection }
                            if (picked.isNotEmpty()) {
                                val from = picked.first().offset
                                val until = picked.last().let { it.offset + it.text.length }
                                drawMark(layout, from, until, chosen)
                            }
                            return@drawBehind
                        }
                        val now = active.value ?: return@drawBehind
                        if (now.paragraph == paragraph.index) {
                            drawMark(layout, now.offset, now.offset + now.text.length, mark)
                        }
                    }
                    .pointerInput(paragraph, player, reading) {
                        detectTapGestures { at ->
                            val layout = place.text ?: return@detectTapGestures
                            val sentence = paragraph.sentenceAt(layout.getOffsetForPosition(at))
                            val selection = reading.selection
                            if (selection == null) {
                                if (player != null) {
                                    haptics.tick()
                                    reading.follows = true
                                    player.seek(sentence.start)
                                }
                            } else if (
                                selection.first == selection.last &&
                                    sentence.index == selection.first
                            ) {
                                reading.clearSelection()
                            } else {
                                haptics.tick()
                                reading.extend(sentence.index)
                            }
                        }
                    }
                    .pointerInput(paragraph, reading) {
                        detectDragGesturesAfterLongPress(
                            onDragStart = { at ->
                                val layout = place.text ?: return@detectDragGesturesAfterLongPress
                                haptics.detent()
                                reading.select(
                                    paragraph.sentenceAt(layout.getOffsetForPosition(at)).index
                                )
                            }
                        ) { change, _ ->
                            change.consume()
                            val row =
                                reading.list.layoutInfo.visibleItemsInfo.firstOrNull {
                                    it.key == TranscriptReading.paragraphKey(paragraph.index)
                                } ?: return@detectDragGesturesAfterLongPress
                            val origin = place.origin ?: return@detectDragGesturesAfterLongPress
                            val sentence =
                                reading.sentenceAt(
                                    text,
                                    row.offset + origin.y + change.position.y,
                                    origin.x + change.position.x,
                                ) ?: return@detectDragGesturesAfterLongPress
                            val before = reading.selection
                            reading.extend(sentence.index)
                            if (before != reading.selection) haptics.tick()
                        }
                    }
                    .semantics {
                        selected = isActive
                        if (player != null) {
                            onClick(play) {
                                reading.follows = true
                                player.seek(paragraph.start)
                                true
                            }
                        }
                        onLongClick(pick) {
                            reading.select(paragraph.sentences.first().index)
                            reading.extend(paragraph.sentences.last().index)
                            true
                        }
                    },
            color = colors.onCanvas,
            style = ReadingStyle,
            onTextLayout = { place.text = it },
        )
    }
}

private fun DrawScope.drawMark(layout: TextLayoutResult, from: Int, until: Int, color: Color) {
    val first = layout.getLineForOffset(from)
    val last = layout.getLineForOffset((until - 1).coerceAtLeast(from))
    val spread = 3.dp.toPx()
    val corner = CornerRadius(6.dp.toPx())
    for (line in first..last) {
        val begins = if (line == first) layout.getHorizontalPosition(from, true) else null
        val ends = if (line == last) layout.getHorizontalPosition(until, true) else null
        val left = begins ?: layout.getLineLeft(line)
        val right = ends ?: layout.getLineRight(line)
        val top = layout.getLineTop(line) + spread / 2
        val bottom = layout.getLineBottom(line) - spread / 2
        drawRoundRect(
            color,
            Offset(minOf(left, right) - spread, top),
            Size(abs(right - left) + spread * 2, bottom - top),
            corner,
        )
    }
}

private fun LazyListScope.matchedSentences(
    matches: List<TranscriptMatch>,
    player: CapPlayer?,
    reading: TranscriptReading,
    active: State<Sentence?>,
    appear: Modifier,
) {
    if (matches.isEmpty()) {
        item(key = TRANSCRIPT_NO_RESULTS_KEY) {
            EmptyState(
                icon = R.drawable.ic_cap_search,
                title = stringResource(R.string.transcript_no_results, reading.query),
                description = stringResource(R.string.transcript_no_results_hint),
                actions = {
                    TextButton(onClick = { reading.field.clearText() }) {
                        Text(
                            stringResource(R.string.transcript_clear),
                            color = CapTheme.colors.link,
                            style = CapType.control,
                        )
                    }
                },
            )
        }
        return
    }
    item(key = MATCHES_KEY) {
        Text(
            pluralStringResource(R.plurals.transcript_matches, matches.size, matches.size),
            modifier = appear.padding(horizontal = MARGIN, vertical = 8.dp),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary.monospacedDigit(),
        )
    }
    items(matches, key = { "match-${it.sentence.index}" }, contentType = { "match" }) {
        MatchRow(it, player, active, appear)
    }
}

@Composable
private fun MatchRow(
    match: TranscriptMatch,
    player: CapPlayer?,
    active: State<Sentence?>,
    modifier: Modifier,
) {
    val colors = CapTheme.colors
    val sentence = match.sentence
    val isActive by
        remember(sentence.index, active) {
            derivedStateOf { active.value?.index == sentence.index }
        }
    val found = colors.focus.copy(alpha = if (CapTheme.isDark) 0.38f else 0.22f)
    val marked =
        remember(match, found) {
            buildAnnotatedString {
                append(sentence.text)
                for (range in match.ranges) {
                    addStyle(
                        SpanStyle(background = found, fontWeight = FontWeight.Medium),
                        range.first,
                        range.last + 1,
                    )
                }
            }
        }
    val play = stringResource(R.string.transcript_play_from, spokenTime(sentence.start))
    Row(
        modifier
            .fillMaxWidth()
            .then(
                if (player == null) Modifier
                else
                    Modifier.clickable(role = Role.Button, onClickLabel = play) {
                        player.seek(sentence.start)
                    }
            )
            .semantics(mergeDescendants = true) { selected = isActive }
            .padding(horizontal = MARGIN, vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        Text(
            CapFormat.timestamp(sentence.start),
            modifier = Modifier.alignByBaseline().widthIn(min = 36.dp),
            color = colors.link,
            style = CapType.secondary.copy(fontWeight = FontWeight.Medium).monospacedDigit(),
        )
        Text(
            marked,
            modifier = Modifier.weight(1f).alignByBaseline(),
            color = colors.onCanvas,
            style = CapType.reading,
        )
    }
}

@Composable
internal fun TranscriptSearch(
    model: CapDetailModel,
    text: TranscriptText,
    toasts: ToastCenter,
    reading: TranscriptReading,
    modifier: Modifier,
) {
    val colors = CapTheme.colors
    val label = stringResource(R.string.transcript_search)
    var focused by remember { mutableStateOf(false) }
    val focus = LocalFocusManager.current
    val searching = focused || reading.field.text.isNotEmpty()
    val stop = {
        reading.field.clearText()
        focus.clearFocus()
    }
    BackHandler(enabled = searching) { stop() }
    Row(
        modifier.fillMaxWidth().padding(start = 16.dp, end = 4.dp, top = 8.dp, bottom = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BasicTextField(
            state = reading.field,
            modifier =
                Modifier.weight(1f)
                    .semantics { contentDescription = label }
                    .onFocusChanged {
                        if (it.isFocused && !focused) model.requestSectionReveal()
                        focused = it.isFocused
                    },
            lineLimits = TextFieldLineLimits.SingleLine,
            textStyle = CapType.bodyText.copy(color = colors.onCanvas),
            cursorBrush = SolidColor(colors.link),
            decorator = { field ->
                Row(
                    Modifier.fillMaxWidth()
                        .heightIn(min = CapTheme.touchTarget)
                        .background(colors.panel, CircleShape)
                        .padding(start = 14.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(
                        painterResource(R.drawable.ic_cap_search),
                        null,
                        tint = colors.onCanvasSecondary,
                        modifier = Modifier.size(20.dp),
                    )
                    Box(Modifier.weight(1f)) {
                        if (reading.field.text.isEmpty()) {
                            Text(
                                label,
                                color = colors.onCanvasSecondary,
                                style = CapType.bodyText,
                                maxLines = 1,
                            )
                        }
                        field()
                    }
                    if (searching) {
                        CapIconButton(
                            R.drawable.ic_cap_close,
                            stringResource(R.string.transcript_clear),
                            onClick = stop,
                            tint = colors.onCanvasSecondary,
                        )
                    }
                }
            },
        )
        TranscriptOptions(model.detail?.cap?.title, text, toasts)
    }
}

@Composable
private fun TranscriptOptions(title: String?, text: TranscriptText, toasts: ToastCenter) {
    val context = LocalContext.current
    var open by remember { mutableStateOf(false) }
    val subject = title ?: stringResource(R.string.cap_section_transcript)
    Box {
        CapIconButton(
            R.drawable.ic_cap_copy,
            stringResource(R.string.transcript_options),
            onClick = { open = true },
            tint = CapTheme.colors.onCanvas,
        )
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            TranscriptOption(R.string.viewer_copy_transcript, R.drawable.ic_cap_copy) {
                open = false
                copyTranscript(context, text.plain(), toasts)
            }
            TranscriptOption(R.string.transcript_copy_timestamps, R.drawable.ic_schedule) {
                open = false
                copyTranscript(context, text.timed(), toasts)
            }
            TranscriptOption(R.string.transcript_share, R.drawable.ic_cap_share) {
                open = false
                val send =
                    Intent(Intent.ACTION_SEND)
                        .setType("text/plain")
                        .putExtra(Intent.EXTRA_TEXT, text.plain())
                        .putExtra(Intent.EXTRA_SUBJECT, subject)
                        .putExtra(Intent.EXTRA_TITLE, subject)
                context.startActivity(Intent.createChooser(send, null))
            }
        }
    }
}

@Composable
private fun TranscriptOption(label: Int, icon: Int, onClick: () -> Unit) {
    DropdownMenuItem(
        text = { Text(stringResource(label), style = CapType.bodyText) },
        leadingIcon = {
            Icon(painterResource(icon), null, modifier = Modifier.size(20.dp))
        },
        onClick = onClick,
    )
}

private fun copyTranscript(context: Context, text: String, toasts: ToastCenter) {
    copyPlainText(context, R.string.cap_section_transcript, text)
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
        toasts.show(context.getString(R.string.transcript_copied), R.drawable.ic_cap_copy)
    }
}

private enum class ReadingBar {
    Hidden,
    BackToNow,
    Selection,
}

@Composable
internal fun ReadingControls(
    reading: TranscriptReading,
    text: TranscriptText,
    active: State<Sentence?>,
    toasts: ToastCenter,
    modifier: Modifier,
) {
    val scope = rememberCoroutineScope()
    val selection = reading.selection
    val somewhere by remember(active) { derivedStateOf { active.value != null } }
    BackHandler(enabled = selection != null) { reading.clearSelection() }
    val bar =
        when {
            selection != null -> ReadingBar.Selection
            !reading.follows && somewhere && reading.query.isEmpty() -> ReadingBar.BackToNow
            else -> ReadingBar.Hidden
        }
    AnimatedContent(
        bar,
        modifier.padding(horizontal = 12.dp, vertical = 12.dp),
        transitionSpec = {
            (fadeIn(CapMotion.snappy()) + scaleIn(CapMotion.smooth(), 0.9f)) togetherWith
                (fadeOut(CapMotion.snappy()) + scaleOut(CapMotion.snappy(), 0.94f))
        },
        contentAlignment = Alignment.BottomCenter,
        label = "reading",
    ) { shown ->
        when (shown) {
            ReadingBar.Hidden -> Box(Modifier)
            ReadingBar.BackToNow ->
                Floating(
                    Modifier.clickable(role = Role.Button) {
                        reading.follows = true
                        active.value?.let { scope.launch { reading.reveal(text, it, true) } }
                    }
                ) {
                    Text(
                        stringResource(R.string.transcript_back_to_now),
                        modifier = Modifier.padding(horizontal = 20.dp),
                        style = CapType.control,
                    )
                }
            ReadingBar.Selection -> SelectionBar(reading, text, toasts)
        }
    }
}

@Composable
private fun Floating(modifier: Modifier = Modifier, content: @Composable () -> Unit) {
    val colors = CapTheme.colors
    Row(
        Modifier.dropShadow(
                CircleShape,
                Shadow(
                    radius = 24.dp,
                    color = Color.Black,
                    offset = DpOffset(0.dp, 8.dp),
                    alpha = 0.20f,
                ),
            )
            .clip(CircleShape)
            .background(colors.onCanvas)
            .then(modifier)
            .heightIn(min = CapTheme.touchTarget),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        CompositionLocalProvider(
            LocalContentColor provides colors.canvas,
            content = content,
        )
    }
}

@Composable
private fun SelectionBar(reading: TranscriptReading, text: TranscriptText, toasts: ToastCenter) {
    val context = LocalContext.current
    val selection = reading.selection ?: return
    val count = selection.last - selection.first + 1
    Floating {
        Text(
            pluralStringResource(R.plurals.transcript_selected, count, count),
            modifier = Modifier.padding(start = 20.dp, end = 4.dp),
            style = CapType.secondary.monospacedDigit(),
        )
        BarAction(stringResource(R.string.viewer_copy)) {
            copyTranscript(context, text.plain(selection), toasts)
            reading.clearSelection()
        }
        BarAction(stringResource(R.string.transcript_copy_with_times)) {
            copyTranscript(context, text.timed(selection), toasts)
            reading.clearSelection()
        }
        CapIconButton(
            R.drawable.ic_cap_close,
            stringResource(R.string.transcript_clear_selection),
            onClick = reading::clearSelection,
            tint = CapTheme.colors.canvas,
        )
    }
}

@Composable
private fun BarAction(label: String, onClick: () -> Unit) {
    Box(
        Modifier.heightIn(min = CapTheme.touchTarget)
            .clickable(role = Role.Button, onClick = onClick)
            .padding(horizontal = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(label, style = CapType.control)
    }
}

private val ReadingStyle = CapType.reading.copy(fontSize = 18.sp, lineHeight = 29.sp)
private const val TRANSCRIPT_LOADING_KEY = "transcript-loading"
private const val TRANSCRIPT_NONE_KEY = "transcript-none"
private const val TRANSCRIPT_NO_RESULTS_KEY = "transcript-no-results"
private const val MATCHES_KEY = "transcript-matches"
