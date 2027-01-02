package so.cap.mobile.designsystem

import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import so.cap.mobile.R

@Composable
fun CapPrimaryButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    CapButton(text, onClick, modifier, enabled = enabled)
}

@Composable
fun CapPrimaryButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    height: Dp = 56.dp,
    content: @Composable RowScope.() -> Unit,
) {
    CapButton(onClick, modifier, size = sizeFor(height), enabled = enabled, content = content)
}

@Composable
fun CapSecondaryButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    CapButton(text, onClick, modifier, style = CapButtonStyle.Quiet, enabled = enabled)
}

@Composable
fun CapSecondaryButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    height: Dp = 56.dp,
    content: @Composable RowScope.() -> Unit,
) {
    CapButton(
        onClick,
        modifier,
        style = CapButtonStyle.Quiet,
        size = sizeFor(height),
        enabled = enabled,
        content = content,
    )
}

@Composable
fun InkButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    content: @Composable RowScope.() -> Unit,
) {
    CapButton(onClick, modifier.fillMaxWidth(), enabled = enabled, content = content)
}

@Composable
fun TonalButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    content: @Composable RowScope.() -> Unit,
) {
    CapSecondaryButton(onClick, modifier, enabled, height = 48.dp, content = content)
}

@Composable
fun ProviderButton(
    title: String,
    isLoading: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    icon: @Composable () -> Unit,
) {
    val loadingLabel = stringResource(R.string.button_loading_label, title)
    CapButton(
        onClick = onClick,
        modifier = modifier.fillMaxWidth(),
        style = CapButtonStyle.Quiet,
        enabled = enabled,
    ) {
        if (isLoading) CapSpinner() else icon()
        Text(
            text = title,
            modifier =
                if (isLoading) Modifier.semantics { contentDescription = loadingLabel }
                else Modifier,
        )
    }
}

private fun sizeFor(height: Dp) = if (height < 52.dp) CapButtonSize.Medium else CapButtonSize.Large
