package so.cap.mobile.features.settings

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.defaultMinSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import so.cap.kit.NotificationPreferences
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.EmptyState
import so.cap.mobile.designsystem.ErrorText
import so.cap.mobile.designsystem.InkButton

private class NotificationRow(
    val kind: NotificationPreferences.Kind,
    @StringRes val title: Int,
    @StringRes val detail: Int,
)

private val rows =
    listOf(
        NotificationRow(
            NotificationPreferences.Kind.COMMENTS,
            R.string.notifications_comments,
            R.string.notifications_comments_detail,
        ),
        NotificationRow(
            NotificationPreferences.Kind.REPLIES,
            R.string.notifications_replies,
            R.string.notifications_replies_detail,
        ),
        NotificationRow(
            NotificationPreferences.Kind.VIEWS,
            R.string.notifications_views,
            R.string.notifications_views_detail,
        ),
        NotificationRow(
            NotificationPreferences.Kind.ANONYMOUS_VIEWS,
            R.string.notifications_anonymous_views,
            R.string.notifications_anonymous_views_detail,
        ),
        NotificationRow(
            NotificationPreferences.Kind.REACTIONS,
            R.string.notifications_reactions,
            R.string.notifications_reactions_detail,
        ),
    )

@Composable
fun NotificationSettingsScreen(model: NotificationSettingsModel, onBack: () -> Unit) {
    LaunchedEffect(model) { model.load() }
    SettingsPage(
        title = stringResource(R.string.notifications_title),
        onBack = onBack,
        onRefresh = { model.load().join() },
    ) {
        val preferences = model.preferences
        val failure = model.loadError
        when {
            preferences != null -> {
                SettingsSection(footer = stringResource(R.string.notifications_footer)) {
                    rows.forEach { row ->
                        val enabled = preferences[row.kind]
                        Row(
                            modifier =
                                Modifier.fillMaxWidth()
                                    .defaultMinSize(minHeight = 52.dp)
                                    .toggleable(
                                        value = enabled,
                                        role = Role.Switch,
                                        onValueChange = { model.set(row.kind, it) },
                                    )
                                    .padding(horizontal = 16.dp, vertical = 10.dp),
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column(
                                modifier = Modifier.weight(1f),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                Text(text = stringResource(row.title), style = CapType.body)
                                Text(
                                    text = stringResource(row.detail),
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    style = CapType.caption,
                                )
                            }
                            Switch(checked = enabled, onCheckedChange = null)
                        }
                    }
                }
                model.error?.let {
                    ErrorText(it, modifier = Modifier.padding(horizontal = 16.dp))
                }
            }
            failure != null ->
                EmptyState(
                    icon = R.drawable.ic_warning,
                    title = stringResource(R.string.notifications_unavailable),
                    modifier = Modifier.padding(top = 40.dp),
                    description = failure.description,
                    actions = {
                        InkButton(onClick = { model.load() }) {
                            Text(stringResource(R.string.home_try_again))
                        }
                    },
                )
            else ->
                Box(
                    modifier = Modifier.fillMaxWidth().padding(top = 80.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    CircularProgressIndicator()
                }
        }
    }
}
