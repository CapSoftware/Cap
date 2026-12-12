package so.cap.mobile.features.home

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapColorTokens
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType

@Composable
fun LibraryEmptyState(modifier: Modifier = Modifier) {
    val background = MaterialTheme.colorScheme.background
    Column(
        modifier =
            modifier.fillMaxSize().verticalScroll(rememberScrollState()).background(background)
    ) {
        Box(
            Modifier.fillMaxWidth()
                .height(EMPTY_HERO_HEIGHT)
                .background(
                    Brush.verticalGradient(
                        0f to CapColorTokens.SkyTop,
                        0.40f to CapColorTokens.Sky,
                        0.78f to CapColorTokens.SkyBottom,
                        1f to background,
                    )
                )
        ) {
            val stroke = with(LocalDensity.current) { 1.dp.toPx() }
            Canvas(Modifier.fillMaxSize()) {
                val scale = size.minDimension / 560f
                val center = Offset(size.width * 0.5f, size.height * 1.50f)
                listOf(430f, 560f, 700f).forEachIndexed { index, radius ->
                    drawCircle(
                        color = Color.White.copy(alpha = 0.28f - index * 0.04f),
                        radius = radius * scale,
                        center = center,
                        style = Stroke(width = stroke),
                    )
                }
                val cloud =
                    Brush.radialGradient(
                        0f to Color.White.copy(alpha = 0.58f),
                        0.68f to Color.White.copy(alpha = 0.28f),
                        1f to Color.White.copy(alpha = 0f),
                    )
                drawOval(
                    brush = cloud,
                    topLeft = Offset(size.width * 0.03f, size.height * 0.38f),
                    size =
                        androidx.compose.ui.geometry.Size(size.width * 0.48f, size.height * 0.18f),
                )
                drawOval(
                    brush = cloud,
                    topLeft = Offset(size.width * 0.56f, size.height * 0.48f),
                    size =
                        androidx.compose.ui.geometry.Size(size.width * 0.43f, size.height * 0.16f),
                )
                drawOval(
                    brush = cloud,
                    topLeft = Offset(size.width * 0.28f, size.height * 0.28f),
                    size =
                        androidx.compose.ui.geometry.Size(size.width * 0.36f, size.height * 0.13f),
                )
            }
        }
        Column(
            modifier =
                Modifier.fillMaxWidth().padding(horizontal = CapTheme.pageMargin, vertical = 22.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Text(
                text = stringResource(R.string.home_empty_title),
                color = MaterialTheme.colorScheme.onBackground,
                style = CapType.screenTitle,
            )
            Text(
                text = stringResource(R.string.home_empty_personal),
                modifier = Modifier.padding(top = 8.dp),
                color = CapTheme.colors.textSecondary,
                style = CapType.body,
                textAlign = androidx.compose.ui.text.style.TextAlign.Center,
            )
        }
    }
}

private val EMPTY_HERO_HEIGHT = 560.dp
