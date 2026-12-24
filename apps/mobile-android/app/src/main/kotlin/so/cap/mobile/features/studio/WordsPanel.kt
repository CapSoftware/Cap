package so.cap.mobile.features.studio

import android.content.res.Resources
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.text.format.Formatter
import androidx.activity.compose.BackHandler
import androidx.annotation.PluralsRes
import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.selection.LocalTextSelectionColors
import androidx.compose.foundation.text.selection.TextSelectionColors
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import java.util.Locale
import kotlin.math.roundToInt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import so.cap.kit.ModelFailure
import so.cap.kit.SpeechAnalysis
import so.cap.kit.SpokenPage
import so.cap.mobile.R
import so.cap.mobile.app.SpeechModelStatus
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.clearOfCursor
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.rememberCapHaptics

/** What the phone has now, and what a download that has not started is waiting for. */
enum class Connection(@StringRes val wait: Int) {
    NONE(R.string.words_waiting_connection),
    METERED(R.string.words_waiting_wifi),
    FREE(R.string.words_waiting_start),
}

@Composable
internal fun rememberConnection(): Connection {
    val manager = LocalContext.current.getSystemService(ConnectivityManager::class.java)
    var connection by
        remember(manager) {
            mutableStateOf(connection(manager.activeNetwork?.let(manager::getNetworkCapabilities)))
        }
    DisposableEffect(manager) {
        val callback =
            object : ConnectivityManager.NetworkCallback() {
                override fun onCapabilitiesChanged(network: Network, now: NetworkCapabilities) {
                    connection = connection(now)
                }

                override fun onLost(network: Network) {
                    connection = Connection.NONE
                }
            }
        manager.registerDefaultNetworkCallback(callback)
        onDispose { manager.unregisterNetworkCallback(callback) }
    }
    return connection
}

private fun connection(network: NetworkCapabilities?): Connection =
    when {
        network?.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) != true ->
            Connection.NONE
        network.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED) -> Connection.FREE
        else -> Connection.METERED
    }

/** The recording as text: play it, cut it and fix it by its words. */
@Composable
internal fun WordsPanel(
    words: WordsModel,
    editor: StudioEditorModel,
    analysis: SpeechAnalysis?,
    state: StudioSpeech.State,
    modelStatus: SpeechModelStatus,
    modelBytes: Long,
    connection: Connection,
    onShowWords: () -> Unit,
    onUseMobileData: () -> Unit,
    onTryAgain: () -> Unit,
    onDone: () -> Unit,
    modifier: Modifier = Modifier,
    /** Nobody has cut words on this phone yet, so the page says how. */
    isNew: Boolean = false,
    onCut: () -> Unit = {},
    onPage: (WordsPageState) -> Unit = {},
) {
    val fixes = editor.history.current.wordFixes
    val duration = editor.timeline.sourceDuration
    LaunchedEffect(analysis, fixes, duration) {
        if (analysis == null) return@LaunchedEffect
        words.show(
            withContext(Dispatchers.Default) {
                SpokenPage.build(
                    analysis.transcript?.words.orEmpty(),
                    analysis.silences,
                    duration,
                    analysis.speech,
                    analysis.heardUntil ?: duration,
                    fixes,
                )
            }
        )
    }
    DisposableEffect(words) { onDispose { words.clear() } }
    BackHandler(words.fixing != null || words.picked.isNotEmpty() || words.query != null) {
        when {
            words.fixing != null -> words.cancelFix()
            words.picked.isNotEmpty() -> words.clear()
            else -> words.search(null)
        }
    }
    val notice = notice(analysis, state, modelStatus)
    val offered = bar(words, analysis, state, modelStatus)
    BoxWithConstraints(modifier.testTag("studio-words")) {
        Column(Modifier.fillMaxSize()) {
            AnimatedVisibility(
                words.fixing == null,
                enter =
                    expandVertically(CapMotion.smooth(IntSize(1, 1))) +
                        fadeIn(tween(BAR_IN, BAR_OUT)),
                exit =
                    shrinkVertically(CapMotion.smooth(IntSize(1, 1))) + fadeOut(CapMotion.fade()),
            ) {
                WordsHeader(
                    words,
                    status(state, modelStatus),
                    progress(state, modelStatus),
                    isNew,
                    onDone,
                )
            }
            BoxWithConstraints(Modifier.fillMaxWidth().weight(1f)) {
                val context = LocalContext.current
                val density = LocalDensity.current
                val margin = with(density) { SIDE.toPx() }
                val width = constraints.maxWidth - margin * 2
                val style =
                    remember(context, density, width) { WordsStyle(context, density, width) }
                val list = rememberLazyListState()
                var page by remember { mutableStateOf<WordsPageState?>(null) }
                val shown = words.page
                val gone = words.gone
                LaunchedEffect(shown, gone, style) {
                    val before = page?.view
                    val view =
                        withContext(Dispatchers.Default) {
                            if (before?.page === shown && before.style === style) before.with(gone)
                            else WordsView.of(shown, gone, style)
                        }
                    val ready = page
                    if (ready != null) ready.view = view
                    else if (view.flows.isNotEmpty())
                        page = WordsPageState(list, words, view).also(onPage)
                }
                var bar by remember { mutableIntStateOf(0) }
                val ready = page
                Column(Modifier.fillMaxSize()) {
                    if (notice != null)
                        Text(
                            stringResource(notice),
                            Modifier.padding(horizontal = SIDE, vertical = 12.dp).semantics {
                                liveRegion = LiveRegionMode.Polite
                            },
                            color = CapTheme.colors.onCanvasSecondary,
                            style = CapType.bodyText,
                        )
                    if (
                        ready != null &&
                            ready.view.flows.isNotEmpty() &&
                            (notice == null || !shown.isSilent)
                    ) {
                        ready.margin = margin
                        WordsPage(
                            ready,
                            editor,
                            PaddingValues(
                                top = 8.dp,
                                bottom = with(density) { bar.toDp() } + 28.dp,
                            ),
                            { bar },
                            Modifier.fillMaxWidth().weight(1f),
                        )
                    }
                }
                WordsBar(
                    words,
                    editor,
                    offered,
                    modelStatus,
                    modelBytes,
                    connection,
                    onShowWords,
                    onUseMobileData,
                    onTryAgain,
                    onCut,
                    Modifier.align(Alignment.BottomCenter).onSizeChanged { bar = it.height },
                )
            }
        }
    }
}

private enum class Bar {
    NONE,
    FIX,
    PICKED,
    SHOW,
    WAITING,
    DOWNLOAD_FAILED,
    FAILED,
    READY,
}

private fun bar(
    words: WordsModel,
    analysis: SpeechAnalysis?,
    state: StudioSpeech.State,
    modelStatus: SpeechModelStatus,
): Bar {
    val unread = analysis != null && !analysis.finished && analysis.speech.isNotEmpty()
    return when {
        words.fixing != null -> Bar.FIX
        words.picked.isNotEmpty() -> Bar.PICKED
        state is StudioSpeech.State.Failed &&
            state.message != R.string.captions_no_audio &&
            state.message != R.string.captions_unsupported -> Bar.FAILED
        unread && modelStatus == SpeechModelStatus.Absent -> Bar.SHOW
        unread && modelStatus == SpeechModelStatus.Waiting -> Bar.WAITING
        unread && modelStatus is SpeechModelStatus.Failed -> Bar.DOWNLOAD_FAILED
        words.query != null || state != StudioSpeech.State.Idle -> Bar.NONE
        analysis == null || (unread && modelStatus != SpeechModelStatus.Unsupported) -> Bar.NONE
        words.fillers.isNotEmpty() ||
            words.pauses.isNotEmpty() ||
            words.cutFillers.isNotEmpty() ||
            words.cutPauses.isNotEmpty() -> Bar.READY
        else -> Bar.NONE
    }
}

@StringRes
internal fun downloadFailed(status: SpeechModelStatus): Int =
    if ((status as? SpeechModelStatus.Failed)?.failure == ModelFailure.STORAGE)
        R.string.words_download_not_kept
    else R.string.words_download_failed

private fun notice(
    analysis: SpeechAnalysis?,
    state: StudioSpeech.State,
    modelStatus: SpeechModelStatus,
): Int? =
    when {
        state is StudioSpeech.State.Failed && state.message == R.string.captions_no_audio ->
            R.string.words_no_sound
        modelStatus == SpeechModelStatus.Unsupported -> R.string.words_unsupported
        analysis == null || state != StudioSpeech.State.Idle -> null
        analysis.transcript?.words.orEmpty().isNotEmpty() -> null
        analysis.speech.isEmpty() || analysis.finished -> R.string.words_none
        else -> null
    }

@Composable
private fun status(state: StudioSpeech.State, modelStatus: SpeechModelStatus): String? =
    when {
        state is StudioSpeech.State.Transcribing ->
            state.remaining
                ?.takeIf { it >= WORTH_SAYING }
                ?.let { timeLeft(LocalResources.current, it) }
                ?: stringResource(R.string.words_reading)
        modelStatus is SpeechModelStatus.Downloading ->
            stringResource(
                R.string.words_getting_ready,
                (modelStatus.received * 100 / modelStatus.total.coerceAtLeast(1)).toInt(),
            )
        state == StudioSpeech.State.Listening -> stringResource(R.string.words_listening)
        else -> null
    }

private fun progress(state: StudioSpeech.State, modelStatus: SpeechModelStatus): Float? =
    when {
        state is StudioSpeech.State.Transcribing -> state.percent / 100f
        modelStatus is SpeechModelStatus.Downloading ->
            modelStatus.received.toFloat() / modelStatus.total.coerceAtLeast(1)
        else -> null
    }

@Composable
private fun WordsHeader(
    words: WordsModel,
    status: String?,
    progress: Float?,
    isNew: Boolean,
    onDone: () -> Unit,
) {
    val fill = CapTheme.colors.link
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 48.dp)
            .drawBehind {
                if (progress != null) {
                    drawRect(
                        fill,
                        Offset(0f, size.height - 2.dp.toPx()),
                        Size(size.width * progress, 2.dp.toPx()),
                    )
                }
            }
            .padding(end = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (words.query != null) {
            BackButton { words.search(null) }
            SearchField(words)
            return@Row
        }
        BackButton(onDone)
        Text(
            stringResource(R.string.studio_tool_words),
            Modifier.semantics { heading() },
            color = Color.White,
            style = CapType.control,
        )
        val hint =
            stringResource(R.string.words_hint).takeIf {
                isNew && words.page.hasWords && words.picked.isEmpty()
            }
        Text(
            status ?: hint.orEmpty(),
            Modifier.weight(1f).padding(horizontal = 12.dp).testTag("words-status"),
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary.monospacedDigit(),
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
        if (words.page.hasWords) {
            EditorIcon(
                CapIcons.Search,
                stringResource(R.string.words_search),
                true,
            ) {
                words.search("")
            }
        }
    }
}

@Composable
private fun RowScope.SearchField(words: WordsModel) {
    val query = words.query.orEmpty()
    val focus = remember { FocusRequester() }
    LaunchedEffect(focus) { focus.requestFocus() }
    val label = stringResource(R.string.words_search)
    val typed = rememberTextFieldState(query)
    LaunchedEffect(typed) { snapshotFlow { typed.text.toString() }.collect(words::search) }
    BasicTextField(
        state = typed,
        modifier =
            Modifier.weight(1f)
                .focusRequester(focus)
                .semantics { contentDescription = label }
                .testTag("words-search"),
        lineLimits = TextFieldLineLimits.SingleLine,
        textStyle = CapType.reading.copy(color = Color.White),
        cursorBrush = SolidColor(CapTheme.colors.link),
        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
        onKeyboardAction = { words.nextMatch(1) },
        decorator = { field ->
            if (query.isEmpty()) {
                Text(
                    label,
                    Modifier.clearOfCursor(),
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.reading,
                )
            }
            field()
        },
    )
    if (query.isNotBlank()) {
        Text(
            if (words.matches.isEmpty()) stringResource(R.string.words_search_none)
            else stringResource(R.string.words_search_count, words.match + 1, words.matches.size),
            Modifier.padding(start = 8.dp).semantics { liveRegion = LiveRegionMode.Polite },
            color = CapTheme.colors.onCanvasSecondary,
            style = CapType.secondary.monospacedDigit(),
        )
        if (words.matches.size > 1) {
            EditorIcon(
                CapIcons.ChevronUp,
                stringResource(R.string.words_search_previous),
                true,
            ) {
                words.nextMatch(-1)
            }
            EditorIcon(
                CapIcons.ChevronDown,
                stringResource(R.string.words_search_next),
                true,
            ) {
                words.nextMatch(1)
            }
        }
    }
}

@Composable
private fun WordsBar(
    words: WordsModel,
    editor: StudioEditorModel,
    bar: Bar,
    modelStatus: SpeechModelStatus,
    modelBytes: Long,
    connection: Connection,
    onShowWords: () -> Unit,
    onUseMobileData: () -> Unit,
    onTryAgain: () -> Unit,
    onCut: () -> Unit,
    modifier: Modifier = Modifier,
) {
    AnimatedContent(
        bar,
        modifier.fillMaxWidth(),
        transitionSpec = {
            // One set of words leaves before the next arrives, so they are never read through each
            // other.
            fadeIn(tween(BAR_IN, BAR_OUT)) togetherWith
                fadeOut(tween(BAR_OUT)) using
                SizeTransform(clip = false) { _, _ -> CapMotion.smooth(IntSize(1, 1)) }
        },
        contentAlignment = Alignment.BottomCenter,
        label = "words bar",
    ) { shown ->
        if (shown == Bar.NONE) {
            Spacer(Modifier.fillMaxWidth())
            return@AnimatedContent
        }
        Column(
            Modifier.fillMaxWidth()
                .pointerInput(Unit) {}
                .padding(start = SIDE, end = SIDE, top = 4.dp, bottom = 12.dp)
        ) {
            when (shown) {
                Bar.FIX -> FixBar(words)
                Bar.PICKED -> PickedBar(words, editor, onCut)
                Bar.SHOW -> ShowBar(modelBytes, connection, onShowWords)
                Bar.WAITING ->
                    AskBar(
                        stringResource(connection.wait),
                        stringResource(R.string.words_use_mobile_data).takeIf {
                            connection == Connection.METERED
                        },
                        onUseMobileData,
                    )
                Bar.DOWNLOAD_FAILED ->
                    AskBar(
                        stringResource(downloadFailed(modelStatus)),
                        stringResource(R.string.words_try_again),
                        onShowWords,
                    )
                Bar.FAILED ->
                    AskBar(
                        stringResource(R.string.captions_failed),
                        stringResource(R.string.words_try_again),
                        onTryAgain,
                    )
                Bar.READY -> ReadyBar(words)
                Bar.NONE -> Unit
            }
        }
    }
}

@Composable
private fun ShowBar(bytes: Long, connection: Connection, onShowWords: () -> Unit) {
    val size = Formatter.formatShortFileSize(LocalContext.current, bytes)
    EditorAction(
        stringResource(R.string.words_show),
        onShowWords,
        Modifier.fillMaxWidth().testTag("words-show"),
        background = CapTheme.colors.action,
    )
    Text(
        stringResource(
            when (connection) {
                Connection.FREE -> R.string.words_show_cost
                Connection.METERED -> R.string.words_show_cost_mobile
                Connection.NONE -> R.string.words_show_cost_offline
            },
            size,
        ),
        Modifier.padding(top = 8.dp),
        color = CapTheme.colors.onCanvasSecondary,
        style = CapType.secondary,
    )
}

@Composable
private fun AskBar(text: String, action: String? = null, onAction: () -> Unit = {}) {
    FlowRow(
        Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text,
            Modifier.padding(vertical = 12.dp),
            color = Color.White,
            style = CapType.bodyText,
        )
        if (action != null)
            EditorAction(
                action,
                onAction,
                Modifier.testTag("words-ask"),
                foreground = CapTheme.colors.link,
            )
    }
}

/** Each suggestion has a side of its own, so taking it and undoing it are in the same place. */
@Composable
private fun ReadyBar(words: WordsModel) {
    FlowRow(
        Modifier.fillMaxWidth().offset(x = (-4).dp),
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Suggestion(
            words.fillers.size,
            words.cutFillers.size,
            R.plurals.words_remove_fillers,
            R.plurals.words_restore_fillers,
            "words-fillers",
            { words.pick(WordsModel.Suggestion.FILLERS) },
            { words.restore(WordsModel.Suggestion.FILLERS) },
        )
        Suggestion(
            words.pauses.size,
            words.cutPauses.size,
            R.plurals.words_shorten_pauses,
            R.plurals.words_restore_pauses,
            "words-pauses",
            { words.pick(WordsModel.Suggestion.PAUSES) },
            { words.restore(WordsModel.Suggestion.PAUSES) },
        )
    }
}

@Composable
private fun Suggestion(
    left: Int,
    cut: Int,
    @PluralsRes offer: Int,
    @PluralsRes undo: Int,
    tag: String,
    onPick: () -> Unit,
    onRestore: () -> Unit,
) {
    val count = if (left > 0) left else cut
    if (count == 0) return
    EditorAction(
        pluralStringResource(if (left > 0) offer else undo, count, count),
        if (left > 0) onPick else onRestore,
        Modifier.testTag(tag),
        foreground = CapTheme.colors.link,
    )
}

@Composable
private fun PickedBar(words: WordsModel, editor: StudioEditorModel, onCut: () -> Unit) {
    val haptics = rememberCapHaptics()
    val resources = LocalResources.current
    val picked = words.picked
    if (picked.isEmpty()) return
    val gone = picked.all { run -> run.all { words.gone[it] } }
    val possible = words.cuts.isNotEmpty() && words.seconds > 0
    val title =
        when {
            gone -> stringResource(R.string.words_already_cut)
            words.suggestion == WordsModel.Suggestion.FILLERS ->
                pluralStringResource(R.plurals.words_fillers, picked.size, picked.size)
            words.pickedWords == 0 ->
                pluralStringResource(R.plurals.words_pauses, picked.size, picked.size)
            else ->
                pluralStringResource(R.plurals.words_picked, words.pickedWords, words.pickedWords)
        }
    val detail =
        when {
            gone -> null
            words.cuts.isEmpty() -> stringResource(R.string.words_no_time)
            !possible -> stringResource(R.string.words_all)
            else -> seconds(resources, words.seconds)
        }
    FlowRow(
        Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.padding(end = 12.dp)) {
            Text(title, color = Color.White, style = CapType.control)
            if (detail != null) {
                Text(
                    detail,
                    color = CapTheme.colors.onCanvasSecondary,
                    style = CapType.secondary.monospacedDigit(),
                )
            }
        }
        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (gone) {
                EditorAction(
                    stringResource(R.string.words_restore),
                    { words.restore(picked.first().first) },
                    Modifier.testTag("words-restore"),
                    background = CapTheme.colors.action,
                )
                return@Row
            }
            if (possible) {
                val hearing = editor.isTrying
                EditorIcon(
                    if (hearing) CapIcons.Pause else CapIcons.Play,
                    stringResource(if (hearing) R.string.words_hear_stop else R.string.words_hear),
                    !editor.previewUnavailable,
                    words::hear,
                )
            }
            if (words.suggestion == null && words.single != null) {
                EditorAction(
                    stringResource(R.string.words_fix),
                    words::beginFix,
                    Modifier.testTag("words-fix"),
                    background = CapTheme.colors.selectedTray,
                )
            }
            EditorAction(
                stringResource(
                    if (words.pickedWords == 0) R.string.words_shorten else R.string.words_cut
                ),
                {
                    haptics.confirm()
                    words.cut()
                    onCut()
                },
                Modifier.testTag("words-cut"),
                enabled = possible,
                background = CapTheme.colors.action,
            )
        }
    }
}

@Composable
private fun ColumnScope.FixBar(words: WordsModel) {
    val token = words.fixing ?: return
    val heard = remember(token) { SpokenPage.bare(words.page.tokens[token].text) }
    val typed = remember(token) { TextFieldState(heard, TextRange(0, heard.length)) }
    val same = remember(words.page, token) { words.sameWords(token).size }
    val focus = remember { FocusRequester() }
    LaunchedEffect(focus) { focus.requestFocus() }
    val label = stringResource(R.string.words_fix_label)
    val text = typed.text.toString().trim()
    val changed = text.isNotEmpty() && text != heard
    // The word comes selected, ready to be typed over. Handles on it would hang over the keyboard.
    val untouched = typed.text.contentEquals(heard) && !typed.selection.collapsed
    val selecting = LocalTextSelectionColors.current
    val colors =
        if (untouched) TextSelectionColors(Color.Transparent, selecting.backgroundColor)
        else selecting
    Row(verticalAlignment = Alignment.CenterVertically) {
        EditorIcon(CapIcons.Close, stringResource(R.string.words_cancel), true, words::cancelFix)
        CompositionLocalProvider(LocalTextSelectionColors provides colors) {
            BasicTextField(
                state = typed,
                modifier =
                    Modifier.weight(1f)
                        .padding(horizontal = 8.dp)
                        .clip(RoundedCornerShape(12.dp))
                        .background(CapTheme.colors.selectedTray)
                        .padding(horizontal = 16.dp, vertical = 12.dp)
                        .focusRequester(focus)
                        .semantics { contentDescription = label }
                        .testTag("words-fix-field"),
                lineLimits = TextFieldLineLimits.SingleLine,
                textStyle = CapType.reading.copy(color = Color.White),
                cursorBrush = SolidColor(CapTheme.colors.link),
                keyboardOptions =
                    KeyboardOptions(
                        capitalization = KeyboardCapitalization.None,
                        imeAction = ImeAction.Done,
                    ),
                onKeyboardAction = { if (changed) words.fix(text, false) else words.cancelFix() },
            )
        }
        EditorAction(
            stringResource(R.string.words_fix),
            { words.fix(text, false) },
            Modifier.testTag("words-fix-one"),
            enabled = changed,
            background = CapTheme.colors.action,
        )
    }
    if (same > 1) {
        EditorAction(
            pluralStringResource(R.plurals.words_fix_all, same, same),
            { words.fix(text, true) },
            Modifier.align(Alignment.End).testTag("words-fix-all"),
            enabled = changed,
            foreground = CapTheme.colors.link,
        )
    }
}

private fun seconds(resources: Resources, value: Double): String {
    val rounded = (value * 10).roundToInt() / 10.0
    return resources.getQuantityString(
        R.plurals.words_seconds,
        if (rounded == 1.0) 1 else 2,
        String.format(Locale.getDefault(), "%.1f", rounded),
    )
}

private const val WORTH_SAYING = 60L
private const val BAR_OUT = 70
private const val BAR_IN = 130
private val SIDE = 20.dp
