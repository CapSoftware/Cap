package so.cap.mobile.designsystem

import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.BottomSheetDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.ModalBottomSheetProperties
import androidx.compose.material3.SheetState
import androidx.compose.material3.SheetValue
import androidx.compose.material3.Text
import androidx.compose.material3.rememberBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.view.WindowCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import so.cap.mobile.R

enum class CapSheetDetents {
    Fit,
    HalfAndFull,
}

@OptIn(ExperimentalMaterial3Api::class)
class CapSheetScope
internal constructor(
    column: ColumnScope,
    private val state: SheetState,
    private val scope: CoroutineScope,
    private val onDismiss: () -> Unit,
) : ColumnScope by column {
    // Removing the sheet from the composition skips its exit, so a row that closes it goes
    // through here and acts once the sheet has left the screen.
    fun close(then: () -> Unit = {}) {
        scope.launch {
            state.hide()
            onDismiss()
            then()
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CapSheet(
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    title: String? = null,
    detents: CapSheetDetents = CapSheetDetents.Fit,
    dismissible: Boolean = true,
    scrollable: Boolean = true,
    // Off for a sheet with nothing to type in, so a keyboard opened over it leaves it in place.
    typing: Boolean = true,
    closeLabel: String? = stringResource(R.string.action_done),
    contentPadding: PaddingValues = PaddingValues(horizontal = CapTheme.compactMargin),
    action: (@Composable CapSheetScope.() -> Unit)? = null,
    content: @Composable CapSheetScope.() -> Unit,
) {
    val canDismiss by rememberUpdatedState(dismissible)
    val state =
        rememberBottomSheetState(
            initialValue = SheetValue.Hidden,
            enabledValues =
                if (detents == CapSheetDetents.Fit) setOf(SheetValue.Hidden, SheetValue.Expanded)
                else setOf(SheetValue.Hidden, SheetValue.PartiallyExpanded, SheetValue.Expanded),
            confirmValueChange = { it != SheetValue.Hidden || canDismiss },
        )
    val scope = rememberCoroutineScope()
    val ground = LocalStatusBarGround.current
    val place = remember { StatusBarGround.Sheet() }
    DisposableEffect(ground, place) {
        ground?.open(place)
        onDispose { ground?.close(place) }
    }
    val lightBehind = ground?.isLightUnder(place) ?: windowSetsLightStatusBar()
    val statusBar = WindowInsets.statusBars.getTop(LocalDensity.current)
    val underStatusBar by
        remember(state, statusBar) {
            derivedStateOf { state.top()?.let { it < statusBar / 2f } == true }
        }
    val window = LocalWindowInfo.current
    ToastEdge(isSheet = true) {
        state.top()?.let { Rect(0f, it, window.containerSize.width.toFloat(), Float.MAX_VALUE) }
    }
    CapRaisedTheme {
        val colors = CapTheme.colors
        val lightAtTop = if (underStatusBar) !colors.isDark else null
        SideEffect { place.isLight = lightAtTop }
        ModalBottomSheet(
            onDismissRequest = { if (canDismiss) onDismiss() },
            modifier = modifier,
            sheetState = state,
            shape =
                RoundedCornerShape(
                    topStart = CapTheme.sheetRadius,
                    topEnd = CapTheme.sheetRadius,
                ),
            containerColor = colors.canvas,
            contentColor = colors.onCanvas,
            scrimColor = colors.scrim,
            dragHandle = null,
            contentWindowInsets = {
                if (typing) BottomSheetDefaults.modalWindowInsets
                else
                    WindowInsets.systemBars
                        .union(WindowInsets.displayCutout)
                        .only(WindowInsetsSides.Vertical)
            },
            properties =
                ModalBottomSheetProperties(
                    isAppearanceLightStatusBars = lightAtTop ?: lightBehind,
                    isAppearanceLightNavigationBars = !colors.isDark,
                    shouldDismissOnBackPress = dismissible,
                ),
        ) {
            val sheet = remember(this, state) { CapSheetScope(this, state, scope, onDismiss) }
            Grabber()
            if (title != null || action != null) {
                Row(
                    modifier =
                        Modifier.fillMaxWidth()
                            .defaultMinSize(minHeight = CapTheme.touchTarget)
                            .padding(start = CapTheme.compactMargin, end = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = title.orEmpty(),
                        modifier = Modifier.weight(1f).semantics { heading() },
                        style = CapType.heading,
                        maxLines = 4,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (action != null) {
                        sheet.action()
                    } else if (closeLabel != null) {
                        CapButton(
                            text = closeLabel,
                            onClick = { sheet.close() },
                            style = CapButtonStyle.Plain,
                            size = CapButtonSize.Medium,
                            enabled = dismissible,
                        )
                    }
                }
            }
            val scroll = rememberScrollState()
            Column(
                modifier =
                    Modifier.fillMaxWidth()
                        .weight(1f, fill = false)
                        .then(
                            if (scrollable) Modifier.fadingTop(scroll).verticalScroll(scroll)
                            else Modifier
                        )
                        .padding(contentPadding)
                        .padding(top = 8.dp, bottom = 20.dp)
            ) {
                val body = remember(this, state) { CapSheetScope(this, state, scope, onDismiss) }
                body.content()
            }
        }
    }
}

// A restored sheet is open before it has been laid out, and has no place until then.
@OptIn(ExperimentalMaterial3Api::class)
private fun SheetState.top(): Float? =
    try {
        requireOffset()
    } catch (_: IllegalStateException) {
        null
    }

@Composable
private fun windowSetsLightStatusBar(): Boolean {
    val window = LocalActivity.current?.window ?: return !CapTheme.isDark
    return WindowCompat.getInsetsController(window, window.decorView).isAppearanceLightStatusBars
}

@Composable
private fun ColumnScope.Grabber() {
    Box(
        Modifier.align(Alignment.CenterHorizontally)
            .padding(top = 8.dp, bottom = 8.dp)
            .size(width = 36.dp, height = 4.dp)
            .background(CapTheme.colors.mutedControl, CircleShape)
    )
}
