package so.cap.mobile.features.record

import android.content.Context
import android.content.Intent
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.SizeTransform
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.InputTransformation
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.selectAll
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.style.LineBreak
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import so.cap.kit.CapSummary
import so.cap.mobile.R
import so.cap.mobile.app.RecentRecording
import so.cap.mobile.app.RecentStatus
import so.cap.mobile.app.RecordingCoordinator
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalImageLoader
import so.cap.mobile.designsystem.capShared
import so.cap.mobile.designsystem.rememberCapHaptics
import so.cap.mobile.features.cap.keepRecorded
import so.cap.mobile.services.message

/** A finished recording, told with the same dial, strip and button that made it. */
internal class RecorderResult(
    val form: StageForm,
    val clock: DialClock,
    val aspect: Float?,
    val primary: RecorderAction,
    val choices: RecorderChoices,
    val picture: @Composable (Modifier) -> Unit,
    val info: @Composable () -> Unit,
)

@Composable
internal fun rememberResult(
    item: RecentRecording,
    coordinator: RecordingCoordinator,
    dial: DialState,
    onOpenCap: (String) -> Unit,
    onRecordAnother: () -> Unit,
    onDiscard: (jobId: String) -> Unit,
): RecorderResult {
    val context = LocalContext.current
    val haptics = rememberCapHaptics()
    val images = LocalImageLoader.current
    val picture by rememberRecordingPicture(coordinator.recordings, item.jobId)
    val cap = coordinator.capOf(item)
    val status = item.status
    val failed = status is RecentStatus.Failed
    val ready = status == RecentStatus.Ready
    val waiting by
        remember(coordinator, item.jobId) {
                coordinator.recordings
                    .transfer(item.jobId)
                    .map { it.waitingForNetwork }
                    .distinctUntilChanged()
            }
            .collectAsState(false)
    var opened by remember(item.jobId) { mutableStateOf(status !is RecentStatus.Uploading) }
    LaunchedEffect(item.jobId, status is RecentStatus.Uploading) {
        if (status is RecentStatus.Uploading) {
            opened = false
        } else if (!opened) {
            // The rim fills to the end before it lets go, or a quick upload would look skipped.
            if (ready) snapshotFlow { dial.filled }.first { it > .985f }
            if (ready) haptics.confirm()
            opened = true
        }
    }
    var discarding by rememberSaveable(item.jobId) { mutableStateOf(false) }
    if (discarding) {
        DiscardRecordingSheet(
            stringResource(R.string.discard_failed_warning),
            onDismiss = { discarding = false },
            onDiscard = { onDiscard(item.jobId) },
        )
    }
    val share = stringResource(R.string.after_share_link)
    val copied = item.linkCopied
    val copy = stringResource(if (copied) R.string.after_copied else R.string.upload_copy_link)
    val openLabel = stringResource(R.string.after_open)
    val openDescription = stringResource(R.string.after_open_cap)
    val again = stringResource(R.string.record_again)
    val another = stringResource(R.string.after_record_another)
    val anotherChoice =
        RecorderChoice(
            "again",
            again,
            CapIcons.Record,
            description = another,
            tag = "afterRecordAnother",
            onClick = onRecordAnother,
        )
    val rescue = if (failed) rescueActions(item, coordinator) else emptyList()
    return RecorderResult(
        form = if (opened) StageForm.Picture else StageForm.Ring,
        clock =
            DialClock.Filling(
                (item.durationSeconds ?: 0.0).toLong(),
                when (status) {
                    is RecentStatus.Uploading -> status.fraction.toFloat().coerceIn(0f, 1f)
                    RecentStatus.Ready -> 1f
                    is RecentStatus.Failed -> 0f
                },
            ),
        aspect = picture?.image?.let { it.width / it.height.toFloat() },
        primary =
            if (failed) {
                rescue.first().asAction()
            } else {
                RecorderAction(
                    share,
                    ActionGlyph.Icon(CapIcons.Share),
                    ActionTone.Go,
                    enabled = item.shareUrl != null,
                    tag = "afterShare",
                ) {
                    context.share(item)
                }
            },
        choices =
            RecorderChoices(
                if (failed) "after-failed" else "after",
                if (failed) {
                    listOfNotNull(
                        RecorderChoice(
                            "discard",
                            stringResource(R.string.recorder_discard),
                            CapIcons.Delete,
                            description = stringResource(R.string.discard_failed_recording),
                            tag = "afterDiscard",
                        ) {
                            discarding = true
                        },
                        rescue.getOrNull(1),
                        anotherChoice,
                    )
                } else {
                    listOf(
                        RecorderChoice(
                            "copy",
                            copy,
                            if (copied) CapIcons.Check else CapIcons.Copy,
                            enabled = item.shareUrl != null,
                            tag = "afterCopy",
                        ) {
                            haptics.confirm()
                            coordinator.copyLink(item)
                        },
                        anotherChoice,
                        RecorderChoice(
                            "open",
                            openLabel,
                            CapIcons.Play,
                            enabled = item.capId != null,
                            description = openDescription,
                            tag = "afterOpenCap",
                        ) {
                            item.capId?.let { id ->
                                picture?.image?.let { images?.keepRecorded(id, it) }
                                onOpenCap(id)
                            }
                        },
                    )
                },
            ),
        picture = { modifier ->
            // The same key as every other place a Cap is opened from: the picture becomes the
            // player.
            val shared =
                item.capId?.let { modifier.capShared("cap-thumb-$it", RoundedCornerShape(20.dp)) }
            RecordingPicture(picture, cap, shared ?: modifier)
        },
        info = {
            ResultInfo(
                item,
                cap,
                cap?.title ?: item.title.orEmpty(),
                editable = item.capId != null && !failed,
                waiting = waiting,
                onRename = coordinator::renameAfter,
            )
        },
    )
}

private fun RecordingCoordinator.capOf(item: RecentRecording): CapSummary? {
    val session = session ?: return null
    val key = session.currentLibraryKey ?: return null
    return item.capId?.let { id -> session.library(key).caps.firstOrNull { it.id == id } }
}

private fun CapSummary?.reach(): Int =
    when {
        this == null -> R.string.after_live_unknown
        isPublic && !isProtected && linkRestricted != true -> R.string.after_live
        else -> R.string.after_live_private
    }

private fun Context.share(item: RecentRecording) {
    val send =
        Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, item.shareUrl)
    startActivity(Intent.createChooser(send, null))
}

@Composable
private fun ResultInfo(
    item: RecentRecording,
    cap: CapSummary?,
    title: String,
    editable: Boolean,
    waiting: Boolean,
    onRename: (String) -> Unit,
) {
    val colors = CapTheme.colors
    val online by rememberOnline()
    Column(
        Modifier.fillMaxWidth().padding(horizontal = CapTheme.pageMargin).padding(bottom = 10.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        if (item.status is RecentStatus.Failed) {
            Row(
                Modifier.heightIn(min = 40.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(
                    painterResource(CapIcons.Warning),
                    null,
                    Modifier.size(20.dp),
                    colors.onCanvas,
                )
                Text(
                    stringResource(R.string.after_not_uploaded),
                    style = resultTitle(),
                    color = colors.onCanvas,
                )
            }
        } else {
            TitleField(title, editable, onRename)
        }
        item.cut?.let { cut ->
            Text(
                cut.message(LocalResources.current, item.durationSeconds ?: 0.0),
                style = CapType.bodyText,
                color = colors.onCanvas,
                textAlign = TextAlign.Center,
                modifier = Modifier.padding(bottom = 4.dp).testTag("afterCut"),
            )
        }
        val status = item.status
        val line =
            when {
                status is RecentStatus.Failed -> status.message
                status == RecentStatus.Ready -> stringResource(cap.reach())
                !online || waiting -> stringResource(R.string.after_offline)
                item.shareUrl == null -> stringResource(R.string.after_uploading_waiting)
                else ->
                    stringResource(
                        R.string.after_uploading_percent,
                        ((status as RecentStatus.Uploading).fraction * 100).roundToInt(),
                    )
            }
        Row(
            Modifier.heightIn(min = 24.dp).semantics { liveRegion = LiveRegionMode.Polite },
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            AnimatedContent(
                line,
                transitionSpec = {
                    fadeIn(CapMotion.fade()) togetherWith
                        fadeOut(CapMotion.fade()) using
                        SizeTransform(clip = false)
                },
                label = "after-line",
            ) {
                Text(
                    it,
                    style = CapType.bodyText,
                    color = colors.onCanvasSecondary,
                    textAlign = TextAlign.Center,
                    modifier = Modifier.testTag("afterStatus"),
                )
            }
        }
        if (status is RecentStatus.Failed) {
            if (item.durationSeconds == null) {
                Text(
                    stringResource(R.string.record_after_missing_data),
                    style = CapType.secondary,
                    color = colors.onCanvasSecondary,
                    textAlign = TextAlign.Center,
                )
            }
        } else if (item.shareUrl != null) {
            Text(
                item.shareUrl.removePrefix("https://"),
                style = CapType.control,
                color = colors.link,
                maxLines = 1,
                overflow = TextOverflow.MiddleEllipsis,
                modifier = Modifier.testTag("afterShareUrl"),
            )
        }
    }
}

private fun resultTitle() = CapType.panelHeading.copy(fontSize = CapType.control.fontSize * 1.375f)

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun TitleField(title: String, editable: Boolean, onRename: (String) -> Unit) {
    val colors = CapTheme.colors
    val focus = LocalFocusManager.current
    val requester = remember { FocusRequester() }
    val draft = rememberTextFieldState(title)
    var focused by remember { mutableStateOf(false) }
    val rename = stringResource(R.string.after_rename)
    LaunchedEffect(title) { if (!focused) draft.setTextAndPlaceCursorAtEnd(title) }
    // Putting the keyboard away is being done, and so is Enter on a real one.
    val keyboard = WindowInsets.isImeVisible
    var typing by remember { mutableStateOf(false) }
    LaunchedEffect(focused, keyboard) {
        if (typing && focused && !keyboard) focus.clearFocus()
        typing = focused && keyboard
    }
    fun save() {
        val wanted = draft.text.toString().trim()
        if (wanted.isEmpty()) draft.setTextAndPlaceCursorAtEnd(title)
        else if (wanted != title) onRename(wanted)
    }
    // A tap would put the cursor in the middle of the old name, which is what someone renaming
    // wants to replace, so the first tap goes to the row and selects all of it.
    var lines by remember { mutableStateOf<TextLayoutResult?>(null) }
    Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
        BasicTextField(
            draft,
            enabled = editable,
            onTextLayout = { result -> lines = result() },
            inputTransformation = OneLine,
            lineLimits = TextFieldLineLimits.MultiLine(maxHeightInLines = TITLE_LINES),
            textStyle =
                resultTitle()
                    .merge(
                        TextStyle(
                            color = colors.onCanvas,
                            textAlign = TextAlign.Center,
                            lineBreak = LineBreak.Heading,
                        )
                    ),
            cursorBrush = SolidColor(colors.link),
            keyboardOptions =
                KeyboardOptions(
                    capitalization = KeyboardCapitalization.Sentences,
                    imeAction = ImeAction.Done,
                ),
            onKeyboardAction = { focus.clearFocus() },
            modifier =
                Modifier.fillMaxWidth()
                    .padding(horizontal = 26.dp)
                    .focusRequester(requester)
                    .onPreviewKeyEvent {
                        val enter = it.key == Key.Enter || it.key == Key.NumPadEnter
                        if (enter && it.type == KeyEventType.KeyDown) focus.clearFocus()
                        enter
                    }
                    .testTag("afterRename")
                    .semantics { if (editable) contentDescription = rename }
                    .onFocusChanged {
                        if (focused && !it.isFocused) save()
                        if (!focused && it.isFocused) draft.edit { selectAll() }
                        focused = it.isFocused
                    },
            decorator = { field ->
                Box(
                    Modifier.fillMaxWidth().heightIn(min = 40.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    field()
                }
            },
        )
        if (editable && !focused) {
            Icon(
                painterResource(CapIcons.Edit),
                null,
                Modifier.matchParentSize().behindTheLastWord { lines },
                tint = colors.onCanvasSecondary,
            )
        }
        if (editable && !focused) {
            Box(
                Modifier.matchParentSize()
                    .clearAndSetSemantics {}
                    .clickable(
                        remember { MutableInteractionSource() },
                        indication = null,
                    ) {
                        requester.requestFocus()
                    }
            )
        }
    }
}

/** The name stays in the middle of the page; the pencil hangs on its end, on whatever line. */
private fun Modifier.behindTheLastWord(lines: () -> TextLayoutResult?): Modifier =
    layout { measurable, constraints ->
        val side = 18.dp.roundToPx()
        val icon = measurable.measure(Constraints.fixed(side, side))
        layout(constraints.maxWidth, constraints.maxHeight) {
            val text = lines() ?: return@layout
            val last = text.lineCount - 1
            val left = (constraints.maxWidth - text.size.width) / 2f
            val top = (constraints.maxHeight - text.size.height) / 2f
            val middle = (text.getLineTop(last) + text.getLineBottom(last)) / 2f
            icon.place(
                (left + text.getLineRight(last) + 6.dp.toPx()).roundToInt(),
                (top + middle - side / 2f).roundToInt(),
            )
        }
    }

/** It wraps to fit, but a name has no line breaks of its own. */
private val OneLine = InputTransformation {
    val text = asCharSequence()
    for (index in text.length - 1 downTo 0) {
        if (text[index] == '\n') replace(index, index + 1, " ")
    }
}

private const val TITLE_LINES = 3

@Composable
internal fun rememberOnline(): State<Boolean> {
    val context = LocalContext.current.applicationContext
    val manager = remember(context) { context.getSystemService(ConnectivityManager::class.java) }
    val online = remember(manager) { mutableStateOf(manager.connected()) }
    DisposableEffect(manager) {
        val callback =
            object : ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: Network) {
                    online.value = true
                }

                override fun onLost(network: Network) {
                    online.value = false
                }
            }
        manager.registerDefaultNetworkCallback(callback)
        onDispose { manager.unregisterNetworkCallback(callback) }
    }
    return online
}

private fun ConnectivityManager.connected(): Boolean =
    getNetworkCapabilities(activeNetwork)
        ?.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) == true

internal fun formatDuration(seconds: Double): String = recordingClock(seconds.toLong())
