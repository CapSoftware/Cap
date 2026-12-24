# Cap for Android

Native Android app for Cap, written in Kotlin and Jetpack Compose. So far it holds `capkit`, the client core the screens will be built on, and an app with the design system, sign-in and the tab shell, whose pages are still placeholders apart from a first Settings page and the camera and screen recorder. [PLAN.md](PLAN.md) holds the audit of the iOS app and the plan for the rest.

## Layout

- `capkit/` is a plain Kotlin module on the JVM with no Android imports, the counterpart of the Foundation-only CapKit Swift package. It holds the server environment and its URL rules, the share-link, deep-link and sign-in callback parsers, the JSON models with their lenient decoding, the error model, the API client with every mobile endpoint, the text formatting helpers, UploadEngine (request building and sending for S3 POST, PUT and Drive resumable targets), and the recording job with its upload state machine (`Recording.kt`, `RecordingUploads.kt`), which uploads a recording's segments while it records and finishes a recording the app was killed in. It has no UI. It stores three things, each under a directory the app hands it: the snapshot cache, JSON files with one directory per user; PendingUploads, the file-upload records that survive relaunch; and each recording's `job.json` beside its segments.
- `media/` is an Android library, `so.cap.media`, for everything that touches codecs. `SegmentWriter` owns an H.264 and an AAC encoder and a fragmented MP4 writer per track, and turns frames drawn into its input surface and 48 kHz mono PCM into the `init.mp4` and numbered `.m4s` segments the Cap server takes a recording as. It names the files as the iOS recorder does (`video_init.mp4`, `video_000001.m4s`) and reports each one, with its index and duration, on its own thread.
- `app/` is the Android application, `so.cap.mobile`. With no saved session it opens on the sign-in screen, under `features/auth/`: an emailed code, or Google through the browser, which returns to the app at `cap://auth`. With one it opens on the tab shell: Caps and Analytics pages, which are placeholders for now, a Settings page under `features/settings/` that so far holds the version and Sign out, and a Record action that opens the camera recorder under `features/record/`: `RecordModel` is its state machine, `CameraRecorder` carries out its commands with the `media` module, and `app/RecordingCoordinator.kt` keeps the recent recordings list, copies the newest link and feeds each recording's upload to the upload notifications. In Screen mode the record button asks for capture consent and starts `services/ScreenRecordingService.kt`, a foreground service that records the screen through `media/ScreenCapture.kt` with the microphone or the sound of other apps, shows the time and a Stop button in its notification, and uploads segments as it records. `designsystem/` holds the theme and the shared components, and `app/src/debug` adds a gallery activity that shows every one of them. `services/RecordingUploadWorker.kt` finishes uploading a recording after it stops, as WorkManager work with a foreground notification, and the debug build's `PatternRecorderActivity` records a generated test pattern through the `media` module and uploads it, so the recording path can be checked against a server before any capture code exists.
- `gradle/libs.versions.toml` is the one place versions are pinned. The Gradle wrapper is checked in with its distribution checksum.

The directory has no `package.json`, so it is not a Bun workspace member and has no Turbo task. Gradle is the only build tool here.

## Develop

You need JDK 17 and an Android SDK with the API 37.2 platform (`platforms;android-37.2`). The Android Gradle plugin downloads its default Build Tools, 36.0.0, into the SDK on the first build if the SDK licences have been accepted. The `speech` module builds whisper.cpp from source, so it also needs NDK 30.0.16248370 and CMake 4.1.2 (`sdkmanager --install "ndk;30.0.16248370" "cmake;4.1.2"`), and downloads the pinned whisper.cpp release tarball on the first build.

```sh
export JAVA_HOME=/path/to/jdk-17
export ANDROID_HOME=$HOME/Library/Android/sdk
```

Run the checks from this directory. This is also what CI runs, apart from the debug build:

```sh
./gradlew spotlessCheck :capkit:test :app:testDebugUnitTest :app:lintDebug :app:assembleDebug :app:assembleRelease :media:testDebugUnitTest :media:lintDebug :speech:lintDebug
```

The `media` module's instrumented tests drive real encoders, so they need a running emulator or a connected device:

```sh
./gradlew :media:connectedDebugAndroidTest
```

The media module declares the camera and microphone permissions because Lint requires the module that uses them to declare them. Its camera tests run on any emulator with cameras. The upright-picture test needs the emulator started with `-camera-back imagefile:<gradient>.png -camera-front imagefile:<gradient>.png` (red rising left to right, green rising top to bottom) and `-Pandroid.testInstrumentationRunnerArguments.cameraScene=gradient`. On API 29 that image camera's clock runs slow, so run only the upright test there. The camera tests make their real-time checks only when the emulator's cameras deliver 29 frames a second, and report them as skipped otherwise; each writes the measured rates to `camera-rate.txt` beside its recording.

- `:app:testDebugUnitTest` runs the app's JVM unit tests: the toast timing, the image request rules, the thumbnail, the credential vault, the app phases, the sign-in model, the session and library models, the Cap detail model, the player controls, the media request rules, the playback preferences, the backup rules, the camera recorder's states and its recent recordings list and, for the debug build, the launch arguments.
- `spotlessCheck` checks Kotlin sources and Gradle scripts against ktfmt in the kotlinlang style. `./gradlew spotlessApply` rewrites them.
- Kotlin warnings fail the build in every module.
- Android Lint treats warnings as errors. `app/lint-baseline.xml` and `media/lint-baseline.xml` are empty and should stay empty.

## capkit tests

`./gradlew :capkit:test` runs on the JVM, with no emulator and no network beyond loopback.

- The client tests send real requests with OkHttp to an HTTP server from the JDK bound to 127.0.0.1, and check the method, path, query, headers and body that arrive. There are no mocks and no sleeps.
- The decoding tests read the five JSON fixtures of the iOS tests in place, from `apps/mobile-ios/CapKit/Tests/CapKitTests/Fixtures`, which `capkit/build.gradle.kts` adds as a test resource directory. The files are not copied, so a change to a fixture reaches both clients, and CI runs the Android job when that directory changes.
- `capkit/src/test/resources/relative-dates.txt` is relative-date text recorded from Swift's formatter for the en_US locale. The formatting tests compare against it, because the JVM has no formatter that produces the same wording.

Any decision about where an HTTP request may go, or which URL may carry the API key, is made with OkHttp's own URL parser, the one that sends the request. Load a URL with OkHttp, or load the form `SafeUrl.media` returns, so that the loader and the check read the same host.

## Run on an emulator

```sh
adb install -r app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n so.cap.mobile.debug/so.cap.mobile.MainActivity
```

Debug builds read two launch extras, the Android form of the iOS app's `CAP_API_BASE_URL` and `CAP_DEBUG_SESSION`, so the app can be driven against the fixture server of the iOS app with no real account:

```sh
python3 ../mobile-ios/Fixtures/server.py 4310
adb reverse tcp:4310 tcp:4310
adb shell am start -S -n so.cap.mobile.debug/so.cap.mobile.MainActivity \
  --es capApiBaseUrl http://localhost:4310 \
  --es capDebugSession 0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e:user_richie
```

- `capApiBaseUrl` points the app at another server until the process ends: any https origin, or http on a local development host. It is read when `MainActivity` is created, so pass `-S` to start from a stopped app.
- `capDebugSession` is `<API key>:<user id>` and saves that session before the first screen, only when the server is a local development host. Leave it out to reach the sign-in screen; on the fixture any email signs in with the code 123456.
- Both are read by code in `app/src/localServer`, which only the debug build and the two benchmark builds compile. A release build ignores them.

Debug builds also carry a component gallery. `section` is optional and takes one of `foundations`, `controls`, `panels`, `buttons`, `text`, `badges`, `toasts`, `images`, `thumbnails`, `emptystates` or `skeletons`; `theme` takes `light` or `dark` and `fontScale` a number, and both default to the system setting. The gallery loads its sample images through the real image pipeline from a small HTTP server it runs on the device's loopback address.

```sh
adb shell am start -n so.cap.mobile.debug/so.cap.mobile.GalleryActivity --es section thumbnails --es theme dark --ef fontScale 2.0
```

The instrumented tests need a running emulator or device. They render every gallery component in light, in dark and at font scale 2.0 and fail if any text is clipped or truncated, they drive the tab shell and the recorder screen, and they drive sign-in, sign-out and a rejected session against the fixture server. For those the fixture has to be running and reachable from the device at `http://localhost:4310`, which is what the two commands at the top of this section set up.

```sh
./gradlew :app:connectedDebugAndroidTest
```

`SpeechEngineTest` and `TranscriptionTest` run the real speech model, so on their first run they download the model the device would use (`base.en`, 82 MB, or `tiny.en`, 32 MB, on phones under 3 GB or without the Arm dot product instructions) and need network access.

If the fixture listens somewhere else, say where:

```sh
./gradlew :app:connectedDebugAndroidTest -Pandroid.testInstrumentationRunnerArguments.capFixtureUrl=http://localhost:4314
```

## Debug and release builds

- Debug builds install as `so.cap.mobile.debug`, so a debug and a release build can sit on one device.
- Only debug builds allow HTTP, and only to `localhost` and `127.0.0.1`, through `app/src/localServer/res/xml/network_security_config.xml`, which the two benchmark build types share. Release builds carry no network security config.
- Release builds are unsigned by default when no signing variables are set, and R8 shrinks and obfuscates them with Android's optimising defaults and the rules the libraries ship. No app rules are needed so far. `./gradlew :app:testReleaseShrunkUnitTest` runs R8 again over the release classes with the release configuration, writing class files instead of DEX, and runs `app/src/testRelease` against the result: a Caps back stack saved and restored through Navigation 3's serialiser, which finds each route's serialiser by reflection, the iOS fixtures decoded and passed through the snapshot cache, and pending uploads written and read back.
- To produce a signed release locally, set all four environment variables (`CAP_UPLOAD_KEYSTORE`, `CAP_UPLOAD_STORE_PASSWORD`, `CAP_UPLOAD_KEY_ALIAS` and `CAP_UPLOAD_KEY_PASSWORD`); setting only a subset fails the build. `versionCode` defaults to `1` locally and can be overridden with `CAP_ANDROID_VERSION_CODE` (falling back to `GITHUB_RUN_NUMBER`). The Google Services Gradle plugin is applied only when `app/google-services.json` is present.
- `.github/workflows/android-release.yml` builds a signed AAB on `android-v*` tags or manual `workflow_dispatch` and uploads both `app-release.aab` and `mapping.txt` as a workflow artifact. It requires the GitHub Actions secrets `CAP_UPLOAD_KEYSTORE_BASE64`, `CAP_UPLOAD_STORE_PASSWORD`, `CAP_UPLOAD_KEY_ALIAS` and `CAP_UPLOAD_KEY_PASSWORD`. Optional secrets are `GOOGLE_SERVICES_JSON` (written to `app/google-services.json` before building) and `PLAY_SERVICE_ACCOUNT_JSON` (enables uploading to the Play internal testing track on tag pushes or when the manual `upload_to_play` input is checked).
- minSdk is 29 and targetSdk is 37. compileSdk is 37.2 because Compose 1.13.0 only compiles against API 37.1 or later.
- Backup is switched off (`allowBackup="false"`) and both backup rule files exclude every domain, for cloud backup and for device transfer. The saved session is a file in the no-backup directory, sealed with a key that stays in the Android Keystore, so it is neither copied off the device nor readable on it.

## Benchmarks and profiles

`baselineprofile/` is a test module that drives the release code. Two build types exist only for it, both installed as `so.cap.mobile.benchmark` and never shipped:

- `benchmarkRelease` is the release build, minified and not debuggable. The benchmarks measure it.
- `nonMinifiedRelease` is the same without obfuscation. The profiles are recorded from it.

Started once with `capApiBaseUrl` and `capDebugSession`, they remember the server and stay signed in, so each measured start is the launcher's own intent. `StartupBenchmark` times cold, warm and hot starts to the first frame and to home's content, `ScreenBenchmark` times the library, scrolling, the first video frame, mode switches and the Studio editor, and `MemoryTour` keeps the app busy for three minutes.

The app ships the baseline and startup profiles in `app/src/release/generated/baselineProfiles`, and ProfileInstaller compiles the baseline profile ahead of time on devices that install the app from outside the Play Store. `BaselineProfileGenerator` records them from a signed-in session: start, library, a Cap, playback, Studio and settings. It needs an API 33 or later device, or a rooted one on API 28 or later.

`-PcomposeReports` writes the Compose compiler's stability report to `app/build/compose`. `app/compose-stability.conf` lists the `capkit` models that never change after they are made.

## Dependencies and licences

Read from each artefact's published POM on 30 November 2026, and AndroidX Browser's, Media3's, DataStore's, Material 3 Adaptive's and the baseline profile libraries' on 1 December 2026, and Media3 Transformer's and what it brings in on 2 December 2026, and AndroidX Graphics core's on 23 December 2026.

| Scope | Dependency | Licence |
|---|---|---|
| Shipped in the app | Jetpack Compose (BOM 2026.11.01, Material 3 1.5.0), ProfileInstaller 1.4.1, AndroidX Activity Compose 1.13.0, AndroidX Browser 1.10.0, Navigation 3 1.2.2, kotlinx.coroutines 1.11.0, Coil 3.6.3 (`coil-compose-core`, `coil-network-okhttp`), OkHttp 5.5.1, Media3 1.11.1 (`media3-exoplayer`, `media3-exoplayer-hls`, `media3-datasource-okhttp`, `media3-ui-compose`, `media3-session`, `media3-muxer`, `media3-effect`), DataStore Preferences core 1.3.0, WorkManager 2.12.0 (`work-runtime`), AndroidX Graphics core 1.0.4 (`graphics-core`, for ink drawn straight to the front buffer), AndroidX Window core 1.5.0 (`window-core`, for the width and height a tablet layout starts at), `capkit` and what they bring in: 201 artefacts on the release runtime classpath. They are AndroidX, Kotlin, kotlinx, Compose Multiplatform, Coil, OkHttp and Okio libraries, plus Accompanist Drawable Painter, JSpecify, JetBrains annotations, Guava and the annotation libraries Guava brings in with Media3 (JSR 305, Error Prone annotations, J2ObjC annotations, Checker Framework qualifiers) | Apache 2.0 for 199 of them; 196 state it in their own POM; Guava 33.3.1-android, `failureaccess` 1.0.2 and the empty `listenablefuture` state none and inherit it from `guava-parent`. `androidx.datastore:datastore-preferences-external-protobuf`, DataStore's repackaged copy of Protocol Buffers, is BSD 3-Clause. `org.checkerframework:checker-qual` 3.43.0 is MIT |
| Shipped in the app | The Studio background wallpapers, eight of the desktop app's images in `apps/desktop-gpui/assets/backgrounds` and their thumbnails, converted to WebP | Cap's own artwork, from this repository |
| Shipped in the app | The Cap logo and wordmark on the sign-in screen, converted without loss to WebP from the iOS app's `CapLogoLarge` and `CapWordmark` images | Cap's own artwork, from this repository |
| Shipped in the app | The Google mark on "Continue with Google", the iOS app's `GoogleLogo` image as a vector drawable | From this repository; the mark is a trademark of Google |
| Shipped in the app | Interface icons, drawn for Cap on a 24 dp grid with a 1.75 dp round stroke, as vector drawables in `app/src/main/res/drawable` | Part of this repository |
| Shipped in the app | [whisper.cpp](https://github.com/ggml-org/whisper.cpp) 1.9.6 with the ggml it includes, built from the release tarball pinned by SHA-256 in `speech/src/main/cpp/CMakeLists.txt` and patched by `flash-dtw.cmake` beside it and linked into `libcapspeech.so` and, for arm64 CPUs without dot product, `libcapspeech_armv8.so` | MIT, from that repository's LICENSE file |
| Shipped in the app | LLVM libc++ from NDK 30.0.16248370, linked statically into `libcapspeech.so` and `libcapspeech_armv8.so` | Apache 2.0 with LLVM exceptions |
| Downloaded on demand | OpenAI's Whisper `base.en` model, or `tiny.en` on phones under 3 GB or without the Arm dot product instructions, in quantised ggml format (`ggml-base.en-q8_0.bin`, `ggml-tiny.en-q5_1.bin`), from [ggerganov/whisper.cpp](https://huggingface.co/ggerganov/whisper.cpp) on Hugging Face at a pinned revision and checked against a pinned SHA-256; not part of the APK | MIT, from that model card on 2 December 2026 and OpenAI's whisper repository |
| Shipped in the app | [Instrument Sans](https://github.com/Instrument/instrument-sans) Medium, [Instrument Serif](https://github.com/Instrument/instrument-serif) Regular and [Geist](https://github.com/vercel/geist-font) Regular and Medium. Static TrueType instances of the Latin fonts in the *Right here.* kit, with Android fallback for other scripts. | SIL Open Font License 1.1, including all three notices in `app/src/main/assets/fonts/RIGHT_HERE_OFL.txt` |
| `capkit` | kotlinx.serialization JSON 1.13.0 and the kotlinx-serialization-core it brings in | Apache 2.0 |
| `capkit` | OkHttp 5.5.1 and the Okio 3.18.1 it brings in | Apache 2.0 |
| `capkit` | kotlinx.coroutines core 1.11.0 and the JetBrains annotations 23.0.0 it brings in | Apache 2.0 |
| Tests only | kotlinx.coroutines test 1.11.0 | Apache 2.0 |
| Tests only | JUnit 4.13.2 | Eclipse Public License 1.0 |
| Tests only | Hamcrest core 1.3, brought in by JUnit | New BSD, stated in `hamcrest-parent` |
| Tests only | Compose UI test (`ui-test-junit4` from the BOM), AndroidX Test ext JUnit 1.3.0, runner 1.7.0, Espresso core 3.7.0 and UI Automator 2.4.1 (with `uiautomator-shell`), and what they bring in: 16 artefacts that are not in the app, among them `javax.inject` | Apache 2.0 for all 16 |
| Tests only | Hamcrest library 1.3, brought in by Espresso | New BSD, stated in `hamcrest-parent` |
| Tests only | Two `/proc/cpuinfo` dumps of a Snapdragon 625 phone (arm64 and 32-bit), copied from [pytorch/cpuinfo](https://github.com/pytorch/cpuinfo) `test/cpuinfo/xiaomi-redmi-note-4*.log` into `capkit/src/test/resources/cpuinfo` | BSD 2-Clause, from that repository's LICENSE file |
| Baseline profile generator | Macrobenchmark JUnit4 and its trace reader 1.5.0 (`benchmark-macro-junit4`, `benchmark-traceprocessor`) and what they bring that the instrumented tests do not: 15 artefacts, among them the Perfetto tracing libraries, Moshi 1.13.0 and the Wire runtime 6.4.0 | Apache 2.0 for all 15 |
| Build | Android Gradle plugin 9.5.3 | Apache 2.0 |
| Build | Kotlin Gradle plugin, Compose compiler plugin and serialization plugin 2.4.21 | Apache 2.0 |
| Build | Spotless Gradle plugin 8.12.0, ktfmt 0.64 | Apache 2.0 |
| Build | Baseline Profile Gradle plugin 1.5.0 | Apache 2.0 |
| Build | Android NDK 30.0.16248370 and CMake 4.1.2, from the Android SDK | Android Software Development Kit License; CMake is BSD 3-Clause |

The build plugins' own dependencies were not surveyed; they run on the build machine and are not part of the app. To list what ships:

```sh
./gradlew -q :app:dependencies --configuration releaseRuntimeClasspath
```
