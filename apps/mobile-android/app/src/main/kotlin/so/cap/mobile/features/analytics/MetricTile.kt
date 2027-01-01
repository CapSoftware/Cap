package so.cap.mobile.features.analytics

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import java.text.NumberFormat
import so.cap.kit.CapFormat
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.monospacedDigit

@Composable
internal fun MetricTile(title: String, value: Int, modifier: Modifier = Modifier) {
    val number = NumberFormat.getIntegerInstance().format(value)
    val description = "$title, $number"
    Column(modifier.clearAndSetSemantics { contentDescription = description }) {
        Text(
            text = if (number.length > 6) CapFormat.count(value) else number,
            style = CapType.libraryTitle.monospacedDigit(),
            color = CapTheme.colors.onCanvas,
        )
    }
}
