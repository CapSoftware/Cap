package so.cap.mobile.features.screenshot

import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapTheme

@Composable
fun ScreenshotShareContent(
    preview: ImageBitmap,
    onCopy: () -> Unit,
    onShare: () -> Unit,
    onSave: () -> Unit,
    onUpload: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Column(
        modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Image(
            preview,
            contentDescription = null,
            contentScale = ContentScale.Fit,
            modifier = Modifier.height(220.dp).clip(RoundedCornerShape(14.dp)),
        )
        Text(
            stringResource(R.string.screenshot_share_title),
            style = MaterialTheme.typography.titleLarge,
            color = Color.White,
            textAlign = TextAlign.Center,
        )
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            GlassAction(
                R.drawable.ic_content_copy,
                R.string.screenshot_copy,
                onCopy,
                Modifier.weight(1f),
            )
            GlassAction(
                R.drawable.ic_share,
                R.string.screenshot_share,
                onShare,
                Modifier.weight(1f),
            )
            GlassAction(
                R.drawable.ic_download,
                R.string.screenshot_save,
                onSave,
                Modifier.weight(1f),
            )
        }
        Button(
            onClick = onUpload,
            modifier = Modifier.fillMaxWidth().height(52.dp),
            colors =
                ButtonDefaults.buttonColors(
                    containerColor = CapTheme.colors.blue,
                    contentColor = Color.White,
                ),
        ) {
            Icon(
                painterResource(R.drawable.ic_arrow_upward),
                contentDescription = null,
                Modifier.size(20.dp),
            )
            Text(
                stringResource(R.string.screenshot_upload),
                Modifier.padding(start = 8.dp),
                fontWeight = FontWeight.SemiBold,
            )
        }
        Text(
            stringResource(R.string.screenshot_upload_hint),
            style = MaterialTheme.typography.bodySmall,
            color = Color.White.copy(alpha = 0.6f),
        )
    }
}
