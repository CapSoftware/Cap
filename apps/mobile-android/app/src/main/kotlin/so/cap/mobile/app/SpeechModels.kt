package so.cap.mobile.app

import android.app.ActivityManager
import android.content.Context
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.PreferenceDataStoreFactory
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.booleanPreferencesKey
import androidx.datastore.preferences.core.doublePreferencesKey
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.emptyPreferences
import androidx.work.Constraints
import androidx.work.ExistingWorkPolicy
import androidx.work.NetworkType
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkInfo
import androidx.work.WorkManager
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOn
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import so.cap.kit.ModelFailure
import so.cap.kit.ModelStore
import so.cap.kit.SpeechCatalogue
import so.cap.kit.SpeechModel
import so.cap.kit.SpeechModelChoice
import so.cap.kit.TranscriptionEstimate
import so.cap.mobile.services.SpeechModelWorker
import so.cap.speech.WhisperEngine

class SpeechPreferences(file: File) {
    private val store: DataStore<Preferences> =
        PreferenceDataStoreFactory.create(produceFile = { file })
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    val mobileData: Flow<Boolean> =
        store.data
            .catch { failure ->
                if (failure is IOException) emit(emptyPreferences()) else throw failure
            }
            .map { it[MOBILE_DATA] ?: false }

    fun setMobileData(value: Boolean, then: () -> Unit) {
        scope.launch {
            try {
                store.edit { it[MOBILE_DATA] = value }
            } catch (_: IOException) {}
            then()
        }
    }

    suspend fun rate(model: SpeechModel): Double? =
        try {
            store.data.first()[rateKey(model)]
        } catch (_: IOException) {
            null
        }

    suspend fun saveRate(model: SpeechModel, measured: Double) {
        try {
            store.edit {
                it[rateKey(model)] = TranscriptionEstimate.refine(it[rateKey(model)], measured)
            }
        } catch (_: IOException) {}
    }

    suspend fun forget(model: SpeechModel) {
        try {
            store.edit { it.remove(rateKey(model)) }
        } catch (_: IOException) {}
    }

    private fun rateKey(model: SpeechModel) = doublePreferencesKey("speech.rate.${model.id}")

    private companion object {
        val MOBILE_DATA = booleanPreferencesKey("speech.mobile-data")
    }
}

sealed interface SpeechModelStatus {
    data object Absent : SpeechModelStatus

    data object Waiting : SpeechModelStatus

    data class Downloading(val received: Long, val total: Long) : SpeechModelStatus

    data object Ready : SpeechModelStatus

    data class Failed(val failure: ModelFailure?) : SpeechModelStatus

    data object Unsupported : SpeechModelStatus
}

class SpeechModelCheckException : Exception("The speech model failed its check and was deleted")

class SpeechModels(context: Context, val preferences: SpeechPreferences) {
    private val workManager = WorkManager.getInstance(context)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private val activities = context.getSystemService(ActivityManager::class.java)

    val model by lazy {
        SpeechModelChoice.forDownload(
            memory().totalMem,
            activities.isLowRamDevice,
            WhisperEngine.fastCpu,
        )
    }

    val store =
        ModelStore(
            context.noBackupFilesDir.resolve("models"),
            OkHttpClient.Builder().followSslRedirects(false).build(),
        )

    private val installed by lazy { MutableStateFlow(store.installed(model) != null) }

    val status: Flow<SpeechModelStatus> =
        flow {
                emitAll(
                    combine(workManager.getWorkInfosForUniqueWorkFlow(WORK), installed) {
                        infos,
                        ready ->
                        status(infos, ready, WhisperEngine.supported, model.bytes)
                    }
                )
            }
            .flowOn(Dispatchers.Default)

    suspend fun forRun(): Pair<SpeechModel, File>? {
        val installed =
            withContext(Dispatchers.IO) {
                SpeechCatalogue.ALL.filter { store.installed(it) != null }
            }
        val memory = memory()
        val chosen =
            SpeechModelChoice.forRun(installed, memory.availMem - memory.threshold) ?: return null
        store.verified(chosen)?.let {
            return chosen to it
        }
        refresh()
        throw SpeechModelCheckException()
    }

    private fun memory() = ActivityManager.MemoryInfo().also(activities::getMemoryInfo)

    suspend fun download(onMobileData: Boolean = false) =
        enqueue(
            if (onMobileData) ExistingWorkPolicy.REPLACE else ExistingWorkPolicy.KEEP,
            onMobileData,
        )

    fun allowMobileData(allowed: Boolean) {
        preferences.setMobileData(allowed) {
            scope.launch {
                if (restartsDownload(workManager.getWorkInfosForUniqueWorkFlow(WORK).first())) {
                    enqueue(ExistingWorkPolicy.REPLACE)
                }
            }
        }
    }

    fun cancel() {
        workManager.cancelUniqueWork(WORK)
    }

    suspend fun delete() {
        cancel()
        SpeechCatalogue.ALL.forEach {
            store.delete(it)
            preferences.forget(it)
        }
        installed.value = false
    }

    fun refresh() {
        installed.value = store.installed(model) != null
    }

    private suspend fun enqueue(policy: ExistingWorkPolicy, onMobileData: Boolean = false) {
        val mobileData = onMobileData || preferences.mobileData.first()
        val request =
            OneTimeWorkRequestBuilder<SpeechModelWorker>()
                .setConstraints(
                    Constraints.Builder()
                        .setRequiredNetworkType(
                            if (mobileData) NetworkType.CONNECTED else NetworkType.UNMETERED
                        )
                        .setRequiresStorageNotLow(true)
                        .build()
                )
                .build()
        workManager.enqueueUniqueWork(WORK, policy, request)
    }

    internal companion object {
        const val WORK = "speech-model"

        fun restartsDownload(infos: List<WorkInfo>): Boolean = infos.any { !it.state.isFinished }

        fun status(
            infos: List<WorkInfo>,
            ready: Boolean,
            supported: Boolean,
            bytes: Long,
        ): SpeechModelStatus {
            val info = infos.firstOrNull { !it.state.isFinished } ?: infos.firstOrNull()
            return when {
                !supported -> SpeechModelStatus.Unsupported
                ready -> SpeechModelStatus.Ready
                info == null -> SpeechModelStatus.Absent
                info.state == WorkInfo.State.RUNNING -> {
                    val total = info.progress.getLong(SpeechModelWorker.TOTAL, 0)
                    if (total > 0)
                        SpeechModelStatus.Downloading(
                            info.progress.getLong(SpeechModelWorker.RECEIVED, 0),
                            total,
                        )
                    else SpeechModelStatus.Downloading(0, bytes)
                }
                info.state == WorkInfo.State.ENQUEUED || info.state == WorkInfo.State.BLOCKED ->
                    SpeechModelStatus.Waiting
                info.state == WorkInfo.State.FAILED ->
                    SpeechModelStatus.Failed(
                        info.outputData.getString(SpeechModelWorker.FAILURE)?.let { name ->
                            ModelFailure.entries.firstOrNull { it.name == name }
                        }
                    )
                else -> SpeechModelStatus.Absent
            }
        }
    }
}
