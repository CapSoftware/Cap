package so.cap.mobile.features.auth

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.openInAppBrowser

private val heroMinimum = 96.dp
private val heroMaximum = 300.dp
private val columnMaximum = 520.dp
private val legalGap = 16.dp
private val legalBottom = 8.dp

@Composable
fun SignInScreen() {
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        BoxWithConstraints(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
            SignInColumn(
                viewport = maxHeight,
                modifier = Modifier.fillMaxWidth().verticalScroll(rememberScrollState()),
            ) {
                SignInHero()
                Column(
                    modifier = Modifier.padding(horizontal = 24.dp),
                    verticalArrangement = Arrangement.spacedBy(28.dp),
                ) {
                    Header()
                }
                Legal()
            }
        }
    }
}

@Composable
private fun SignInColumn(viewport: Dp, modifier: Modifier, content: @Composable () -> Unit) {
    Layout(content, modifier) { measurables, constraints ->
        val width = minOf(constraints.maxWidth, columnMaximum.roundToPx())
        val form = measurables[1].measure(Constraints.fixedWidth(width))
        val legal = measurables[2].measure(Constraints.fixedWidth(width))
        val free = viewport.roundToPx() - form.height - legal.height - legalBottom.roundToPx()
        val heroHeight = (free / 2).coerceIn(heroMinimum.roundToPx(), heroMaximum.roundToPx())
        val hero = measurables[0].measure(Constraints.fixed(width, heroHeight))
        val gap = maxOf(legalGap.roundToPx(), free - heroHeight)
        val left = (constraints.maxWidth - width) / 2
        layout(
            constraints.maxWidth,
            heroHeight + form.height + gap + legal.height + legalBottom.roundToPx(),
        ) {
            hero.place(left, 0)
            form.place(left, heroHeight)
            legal.place(left, heroHeight + form.height + gap)
        }
    }
}

@Composable
private fun Header() {
    Column(
        modifier = Modifier.fillMaxWidth().semantics(mergeDescendants = true) { heading() },
        verticalArrangement = Arrangement.spacedBy(8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(
            text = stringResource(R.string.sign_in_title),
            style = CapType.largeTitle.copy(fontWeight = FontWeight.Bold),
            textAlign = TextAlign.Center,
        )
        Text(
            text = stringResource(R.string.sign_in_subtitle),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = CapType.body,
            textAlign = TextAlign.Center,
        )
    }
}

@Composable
private fun Legal() {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    val terms = stringResource(R.string.sign_in_terms)
    val privacy = stringResource(R.string.sign_in_privacy)
    val text = stringResource(R.string.sign_in_legal, terms, privacy)
    val linkStyles = TextLinkStyles(SpanStyle(color = MaterialTheme.colorScheme.onSurface))
    val annotated = buildAnnotatedString {
        append(text)
        for ((label, url) in
            listOf(terms to environment.termsUrl, privacy to environment.privacyUrl)) {
            val start = text.indexOf(label)
            if (start < 0) continue
            addLink(
                LinkAnnotation.Url(url, linkStyles) { openInAppBrowser(context, url) },
                start,
                start + label.length,
            )
        }
    }
    Text(
        text = annotated,
        modifier = Modifier.fillMaxWidth().padding(horizontal = 40.dp),
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        style = CapType.footnote,
        textAlign = TextAlign.Center,
    )
}
