package so.cap.mobile.app

import androidx.annotation.DrawableRes
import java.util.UUID
import kotlin.time.Duration.Companion.milliseconds
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import so.cap.kit.CapApiError
import so.cap.mobile.designsystem.CapIcons

data class Toast(
    val id: UUID,
    val message: String,
    @DrawableRes val icon: Int,
    val style: Style,
    val action: Action? = null,
) {
    data class Action(val label: String, val run: () -> Unit)

    enum class Style {
        Info,
        Success,
        Error,
    }
}

class ToastCenter(private val scope: CoroutineScope) {
    private val state = MutableStateFlow<Toast?>(null)
    private var dismissJob: Job? = null
    private var staying: Toast? = null

    val current: StateFlow<Toast?> = state.asStateFlow()

    /** One that [stays] is there until it is answered, also after a shorter one has passed. */
    fun show(
        message: String,
        @DrawableRes icon: Int = CapIcons.CheckCircle,
        style: Toast.Style = Toast.Style.Success,
        action: Toast.Action? = null,
        stays: Boolean = false,
    ): UUID {
        val toast = Toast(UUID.randomUUID(), message, icon, style, action)
        state.value = toast
        dismissJob?.cancel()
        if (stays) {
            staying = toast
            return toast.id
        }
        dismissJob = scope.launch {
            delay(
                when {
                    action != null -> ACTION_DURATION
                    style == Toast.Style.Error || message.length > ONE_LINE -> LONG_DURATION
                    else -> DEFAULT_DURATION
                }
            )
            dismiss(toast.id)
        }
        return toast.id
    }

    fun show(error: CapApiError) {
        if (error == CapApiError.Cancelled) return
        show(error.description, icon = CapIcons.Warning, style = Toast.Style.Error)
    }

    fun dismiss(id: UUID) {
        if (staying?.id == id) staying = null
        state.update { if (it?.id == id) staying else it }
    }

    companion object {
        val DEFAULT_DURATION = 2400.milliseconds
        val LONG_DURATION = 4000.milliseconds
        val ACTION_DURATION = 6000.milliseconds
        private const val ONE_LINE = 45
    }
}
