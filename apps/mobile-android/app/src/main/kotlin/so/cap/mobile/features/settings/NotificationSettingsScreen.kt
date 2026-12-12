package so.cap.mobile.features.settings

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import so.cap.kit.NotificationPreferences
import so.cap.mobile.R
import so.cap.mobile.designsystem.CapSecondaryButton
import so.cap.mobile.features.permissions.openNotificationSettings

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
    val context = LocalContext.current
    LaunchedEffect(model) { model.load() }
    SettingsPage(
        title = stringResource(R.string.notifications_title),
        onBack = onBack,
        onRefresh = { model.load().join() },
        footer = {
            CapSecondaryButton(
                onClick = { openSystemSettings(context, ::openNotificationSettings) },
                modifier = Modifier.fillMaxWidth(),
            ) {
                Icon(painterResource(R.drawable.ic_open_in_new), null, Modifier.size(18.dp))
                Text(stringResource(R.string.notifications_android))
            }
        },
    ) {
        val preferences = model.preferences
        val failure = model.loadError
        when {
            preferences != null -> {
                SettingsHeading(stringResource(R.string.notifications_heading))
                rows.forEach { row ->
                    SettingsToggle(
                        label = stringResource(row.title),
                        checked = preferences[row.kind],
                        icon =
                            when (row.kind) {
                                NotificationPreferences.Kind.COMMENTS -> R.drawable.ic_chat_bubble
                                NotificationPreferences.Kind.REPLIES -> R.drawable.ic_reply
                                NotificationPreferences.Kind.VIEWS -> R.drawable.ic_visibility
                                NotificationPreferences.Kind.ANONYMOUS_VIEWS -> R.drawable.ic_public
                                NotificationPreferences.Kind.REACTIONS ->
                                    R.drawable.ic_settings_bell
                            },
                        detail = stringResource(row.detail),
                        onChange = { model.set(row.kind, it) },
                    )
                }
                model.error?.let { SettingsError(it) }
                SettingsNote(
                    stringResource(R.string.notifications_footer),
                    Modifier.padding(top = 16.dp),
                )
            }
            failure != null ->
                SettingsFailure(
                    stringResource(R.string.notifications_unavailable),
                    failure.description,
                ) {
                    model.load()
                }
            else -> SettingsLoading()
        }
    }
}
