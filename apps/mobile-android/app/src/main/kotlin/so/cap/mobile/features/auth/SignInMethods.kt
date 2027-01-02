package so.cap.mobile.features.auth

import androidx.annotation.StringRes
import so.cap.kit.AuthConfig
import so.cap.mobile.R

internal fun AuthConfig.offers(method: String): Boolean =
    when (method) {
        SignInModel.GOOGLE -> googleAuthAvailable
        SignInModel.SSO -> workosAuthAvailable
        SignInModel.EMAIL -> true
        else -> false
    }

/** What worked last time goes first, as long as the server still offers it. */
internal fun leadingMethod(last: String?, config: AuthConfig): String =
    last?.takeIf(config::offers)
        ?: if (config.googleAuthAvailable) SignInModel.GOOGLE else SignInModel.EMAIL

internal fun otherMethod(leading: String, config: AuthConfig): String? =
    when {
        leading != SignInModel.EMAIL -> SignInModel.EMAIL
        config.googleAuthAvailable -> SignInModel.GOOGLE
        config.workosAuthAvailable -> SignInModel.SSO
        else -> null
    }

/** The method the first screen had no room for, offered beside the email address. */
internal fun methodBesideEmail(last: String?, config: AuthConfig): String? {
    val leading = leadingMethod(last, config)
    val shown = setOf(leading, otherMethod(leading, config))
    return listOf(SignInModel.SSO, SignInModel.GOOGLE).firstOrNull {
        it !in shown && config.offers(it)
    }
}

@StringRes
internal fun continueWith(method: String): Int =
    when (method) {
        SignInModel.GOOGLE -> R.string.sign_in_google
        SignInModel.SSO -> R.string.sign_in_sso
        else -> R.string.sign_in_continue_email
    }
