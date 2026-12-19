package so.cap.mobile.features.settings

import androidx.annotation.DrawableRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import so.cap.mobile.R
import so.cap.mobile.app.AppVersion
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.capCardBackground
import so.cap.mobile.designsystem.monospacedDigit

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsScreen(version: AppVersion, signingOut: Boolean, onSignOut: () -> Unit) {
    var confirming by rememberSaveable { mutableStateOf(false) }
    Surface(modifier = Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Column {
            TopAppBar(title = { Text(stringResource(R.string.tab_settings)) })
            Column(
                modifier =
                    Modifier.verticalScroll(rememberScrollState())
                        .padding(horizontal = 16.dp, vertical = 8.dp),
                verticalArrangement = Arrangement.spacedBy(20.dp),
            ) {
                SettingsRow(
                    icon = R.drawable.ic_info,
                    label = stringResource(R.string.settings_version),
                    color = MaterialTheme.colorScheme.onSurface,
                    modifier = Modifier.semantics(mergeDescendants = true) {},
                ) {
                    Text(
                        text =
                            stringResource(
                                R.string.settings_version_value,
                                version.name,
                                version.build,
                            ),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = CapType.body.monospacedDigit(),
                    )
                }
                SettingsRow(
                    icon = R.drawable.ic_logout,
                    label = stringResource(R.string.settings_sign_out),
                    color = MaterialTheme.colorScheme.error,
                    modifier =
                        Modifier.clickable(enabled = !signingOut, role = Role.Button) {
                            confirming = true
                        },
                ) {
                    if (signingOut) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(20.dp).clearAndSetSemantics {},
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            strokeWidth = 2.dp,
                        )
                    }
                }
            }
        }
    }
    if (confirming) {
        AlertDialog(
            onDismissRequest = { confirming = false },
            title = { Text(stringResource(R.string.settings_sign_out_title)) },
            confirmButton = {
                TextButton(
                    onClick = {
                        confirming = false
                        onSignOut()
                    }
                ) {
                    Text(
                        text = stringResource(R.string.settings_sign_out),
                        color = MaterialTheme.colorScheme.error,
                    )
                }
            },
            dismissButton = {
                TextButton(onClick = { confirming = false }) {
                    Text(stringResource(R.string.settings_cancel))
                }
            },
        )
    }
}

@Composable
private fun SettingsRow(
    @DrawableRes icon: Int,
    label: String,
    color: Color,
    modifier: Modifier,
    trailing: @Composable () -> Unit,
) {
    Row(
        modifier =
            Modifier.fillMaxWidth()
                .defaultMinSize(minHeight = 52.dp)
                .clip(RoundedCornerShape(CapTheme.cardRadius))
                .capCardBackground()
                .then(modifier)
                .padding(horizontal = 16.dp, vertical = 12.dp),
        horizontalArrangement = Arrangement.spacedBy(14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(painter = painterResource(icon), contentDescription = null, tint = color)
        Text(text = label, modifier = Modifier.weight(1f), color = color, style = CapType.body)
        trailing()
    }
}
