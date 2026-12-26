package so.cap.mobile.features.settings

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.res.stringResource
import so.cap.mobile.BuildConfig
import so.cap.mobile.R
import so.cap.mobile.app.ContentMark
import so.cap.mobile.app.SessionModel
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.openInAppBrowser
import so.cap.mobile.services.ScreenRecordingStops

@Composable
fun PlanScreen(session: SessionModel, onBack: (() -> Unit)?) {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    LaunchedEffect(session) { if (session.plan == null) session.refreshPlan() }
    val plan = session.plan
    LoadWhenOnline(plan != null && session.planError != null) { session.refreshPlan() }
    SettingsPage(
        stringResource(R.string.plan_title),
        onBack,
        onRefresh = { session.refreshPlan().join() },
        offline = plan != null && isOffline(session.planError),
    ) {
        val failure = session.planError
        if (plan == null) {
            if (failure == null) SettingsLoading()
            else
                SettingsGroup {
                    SettingsFailure(stringResource(R.string.plan_error), failure) {
                        session.refreshPlan()
                    }
                }
            return@SettingsPage
        }
        ContentMark("settings-plan")
        val minutes = ScreenRecordingStops.FREE_LIMIT.inWholeMinutes.toInt()
        val limit = pluralStringResource(R.plurals.plan_minutes, minutes, minutes)
        SettingsLead(
            stringResource(if (plan.upgraded) R.string.plan_pro else R.string.plan_free),
            if (plan.upgraded) stringResource(R.string.plan_pro_lead)
            else stringResource(R.string.plan_free_lead, limit),
        )
        SettingsGroup(note = stringResource(R.string.plan_note)) {
            SettingsRow(
                stringResource(R.string.plan_length),
                value = if (plan.upgraded) stringResource(R.string.plan_no_limit) else limit,
            )
            billing(plan.stripeSubscriptionStatus)?.let {
                SettingsRow(stringResource(R.string.plan_status), value = stringResource(it))
            }
            SettingsRow(stringResource(R.string.plan_dashboard), leavesApp = true) {
                openInAppBrowser(context, environment.dashboardUrl)
            }
            if (!plan.upgraded && BuildConfig.WEB_UPGRADE) {
                SettingsRow(stringResource(R.string.settings_upgrade), leavesApp = true) {
                    openInAppBrowser(context, environment.upgradeUrl)
                }
            }
        }
    }
}

private fun billing(status: String?): Int? =
    when (status) {
        "active" -> R.string.plan_status_active
        "trialing" -> R.string.plan_status_trialing
        "past_due",
        "unpaid" -> R.string.plan_status_past_due
        else -> null
    }
