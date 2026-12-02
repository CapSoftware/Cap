package so.cap.mobile

import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import so.cap.mobile.app.SpeechModels

suspend fun SpeechModels.installFromFixture(): File {
    val fixture =
        checkNotNull(InstrumentationRegistry.getArguments().getString("capFixtureUrl")) {
            "The speech tests need capFixtureUrl to serve the model"
        }
    return store.verified(model)
        ?: store.download(model.copy(url = "$fixture/media/${model.fileName}"))
}
