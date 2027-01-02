package so.cap.mobile.features.settings

import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.provider.Settings
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.compose.LifecycleResumeEffect
import so.cap.kit.NotificationPreferences
import so.cap.mobile.R
import so.cap.mobile.app.ContentMark
import so.cap.mobile.app.FirstRunPreferences
import so.cap.mobile.app.Notifications
import so.cap.mobile.features.permissions.PermissionOutcome
import so.cap.mobile.features.permissions.RuntimeAppPermission
import so.cap.mobile.features.permissions.RuntimePermissionPrimeSheet
import so.cap.mobile.features.permissions.granted
import so.cap.mobile.features.permissions.rememberRuntimePermissionRequester

private val activity =
    listOf(
        NotificationPreferences.Kind.COMMENTS to R.string.notifications_comments,
        NotificationPreferences.Kind.REPLIES to R.string.notifications_replies,
        NotificationPreferences.Kind.REACTIONS to R.string.notifications_reactions,
        NotificationPreferences.Kind.VIEWS to R.string.notifications_views,
        NotificationPreferences.Kind.ANONYMOUS_VIEWS to R.string.notifications_anonymous_views,
    )

private val order =
    listOf(
        Notifications.RECORDING,
        Notifications.UPLOADS,
        Notifications.EXPORTS,
        Notifications.TRANSCRIPTION,
    )

private class Alerts(val allowed: Boolean, val channels: List<NotificationChannel>)

private fun alerts(context: Context) =
    Alerts(
        RuntimeAppPermission.Notifications.granted(context),
        context.getSystemService(NotificationManager::class.java).notificationChannels.sortedBy {
            channel ->
            order.indexOf(channel.id).let { if (it < 0) order.size else it }
        },
    )

@Composable
fun NotificationSettingsScreen(
    model: NotificationSettingsModel,
    firstRun: FirstRunPreferences,
    onBack: (() -> Unit)?,
) {
    val context = LocalContext.current
    val permissions = rememberRuntimePermissionRequester(firstRun)
    var alerts by remember { mutableStateOf(alerts(context)) }
    LifecycleResumeEffect(Unit) {
        alerts = alerts(context)
        onPauseOrDispose {}
    }
    LaunchedEffect(model) { model.load() }
    SettingsPage(
        title = stringResource(R.string.notifications_title),
        onBack = onBack,
        onRefresh = { model.load().join() },
    ) {
        if (!alerts.allowed) {
            SettingsGroup(note = stringResource(R.string.notifications_off_detail)) {
                SettingsRow(stringResource(R.string.notifications_off))
                SettingsAction(stringResource(R.string.notifications_turn_on)) {
                    permissions.ask(RuntimeAppPermission.Notifications) {
                        if (it == PermissionOutcome.Granted) alerts = alerts(context)
                    }
                }
            }
        }
        SettingsGroup(
            title = stringResource(R.string.notifications_group_phone),
            note = stringResource(R.string.notifications_group_phone_note),
        ) {
            alerts.channels.forEach { channel ->
                key(channel.id) { ChannelRow(channel, alerts.allowed) }
            }
        }
        AccountActivity(model)
    }
    RuntimePermissionPrimeSheet(permissions)
}

@Composable
private fun ChannelRow(channel: NotificationChannel, allowed: Boolean) {
    val context = LocalContext.current
    SettingsRow(
        title = channel.name.toString(),
        detail =
            when (channel.id) {
                Notifications.UPLOADS ->
                    stringResource(R.string.notifications_channel_uploads_detail)
                Notifications.EXPORTS ->
                    stringResource(R.string.notifications_channel_exports_detail)
                Notifications.RECORDING ->
                    stringResource(R.string.notifications_channel_recording_detail)
                Notifications.TRANSCRIPTION ->
                    stringResource(R.string.notifications_channel_transcription_detail)
                else -> channel.description
            },
        value =
            stringResource(
                when {
                    !allowed || channel.importance == NotificationManager.IMPORTANCE_NONE ->
                        R.string.settings_off
                    channel.importance <= NotificationManager.IMPORTANCE_LOW ->
                        R.string.settings_silent
                    else -> R.string.settings_on
                }
            ),
        leavesApp = true,
    ) {
        openSystemSettings(context) {
            it.startActivity(
                Intent(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS)
                    .putExtra(Settings.EXTRA_APP_PACKAGE, it.packageName)
                    .putExtra(Settings.EXTRA_CHANNEL_ID, channel.id)
            )
        }
    }
}

@Composable
private fun AccountActivity(model: NotificationSettingsModel) {
    val preferences = model.preferences
    val failure = model.loadError
    val offline = preferences != null && isOffline(failure)
    LoadWhenOnline(preferences != null && failure != null) { model.load() }
    SettingsGroup(
        title = stringResource(R.string.notifications_group_account),
        note =
            model.error
                ?: stringResource(
                    if (offline) R.string.settings_last_loaded
                    else R.string.notifications_group_account_note
                ),
    ) {
        when {
            preferences != null -> {
                ContentMark("settings-notifications")
                activity.forEach { (kind, title) ->
                    SettingsSwitch(stringResource(title), preferences[kind], enabled = !offline) {
                        model.set(kind, it)
                    }
                }
            }
            failure != null ->
                SettingsFailure(
                    stringResource(R.string.notifications_unavailable),
                    failure,
                ) {
                    model.load()
                }
            else -> SettingsLoading()
        }
    }
}
