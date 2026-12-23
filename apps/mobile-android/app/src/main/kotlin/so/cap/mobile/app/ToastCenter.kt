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
import so.cap.mobile.R

data class Toast(
    val id: UUID,
    val message: String,
    @DrawableRes val icon: Int,
    val style: Style,
    val undo: (() -> Unit)? = null,
) {
    enum class Style {
        Info,
        Success,
        Error,
    }
}

class ToastCenter(private val scope: CoroutineScope) {
    private val state = MutableStateFlow<Toast?>(null)
    private var dismissJob: Job? = null

    val current: StateFlow<Toast?> = state.asStateFlow()

    fun show(
        message: String,
        @DrawableRes icon: Int = R.drawable.ic_check_circle,
        style: Toast.Style = Toast.Style.Success,
        undo: (() -> Unit)? = null,
    ) {
        val toast = Toast(UUID.randomUUID(), message, icon, style, undo)
        state.value = toast
        dismissJob?.cancel()
        dismissJob = scope.launch {
            delay(
                when {
                    undo != null -> UNDO_DURATION
                    style == Toast.Style.Error -> ERROR_DURATION
                    else -> DEFAULT_DURATION
                }
            )
            dismiss(toast.id)
        }
    }

    fun show(error: CapApiError) {
        if (error == CapApiError.Cancelled) return
        show(error.description, icon = R.drawable.ic_warning, style = Toast.Style.Error)
    }

    fun dismiss(id: UUID) {
        state.update { if (it?.id == id) null else it }
    }

    companion object {
        val DEFAULT_DURATION = 2400.milliseconds
        val ERROR_DURATION = 4000.milliseconds
        val UNDO_DURATION = 5000.milliseconds
    }
}
