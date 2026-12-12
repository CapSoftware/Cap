#include <android/log.h>
#include <jni.h>

#include <atomic>
#include <cstdint>
#include <cstring>
#include <new>
#include <string>
#include <vector>

#include "whisper.h"

namespace {

constexpr const char *kTag = "CapSpeech";
constexpr jint kFields = 4;
constexpr jsize kMaxSamples = 16000 * 60 * 60;
constexpr jint kFailed = -1;
constexpr jint kCancelled = -2;

struct Engine {
    whisper_context *context = nullptr;
    std::atomic<bool> cancelled{false};
    std::atomic<int> progress{0};
    std::vector<jbyte> text;
    std::vector<jint> layout;
    std::vector<jfloat> probabilities;
};

Engine *engine_from(jlong handle) { return reinterpret_cast<Engine *>(static_cast<intptr_t>(handle)); }

void log_to_android(ggml_log_level level, const char *text, void *) {
    if (level == GGML_LOG_LEVEL_ERROR) {
        __android_log_write(ANDROID_LOG_ERROR, kTag, text);
    } else if (level == GGML_LOG_LEVEL_WARN) {
        __android_log_write(ANDROID_LOG_WARN, kTag, text);
    }
}

void report_abort(const char *message) {
    __android_log_print(ANDROID_LOG_FATAL, kTag, "ggml abort: %s", message ? message : "");
}

bool should_abort(void *data) { return static_cast<std::atomic<bool> *>(data)->load(); }

bool should_encode(whisper_context *, whisper_state *, void *data) {
    return !static_cast<std::atomic<bool> *>(data)->load();
}

void record_progress(whisper_context *, whisper_state *, int progress, void *data) {
    static_cast<std::atomic<int> *>(data)->store(progress);
}

}

extern "C" {

JNIEXPORT jlong JNICALL Java_so_cap_speech_WhisperNative_load(JNIEnv *env, jobject, jstring path) {
    if (path == nullptr) return 0;
    whisper_log_set(log_to_android, nullptr);
    ggml_set_abort_callback(report_abort);
    const char *chars = env->GetStringUTFChars(path, nullptr);
    if (chars == nullptr) return 0;
    std::string model(chars);
    env->ReleaseStringUTFChars(path, chars);
    auto *engine = new (std::nothrow) Engine();
    if (engine == nullptr) return 0;
    try {
        whisper_context_params params = whisper_context_default_params();
        params.use_gpu = false;
        engine->context = whisper_init_from_file_with_params(model.c_str(), params);
    } catch (...) {
        engine->context = nullptr;
    }
    if (engine->context == nullptr) {
        delete engine;
        return 0;
    }
    return static_cast<jlong>(reinterpret_cast<intptr_t>(engine));
}

JNIEXPORT void JNICALL Java_so_cap_speech_WhisperNative_free(JNIEnv *, jobject, jlong handle) {
    Engine *engine = engine_from(handle);
    if (engine == nullptr) return;
    whisper_free(engine->context);
    delete engine;
}

JNIEXPORT void JNICALL Java_so_cap_speech_WhisperNative_cancel(JNIEnv *, jobject, jlong handle) {
    Engine *engine = engine_from(handle);
    if (engine != nullptr) engine->cancelled.store(true);
}

JNIEXPORT void JNICALL Java_so_cap_speech_WhisperNative_arm(JNIEnv *, jobject, jlong handle) {
    Engine *engine = engine_from(handle);
    if (engine == nullptr) return;
    engine->cancelled.store(false);
    engine->progress.store(0);
}

JNIEXPORT jint JNICALL Java_so_cap_speech_WhisperNative_progress(JNIEnv *, jobject, jlong handle) {
    Engine *engine = engine_from(handle);
    return engine == nullptr ? 0 : engine->progress.load();
}

JNIEXPORT jint JNICALL Java_so_cap_speech_WhisperNative_transcribe(
    JNIEnv *env, jobject, jlong handle, jfloatArray samples, jint threads, jstring prompt) {
    Engine *engine = engine_from(handle);
    if (engine == nullptr || samples == nullptr) return kFailed;
    if (engine->cancelled.load()) return kCancelled;
    engine->text.clear();
    engine->layout.clear();
    engine->probabilities.clear();

    const jsize count = env->GetArrayLength(samples);
    if (count <= 0 || count > kMaxSamples) return kFailed;
    std::string initial;
    if (prompt != nullptr) {
        const char *chars = env->GetStringUTFChars(prompt, nullptr);
        if (chars == nullptr) return kFailed;
        initial.assign(chars);
        env->ReleaseStringUTFChars(prompt, chars);
    }

    try {
        std::vector<float> audio(static_cast<size_t>(count));
        env->GetFloatArrayRegion(samples, 0, count, audio.data());
        if (env->ExceptionCheck()) return kFailed;

        whisper_full_params params = whisper_full_default_params(WHISPER_SAMPLING_GREEDY);
        params.n_threads = threads < 1 ? 1 : (threads > 8 ? 8 : threads);
        params.language = "en";
        params.translate = false;
        params.print_progress = false;
        params.print_realtime = false;
        params.print_special = false;
        params.print_timestamps = false;
        params.token_timestamps = true;
        params.suppress_nst = true;
        params.initial_prompt = initial.empty() ? nullptr : initial.c_str();
        params.abort_callback = should_abort;
        params.abort_callback_user_data = &engine->cancelled;
        params.encoder_begin_callback = should_encode;
        params.encoder_begin_callback_user_data = &engine->cancelled;
        params.progress_callback = record_progress;
        params.progress_callback_user_data = &engine->progress;

        const int result = whisper_full(engine->context, params, audio.data(), count);
        if (engine->cancelled.load()) return kCancelled;
        if (result != 0) return kFailed;

        const whisper_token eot = whisper_token_eot(engine->context);
        const int segments = whisper_full_n_segments(engine->context);
        for (int segment = 0; segment < segments; ++segment) {
            const int tokens = whisper_full_n_tokens(engine->context, segment);
            for (int index = 0; index < tokens; ++index) {
                const whisper_token_data data = whisper_full_get_token_data(engine->context, segment, index);
                if (data.id >= eot) continue;
                const char *piece = whisper_full_get_token_text(engine->context, segment, index);
                if (piece == nullptr) continue;
                const size_t length = std::strlen(piece);
                engine->text.insert(engine->text.end(), piece, piece + length);
                engine->layout.push_back(static_cast<jint>(engine->text.size()));
                engine->layout.push_back(static_cast<jint>(data.t0 * 10));
                engine->layout.push_back(static_cast<jint>(data.t1 * 10));
                engine->layout.push_back(static_cast<jint>(segment));
                engine->probabilities.push_back(data.p);
            }
        }
    } catch (...) {
        engine->text.clear();
        engine->layout.clear();
        engine->probabilities.clear();
        return kFailed;
    }
    return static_cast<jint>(engine->probabilities.size());
}

JNIEXPORT jbyteArray JNICALL Java_so_cap_speech_WhisperNative_text(JNIEnv *env, jobject, jlong handle) {
    Engine *engine = engine_from(handle);
    if (engine == nullptr) return nullptr;
    const jsize size = static_cast<jsize>(engine->text.size());
    jbyteArray array = env->NewByteArray(size);
    if (array != nullptr && size > 0) env->SetByteArrayRegion(array, 0, size, engine->text.data());
    return array;
}

JNIEXPORT jintArray JNICALL Java_so_cap_speech_WhisperNative_layout(JNIEnv *env, jobject, jlong handle) {
    Engine *engine = engine_from(handle);
    if (engine == nullptr) return nullptr;
    const jsize size = static_cast<jsize>(engine->layout.size());
    if (size != static_cast<jsize>(engine->probabilities.size()) * kFields) return nullptr;
    jintArray array = env->NewIntArray(size);
    if (array != nullptr && size > 0) env->SetIntArrayRegion(array, 0, size, engine->layout.data());
    return array;
}

JNIEXPORT jfloatArray JNICALL Java_so_cap_speech_WhisperNative_probabilities(JNIEnv *env, jobject, jlong handle) {
    Engine *engine = engine_from(handle);
    if (engine == nullptr) return nullptr;
    const jsize size = static_cast<jsize>(engine->probabilities.size());
    jfloatArray array = env->NewFloatArray(size);
    if (array != nullptr && size > 0) env->SetFloatArrayRegion(array, 0, size, engine->probabilities.data());
    return array;
}

JNIEXPORT jstring JNICALL Java_so_cap_speech_WhisperNative_systemInfo(JNIEnv *env, jobject) {
    const char *info = whisper_print_system_info();
    return env->NewStringUTF(info == nullptr ? "" : info);
}

}
