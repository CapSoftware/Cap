package so.cap.mobile.features.studio

import android.text.format.Formatter
import androidx.annotation.StringRes
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.ProgressBarRangeInfo
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.progressBarRangeInfo
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import java.util.Locale
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import so.cap.kit.CapFormat
import so.cap.kit.reframed
import so.cap.mobile.R
import so.cap.mobile.app.UploadPhase
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapIconButton
import so.cap.mobile.designsystem.CapIcons
import so.cap.mobile.designsystem.CapMotion
import so.cap.mobile.designsystem.CapSegmented
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit
import so.cap.mobile.designsystem.rememberCapHaptics

/** What the export sheet asks for. Once a video is made, a link and a copy need no new export. */
class ExportActions(
    val onExport: (ExportDestination) -> Unit,
    val onLink: () -> Unit,
    val onSave: () -> Unit,
    val onCopyLink: () -> Unit,
    val onShare: () -> Unit,
)

/** The red hand over the picture: how far the export is, and how much of it is on show. */
class ExportSweep {
    val made = Animatable(0f)
    val shown = Animatable(0f)
}

@Composable
internal fun rememberExportSweep(export: StudioExportModel): ExportSweep {
    val sweep = remember(export) { ExportSweep() }
    LaunchedEffect(sweep, export.stage) {
        when (export.stage) {
            StudioExportModel.Stage.CHOOSING -> sweep.shown.animateTo(0f, CapMotion.fade())
            StudioExportModel.Stage.EXPORTING -> {
                sweep.made.snapTo(0f)
                coroutineScope {
                    launch { sweep.shown.animateTo(1f, CapMotion.fade()) }
                    snapshotFlow { export.progress?.fraction ?: 1f }
                        .collectLatest { sweep.made.animateTo(it, CapMotion.gentle()) }
                }
            }
            StudioExportModel.Stage.DONE -> {
                if (sweep.shown.value > 0f) sweep.made.animateTo(1f, CapMotion.smooth())
                sweep.shown.animateTo(0f, CapMotion.fade())
            }
        }
    }
    return sweep
}

/**
 * The whole export under the picture: what to make and where it goes, how far it is, the result.
 */
@Composable
internal fun StudioExportSheet(
    model: StudioEditorModel,
    exports: StudioExportModel,
    stills: StudioStills,
    actions: ExportActions,
    modifier: Modifier = Modifier,
    failure: String? = null,
) {
    val haptics = rememberCapHaptics()
    val title = stringResource(R.string.export_title)
    LaunchedEffect(exports.stage) {
        if (exports.stage == StudioExportModel.Stage.DONE) haptics.confirm()
    }
    AnimatedContent(
        exports.stage,
        modifier.semantics { paneTitle = title },
        transitionSpec = { fadeIn(CapMotion.fade()) togetherWith fadeOut(CapMotion.fade()) },
        label = "studio export",
    ) { stage ->
        when (stage) {
            StudioExportModel.Stage.CHOOSING -> Choosing(model, exports, stills, actions, failure)
            StudioExportModel.Stage.EXPORTING -> Exporting(exports)
            StudioExportModel.Stage.DONE -> Finished(model, exports, actions)
        }
    }
}

@Composable
private fun Choosing(
    model: StudioEditorModel,
    exports: StudioExportModel,
    stills: StudioStills,
    actions: ExportActions,
    failure: String?,
) {
    val context = LocalContext.current
    Column(Modifier.fillMaxSize()) {
        BoxWithConstraints(Modifier.weight(1f)) {
            val size = exports.sizes[exports.quality].takeIf { headerSizes(maxWidth) == null }
            val fontScale = LocalDensity.current.fontScale.coerceAtLeast(1f)
            val above = if (size == null) 0.dp else 28.dp * fontScale
            val strip =
                (maxHeight - above).coerceIn(
                    46.dp + 22.dp * fontScale,
                    if (maxHeight < 360.dp) 200.dp else maxHeight,
                )
            Column(
                Modifier.fillMaxSize().verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.Center,
            ) {
                if (size != null)
                    Text(
                        Formatter.formatShortFileSize(context, size.bytes).let {
                            if (size.exact) it else stringResource(R.string.export_size, it)
                        },
                        Modifier.padding(horizontal = 20.dp).testTag("export-size"),
                        style = CapType.secondary,
                        color = CapTheme.colors.onCanvasSecondary,
                    )
                if (failure != null)
                    Text(
                        failure,
                        Modifier.padding(horizontal = 20.dp)
                            .padding(bottom = 8.dp)
                            .semantics { liveRegion = LiveRegionMode.Polite }
                            .testTag("export-failure"),
                        style = CapType.secondary,
                        color = CapTheme.colors.warning,
                    )
                Shapes(model, exports, stills, Modifier.height(strip))
            }
        }
        Row(
            Modifier.fillMaxWidth()
                .padding(horizontal = 20.dp, vertical = 12.dp)
                .height(IntrinsicSize.Max),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            CapButton(
                stringResource(R.string.export_save),
                { actions.onExport(ExportDestination.PHONE) },
                Modifier.weight(1f).fillMaxHeight().testTag("export-save"),
                if (exports.canLink) CapButtonStyle.Quiet else CapButtonStyle.Primary,
            )
            if (exports.canLink)
                CapButton(
                    stringResource(R.string.export_link),
                    { actions.onExport(ExportDestination.LINK) },
                    Modifier.weight(1f).fillMaxHeight().testTag("export-link"),
                )
        }
    }
}

@Composable
private fun Shapes(
    model: StudioEditorModel,
    exports: StudioExportModel,
    stills: StudioStills,
    modifier: Modifier,
) {
    val project = model.project
    MiniatureStrip(
        ExportFormat.entries.map { format ->
            MiniatureChoice(
                stringResource(format.label),
                format.aspects.map { project.reframed(it) },
                format == exports.format,
                "export-shape-${format.name.lowercase(Locale.ROOT)}",
            ) {
                exports.choose(format)
            }
        },
        stills,
        modifier,
    )
}

/**
 * How a guessed file size is written beside each quality so that both fit in a header [width] wide.
 * If nothing fits, only the chosen one is shown, in the sheet. The sizes themselves come later, so
 * this asks for the widest.
 */
@Composable
@StringRes
internal fun headerSizes(width: Dp): Int? {
    val resources = LocalResources.current
    val size = Formatter.formatShortFileSize(LocalContext.current, WIDEST_SIZE)
    val measurer = rememberTextMeasurer()
    val style = CapType.secondary.copy(fontWeight = CapType.control.fontWeight)
    val each = (width - BESIDE_SIZES) / ExportQuality.entries.size - BESIDE_SIZE
    val room = with(LocalDensity.current) { each.toPx() }
    fun fits(@StringRes guessed: Int) =
        ExportQuality.entries.all { quality ->
            val name = resources.getString(guessed, resources.getString(quality.label), size)
            measurer.measure(name, style, maxLines = 1).size.width <= room
        }
    return when {
        fits(R.string.export_quality_size) -> R.string.export_quality_size
        fits(R.string.export_quality_size_short) -> R.string.export_quality_size_short
        else -> null
    }
}

@Composable
internal fun ExportQualityChoice(
    exports: StudioExportModel,
    @StringRes guessed: Int?,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    LaunchedEffect(exports.format, exports.project) { exports.measure() }
    CapSegmented(
        ExportQuality.entries,
        exports.quality,
        exports::choose,
        modifier.testTag("export-quality"),
        role = Role.RadioButton,
    ) { quality ->
        val name = stringResource(quality.label)
        val size = exports.sizes[quality]
        if (size == null || guessed == null) name
        else
            stringResource(
                if (size.exact) R.string.export_quality_exact_size else guessed,
                name,
                Formatter.formatShortFileSize(context, size.bytes),
            )
    }
}

@Composable
private fun Exporting(exports: StudioExportModel) {
    val progress = exports.progress ?: return
    val whole = ((progress.index + progress.fraction) / progress.files.size).coerceIn(0f, 1f)
    Row(
        Modifier.fillMaxSize().padding(start = 20.dp, end = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(
            Modifier.weight(1f)
                .semantics(mergeDescendants = true) {
                    progressBarRangeInfo = ProgressBarRangeInfo(whole, 0f..1f)
                }
                .testTag("export-progress"),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(
                stringResource(R.string.export_percent, (whole * 100).toInt()),
                Modifier.testTag("export-percent"),
                style = CapType.mediaTime.monospacedDigit(),
                color = CapTheme.colors.onCanvas,
            )
            Text(
                if (progress.files.size > 1)
                    stringResource(
                        R.string.export_which,
                        stringResource(ExportFormat.of(progress.files[progress.index]).label),
                        progress.index + 1,
                        progress.files.size,
                    )
                else exportTimeLeft(LocalResources.current, progress.remaining),
                style = CapType.secondary,
                color = CapTheme.colors.onCanvasSecondary,
            )
        }
        CapButton(
            stringResource(R.string.export_stop),
            exports::cancel,
            Modifier.testTag("export-stop"),
            CapButtonStyle.Plain,
            CapButtonSize.Medium,
        )
    }
}

private class Outcome(val title: String, val detail: String, val wrong: Boolean = false)

@Composable
private fun outcome(model: StudioEditorModel, exports: StudioExportModel): Outcome {
    val context = LocalContext.current
    val bytes by
        produceState(0L, exports.files) {
            value = withContext(Dispatchers.IO) { exports.files.sumOf { it.length() } }
        }
    val time = CapFormat.timestamp(model.timeline.outputDuration)
    val made =
        if (bytes == 0L) time
        else
            stringResource(
                R.string.export_made,
                time,
                Formatter.formatShortFileSize(context, bytes),
            )
    val upload = exports.upload
    val saved = exports.saved
    if (upload != null) {
        // That it was copied is said by Android itself, or by a toast where Android doesn't.
        val ready = stringResource(R.string.export_link_ready)
        return when (val phase = upload.phase) {
            UploadPhase.Preparing -> Outcome(stringResource(R.string.export_link_making), made)
            is UploadPhase.Uploading ->
                Outcome(
                    ready,
                    stringResource(
                        R.string.export_link_uploading,
                        (phase.fraction * 100).toInt(),
                    ),
                )
            UploadPhase.Finishing -> Outcome(ready, stringResource(R.string.export_link_finishing))
            is UploadPhase.Done -> Outcome(ready, stringResource(R.string.export_link_done))
            is UploadPhase.Failed ->
                Outcome(stringResource(R.string.export_link_stopped), phase.message, true)
        }
    }
    if (saved != null)
        return when {
            saved.count == saved.total ->
                Outcome(
                    stringResource(R.string.export_saved),
                    stringResource(R.string.export_place),
                )
            saved.count == 0 -> Outcome(stringResource(R.string.export_save_failed), made, true)
            else ->
                Outcome(
                    pluralStringResource(
                        R.plurals.export_saved_some,
                        saved.total,
                        saved.count,
                        saved.total,
                    ),
                    made,
                    true,
                )
        }
    return Outcome(stringResource(R.string.export_ready), made)
}

@Composable
private fun Finished(
    model: StudioEditorModel,
    exports: StudioExportModel,
    actions: ExportActions,
) {
    val outcome = outcome(model, exports)
    val upload = exports.upload
    DisposableEffect(upload) {
        upload?.isWatched = true
        onDispose { upload?.isWatched = false }
    }
    val kept = exports.saved?.let { it.count == it.total } == true
    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(horizontal = 20.dp),
        verticalArrangement = Arrangement.SpaceEvenly,
    ) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(
                Modifier.weight(1f)
                    .semantics(mergeDescendants = true) { liveRegion = LiveRegionMode.Polite }
                    .testTag("export-outcome"),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    outcome.title,
                    Modifier.semantics { heading() },
                    style = CapType.heading,
                    color = CapTheme.colors.onCanvas,
                )
                Text(
                    outcome.detail,
                    style = CapType.secondary.monospacedDigit(),
                    color =
                        if (outcome.wrong) CapTheme.colors.warning
                        else CapTheme.colors.onCanvasSecondary,
                )
            }
            CapButton(
                stringResource(R.string.cap_done),
                exports::dismiss,
                Modifier.testTag("export-done"),
                CapButtonStyle.Plain,
                CapButtonSize.Medium,
            )
        }
        Row(
            Modifier.fillMaxWidth().padding(vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            CapIconButton(
                CapIcons.Share,
                stringResource(R.string.export_share),
                actions.onShare,
                Modifier.testTag("export-share"),
            )
            if (!kept)
                CapButton(
                    stringResource(R.string.export_save),
                    actions.onSave,
                    Modifier.weight(1f).testTag("export-save"),
                    if (exports.canLink) CapButtonStyle.Quiet else CapButtonStyle.Primary,
                )
            if (exports.canLink)
                when {
                    upload == null ->
                        CapButton(
                            stringResource(R.string.export_link),
                            actions.onLink,
                            Modifier.weight(1f).testTag("export-link"),
                        )
                    upload.phase is UploadPhase.Failed ->
                        CapButton(
                            stringResource(R.string.editor_retry),
                            actions.onLink,
                            Modifier.weight(1f).testTag("export-link"),
                        )
                    else ->
                        CapButton(
                            stringResource(R.string.export_copy_link),
                            actions.onCopyLink,
                            Modifier.weight(1f).testTag("export-copy"),
                            enabled = upload.shareUrl != null,
                        )
                }
        }
    }
}

private const val WIDEST_SIZE = 900_000L

// The way back and the space around the choice, and the space around each name in it.
private val BESIDE_SIZES = 72.dp
private val BESIDE_SIZE = 12.dp
