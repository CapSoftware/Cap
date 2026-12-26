package so.cap.mobile.features.settings

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import so.cap.mobile.R
import so.cap.mobile.app.AppVersion
import so.cap.mobile.app.ContentMark
import so.cap.mobile.app.Toast
import so.cap.mobile.app.ToastCenter
import so.cap.mobile.designsystem.CapTheme
import so.cap.mobile.designsystem.CapType
import so.cap.mobile.designsystem.LocalCapEnvironment
import so.cap.mobile.designsystem.openInAppBrowser
import so.cap.mobile.features.permissions.openAppSettings
import so.cap.mobile.features.studio.OFFERS_HIDE

@Composable
fun AboutScreen(version: AppVersion, onLicences: () -> Unit, onBack: (() -> Unit)?) {
    val context = LocalContext.current
    val environment = LocalCapEnvironment.current
    SettingsPage(stringResource(R.string.about_title), onBack) {
        ContentMark("settings-about")
        SettingsNote(stringResource(R.string.about_version, version.name, version.build))
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                stringResource(R.string.about_group_new),
                Modifier.semantics { heading() },
                style = CapType.control,
                color = CapTheme.colors.onCanvas,
            )
            whatsNew.forEach { SettingsNote(stringResource(it)) }
        }
        SettingsGroup(title = stringResource(R.string.about_group_app)) {
            SettingsRow(stringResource(R.string.about_permissions), leavesApp = true) {
                openSystemSettings(context, ::openAppSettings)
            }
            SettingsRow(stringResource(R.string.about_source), leavesApp = true) {
                openInAppBrowser(context, SOURCE)
            }
            SettingsRow(stringResource(R.string.about_licences), onClick = onLicences)
        }
        SettingsGroup(title = stringResource(R.string.about_group_legal)) {
            SettingsRow(stringResource(R.string.settings_privacy), leavesApp = true) {
                openInAppBrowser(context, environment.privacyUrl)
            }
            SettingsRow(stringResource(R.string.settings_terms), leavesApp = true) {
                openInAppBrowser(context, environment.termsUrl)
            }
        }
    }
}

private val whatsNew =
    listOfNotNull(
        R.string.about_new_draw,
        R.string.about_new_hide.takeIf { OFFERS_HIDE },
        R.string.about_new_cut,
        R.string.about_new_share,
    )

private class Licence(val name: String, val terms: String, val url: String)

private const val APACHE = "Apache 2.0"
private const val MIT = "MIT"
private const val OFL = "SIL OFL 1.1"

private val licences =
    listOf(
        Licence("AndroidX and Jetpack Compose", APACHE, "https://github.com/androidx/androidx"),
        Licence("Coil", APACHE, "https://github.com/coil-kt/coil"),
        Licence("Geist", OFL, "https://github.com/vercel/geist-font"),
        Licence("Guava", APACHE, "https://github.com/google/guava"),
        Licence("Instrument Sans", OFL, "https://github.com/Instrument/instrument-sans"),
        Licence("Instrument Serif", OFL, "https://github.com/Instrument/instrument-serif"),
        Licence("Kotlin and kotlinx", APACHE, "https://github.com/JetBrains/kotlin"),
        Licence("LLVM libc++", "Apache 2.0 with LLVM exceptions", "https://libcxx.llvm.org"),
        Licence("Media3", APACHE, "https://github.com/androidx/media"),
        Licence("OkHttp and Okio", APACHE, "https://github.com/square/okhttp"),
        Licence("Protocol Buffers", "BSD 3-Clause", "https://github.com/protocolbuffers/protobuf"),
        Licence("Whisper", MIT, "https://github.com/openai/whisper"),
        Licence("whisper.cpp", MIT, "https://github.com/ggml-org/whisper.cpp"),
    )

@Composable
fun LicencesScreen(onBack: (() -> Unit)?) {
    val context = LocalContext.current
    SettingsPage(stringResource(R.string.about_licences), onBack) {
        SettingsNote(stringResource(R.string.about_licences_note))
        SettingsGroup {
            licences.forEach { licence ->
                SettingsRow(licence.name, detail = licence.terms, leavesApp = true) {
                    openInAppBrowser(context, licence.url)
                }
            }
        }
    }
}

internal fun sendFeedback(context: Context, version: AppVersion, toasts: ToastCenter) {
    val subject =
        context.getString(
            R.string.settings_feedback_subject,
            version.name,
            version.build,
            Build.VERSION.RELEASE,
            Build.MODEL,
        )
    try {
        context.startActivity(
            Intent(Intent.ACTION_SENDTO, "mailto:$SUPPORT".toUri())
                .putExtra(Intent.EXTRA_EMAIL, arrayOf(SUPPORT))
                .putExtra(Intent.EXTRA_SUBJECT, subject)
        )
    } catch (_: ActivityNotFoundException) {
        toasts.show(
            context.getString(R.string.settings_no_mail, SUPPORT),
            style = Toast.Style.Info,
        )
    }
}

private const val SUPPORT = "hello@cap.so"
private const val SOURCE = "https://github.com/CapSoftware/Cap"
