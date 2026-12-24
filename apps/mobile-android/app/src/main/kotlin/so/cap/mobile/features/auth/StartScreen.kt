package so.cap.mobile.features.auth

import androidx.activity.compose.BackHandler
import androidx.activity.compose.ReportDrawn
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.union
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapButton
import so.cap.mobile.designsystem.CapButtonSize
import so.cap.mobile.designsystem.CapButtonStyle
import so.cap.mobile.designsystem.CapSpinner
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.openInAppBrowser
import so.cap.mobile.features.auth.SignInModel.Activity
import so.cap.mobile.features.launch.LaunchFlight
import so.cap.mobile.features.launch.LaunchLockup

@Composable
internal fun StartScreen(
    model: SignInModel,
    notice: String?,
    beside: Boolean,
    onProvider: (String) -> Unit,
) {
    val waiting = model.activity is Activity.Provider
    BackHandler(waiting) { model.cancelProvider() }
    ReportDrawn()
    val words =
        @Composable {
            Column(Modifier.fillMaxWidth().padding(horizontal = CapTheme.compactMargin)) {
                Text(
                    stringResource(R.string.sign_in_title),
                    Modifier.semantics { heading() },
                    style = CapType.opening,
                    color = CapTheme.colors.onCanvas,
                )
                SignInStatusLine(startStatus(model, notice), Modifier.padding(top = 10.dp))
            }
        }
    val actions =
        @Composable {
            Column(
                Modifier.padding(horizontal = CapTheme.compactMargin).padding(top = 14.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                StartActions(model, waiting, onProvider)
                Legal()
            }
        }
    if (beside) {
        Box(
            Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing),
            contentAlignment = Alignment.Center,
        ) {
            Column(Modifier.widthIn(max = PAGE_WIDTH).verticalScroll(rememberScrollState())) {
                words()
                actions()
            }
        }
    } else {
        StartPage(words, actions)
    }
}

/** What Cap does, beside the sign-in it belongs to. It gives way to the keyboard. */
@Composable
internal fun HeroBesideSignIn(modifier: Modifier = Modifier) {
    Column(
        modifier.windowInsetsPadding(WindowInsets.safeDrawing),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Lockup(Modifier.widthIn(max = PAGE_WIDTH).fillMaxWidth())
        Box(
            Modifier.fillMaxWidth().weight(1f).padding(horizontal = 32.dp).padding(bottom = 32.dp),
            contentAlignment = Alignment.Center,
        ) {
            SignInHero(Modifier.heightIn(max = LARGEST_DIAL_BESIDE).fillMaxSize())
        }
    }
}

@Composable
private fun StartActions(model: SignInModel, waiting: Boolean, onProvider: (String) -> Unit) {
    val leading = leadingMethod(model.lastMethod, model.config)
    val other = otherMethod(leading, model.config)
    val open = { method: String ->
        if (method == SignInModel.EMAIL) model.showEmail() else onProvider(method)
    }
    val busy =
        when {
            model.activity == null -> null
            waiting -> R.string.sign_in_waiting
            else -> R.string.sign_in_saving
        }
    if (leading == SignInModel.GOOGLE) {
        GoogleButton({ open(leading) }, leading = true, busy = busy)
    } else if (busy != null) {
        BusyButton(busy)
    } else {
        CapButton(
            stringResource(continueWith(leading)),
            { open(leading) },
            Modifier.fillMaxWidth(),
        )
    }
    when {
        waiting ->
            CapButton(
                stringResource(R.string.sign_in_cancel),
                model::cancelProvider,
                Modifier.fillMaxWidth(),
                style = CapButtonStyle.Quiet,
            )
        other == SignInModel.GOOGLE -> GoogleButton({ open(other) }, enabled = busy == null)
        other != null ->
            CapButton(
                stringResource(continueWith(other)),
                { open(other) },
                Modifier.fillMaxWidth(),
                style = CapButtonStyle.Quiet,
                enabled = busy == null,
            )
    }
}

/** Keeps the button's place and colour while the thing it started is under way. */
@Composable
internal fun BusyButton(text: Int, modifier: Modifier = Modifier) {
    CapButton(
        onClick = {},
        modifier = modifier.fillMaxWidth(),
        enabled = false,
        dimmed = false,
    ) {
        CapSpinner()
        Text(stringResource(text))
    }
}

/**
 * The recorder's dial takes whatever height the words and buttons leave it. When that is too little
 * to read, the words and buttons have the screen to themselves. On a screen taller than all of it,
 * the dial, the words and the buttons stay together in the middle.
 */
@Composable
private fun StartPage(words: @Composable () -> Unit, actions: @Composable () -> Unit) {
    BoxWithConstraints(
        Modifier.fillMaxSize()
            .windowInsetsPadding(WindowInsets.systemBars.union(WindowInsets.displayCutout)),
        contentAlignment = Alignment.TopCenter,
    ) {
        val viewport = maxHeight
        Layout(
            modifier =
                Modifier.widthIn(max = PAGE_WIDTH)
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState()),
            content = {
                Lockup()
                words()
                actions()
                SignInHero(Modifier.fillMaxSize())
            },
        ) { measurables, constraints ->
            val loose = constraints.copy(minHeight = 0, maxHeight = Constraints.Infinity)
            val lockup = measurables[0].measure(loose.copy(minWidth = 0))
            val text = measurables[1].measure(loose)
            val buttons = measurables[2].measure(loose)
            val taken = lockup.height + text.height + buttons.height
            val free = viewport.roundToPx() - taken
            val width = constraints.maxWidth - HERO_MARGIN.roundToPx() * 2
            val side = minOf(free - 12.dp.roundToPx(), width, LARGEST_DIAL.roundToPx())
            val art =
                if (side < SMALLEST_DIAL.roundToPx()) null
                else measurables[3].measure(Constraints.fixed(width, side))
            val height = maxOf(viewport.roundToPx(), taken)
            layout(constraints.maxWidth, height) {
                lockup.place(0, 0)
                val spare = if (art == null) 0 else free - art.height
                val gap = minOf(spare * 2 / 3, LARGEST_GAP.roundToPx())
                val foot = (spare - gap * 3 / 2) / 2
                val buttonsTop = height - foot - buttons.height
                val textTop = buttonsTop - text.height
                art?.place((constraints.maxWidth - art.width) / 2, textTop - gap - art.height)
                text.place(0, textTop)
                buttons.place(0, buttonsTop)
            }
        }
    }
}

@Composable
private fun Lockup(modifier: Modifier = Modifier) {
    Box(
        modifier.height(64.dp).padding(start = CapTheme.compactMargin),
        contentAlignment = Alignment.CenterStart,
    ) {
        LaunchLockup(LaunchFlight.Introduction)
    }
}

@Composable
private fun Legal() {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    Row(Modifier.fillMaxWidth(), Arrangement.Center, Alignment.CenterVertically) {
        LegalLink(R.string.sign_in_terms) { openInAppBrowser(context, environment.termsUrl) }
        Text(
            "·",
            Modifier.clearAndSetSemantics {},
            color = CapTheme.colors.onCanvasSecondary,
        )
        LegalLink(R.string.sign_in_privacy) { openInAppBrowser(context, environment.privacyUrl) }
    }
}

@Composable
private fun LegalLink(text: Int, onClick: () -> Unit) {
    CapButton(onClick, style = CapButtonStyle.Plain, size = CapButtonSize.Medium) {
        Text(
            stringResource(text),
            style = CapType.secondary,
            color = CapTheme.colors.onCanvasSecondary,
        )
    }
}

internal val PAGE_WIDTH = 512.dp
private val HERO_MARGIN = 14.dp
private val LARGEST_DIAL = 480.dp
private val LARGEST_DIAL_BESIDE = 480.dp
private val LARGEST_GAP = 48.dp
private val SMALLEST_DIAL = 140.dp
