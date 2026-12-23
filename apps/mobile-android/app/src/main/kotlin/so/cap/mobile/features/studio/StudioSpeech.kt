package so.cap.mobile.features.studio

import android.content.res.Resources
import androidx.annotation.StringRes
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.work.WorkInfo
import androidx.work.WorkManager
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.withContext
import so.cap.kit.Cut
import so.cap.kit.CutList
import so.cap.kit.EditTimeline
import so.cap.kit.SpeechAnalysis
import so.cap.mobile.R
import so.cap.mobile.app.StudioProjects
import so.cap.mobile.services.TranscriptionFailure
import so.cap.mobile.services.TranscriptionWorker

class StudioSpeech(
    private val projectId: String,
    private val projects: StudioProjects,
    private val work: Flow<List<WorkInfo>>,
    private val start: () -> Unit,
    private val stop: () -> Unit,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) {
    constructor(
        projectId: String,
        projects: StudioProjects,
        workManager: WorkManager,
    ) : this(
        projectId,
        projects,
        workManager.getWorkInfosForUniqueWorkFlow(TranscriptionWorker.name(projectId)),
        { TranscriptionWorker.start(workManager, projectId) },
        { workManager.cancelUniqueWork(TranscriptionWorker.name(projectId)) },
    )

    sealed interface State {
        data object Idle : State

        data object Listening : State

        data class Transcribing(val percent: Int, val remaining: Long?) : State

        data class Failed(@StringRes val message: Int) : State
    }

    var analysis: SpeechAnalysis? by mutableStateOf(null)
        private set

    var state: State by mutableStateOf(State.Idle)
        private set

    val working: Boolean
        get() = state == State.Listening || state is State.Transcribing

    suspend fun follow() {
        analysis = withContext(io) { projects.speech(projectId) }
        var loaded: Any? = null
        work.collect { infos ->
            val info = infos.firstOrNull { !it.state.isFinished } ?: infos.lastOrNull()
            val saved =
                info?.let {
                    if (it.state.isFinished) it.id
                    else it.progress.getDouble(TranscriptionWorker.HEARD, 0.0).takeIf { it > 0 }
                }
            if (saved != null && loaded != saved) {
                loaded = saved
                analysis = withContext(io) { projects.speech(projectId) }
            }
            state =
                when (info?.state) {
                    null,
                    WorkInfo.State.CANCELLED -> State.Idle
                    WorkInfo.State.ENQUEUED,
                    WorkInfo.State.BLOCKED -> State.Listening
                    WorkInfo.State.RUNNING ->
                        if (
                            info.progress.getString(TranscriptionWorker.PHASE) ==
                                TranscriptionWorker.TRANSCRIBING
                        ) {
                            State.Transcribing(
                                info.progress.getInt(TranscriptionWorker.PERCENT, 0),
                                info.progress
                                    .getLong(
                                        TranscriptionWorker.REMAINING,
                                        TranscriptionWorker.UNKNOWN,
                                    )
                                    .takeIf { it != TranscriptionWorker.UNKNOWN },
                            )
                        } else {
                            State.Listening
                        }
                    WorkInfo.State.SUCCEEDED -> State.Idle
                    WorkInfo.State.FAILED -> State.Failed(message(info))
                }
        }
    }

    fun analyse() {
        if (working) return
        state = State.Listening
        start()
    }

    fun cancel() {
        stop()
    }

    private fun message(info: WorkInfo): Int =
        when (info.outputData.getString(TranscriptionWorker.FAILURE)) {
            TranscriptionFailure.CRASHED.name -> R.string.captions_failed_last_time
            TranscriptionFailure.NO_AUDIO.name -> R.string.captions_no_audio
            TranscriptionFailure.UNSUPPORTED.name -> R.string.captions_unsupported
            TranscriptionFailure.MODEL.name -> R.string.captions_model_damaged
            else -> R.string.captions_failed
        }
}

fun cleanupCuts(analysis: SpeechAnalysis, timeline: EditTimeline): List<Cut> =
    CutList.build(
        timeline,
        analysis.silences,
        analysis.transcript?.words.orEmpty(),
        removeFillers = false,
    )

fun timeLeft(resources: Resources, seconds: Long?): String =
    when {
        seconds == null -> resources.getString(R.string.captions_time_unknown)
        seconds <= 0 -> resources.getString(R.string.captions_time_finishing)
        seconds < 60 -> resources.getString(R.string.captions_time_under_minute)
        else -> {
            val minutes = ((seconds + 59) / 60).toInt()
            resources.getQuantityString(R.plurals.captions_time_minutes, minutes, minutes)
        }
    }
