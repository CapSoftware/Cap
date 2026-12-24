package so.cap.mobile.designsystem

import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import so.cap.mobile.R

/**
 * Cap's ring and name, the only way the app draws its own logo. The ring is open, so it stands on
 * the page by day and by night instead of on a tile of its own.
 */
@Composable
fun CapLockup(
    modifier: Modifier = Modifier,
    ring: Modifier = Modifier,
    name: Modifier = Modifier,
) {
    val label = stringResource(R.string.app_name)
    Row(
        modifier.semantics {
            contentDescription = label
            role = Role.Image
        },
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Image(painterResource(R.drawable.cap_ring), null, ring.size(28.dp))
        Icon(
            painterResource(R.drawable.cap_wordmark),
            null,
            name.size(54.dp, 31.5.dp),
            tint = CapTheme.colors.onCanvas,
        )
    }
}
