import com.android.build.api.artifact.ScopedArtifact
import com.android.build.api.variant.HostTestBuilder
import com.android.build.api.variant.ScopedArtifacts
import com.android.tools.r8.ClassFileConsumer
import com.android.tools.r8.Diagnostic
import com.android.tools.r8.DiagnosticsHandler
import com.android.tools.r8.R8
import com.android.tools.r8.R8Command

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.kotlin.serialization)
    alias(libs.plugins.androidx.baselineprofile)
}

val uploadKeystore = providers.environmentVariable("CAP_UPLOAD_KEYSTORE").orNull
val uploadStorePassword = providers.environmentVariable("CAP_UPLOAD_STORE_PASSWORD").orNull
val uploadKeyAlias = providers.environmentVariable("CAP_UPLOAD_KEY_ALIAS").orNull
val uploadKeyPassword = providers.environmentVariable("CAP_UPLOAD_KEY_PASSWORD").orNull
val uploadSigningParts =
    listOf(uploadKeystore, uploadStorePassword, uploadKeyAlias, uploadKeyPassword)
val uploadSigningRequested = uploadSigningParts.any { it != null }

require(!uploadSigningRequested || uploadSigningParts.all { !it.isNullOrBlank() }) {
    "CAP_UPLOAD_KEYSTORE, CAP_UPLOAD_STORE_PASSWORD, CAP_UPLOAD_KEY_ALIAS and " +
        "CAP_UPLOAD_KEY_PASSWORD must either all be set or all be absent."
}

if (uploadSigningRequested) {
    require(file(requireNotNull(uploadKeystore)).isFile) {
        "CAP_UPLOAD_KEYSTORE does not point at a file: $uploadKeystore"
    }
}

val capVersionCodeInput =
    providers
        .environmentVariable("CAP_ANDROID_VERSION_CODE")
        .orElse(providers.environmentVariable("GITHUB_RUN_NUMBER"))
        .orNull
val capVersionCode = capVersionCodeInput?.toIntOrNull()

require(capVersionCodeInput == null || (capVersionCode != null && capVersionCode > 0)) {
    "CAP_ANDROID_VERSION_CODE or GITHUB_RUN_NUMBER must be a positive integer."
}

if (file("google-services.json").isFile) {
    apply(plugin = "com.google.gms.google-services")
}

android {
    namespace = "so.cap.mobile"
    ndkVersion = "30.0.16248370"
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }

    defaultConfig {
        applicationId = "so.cap.mobile"
        minSdk = 29
        targetSdk = 37
        versionCode = capVersionCode ?: 1
        versionName = "1.0.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        buildConfigField("boolean", "WEB_UPGRADE", "false")
    }

    signingConfigs {
        if (uploadSigningRequested) {
            create("release") {
                storeFile = file(requireNotNull(uploadKeystore))
                storePassword = requireNotNull(uploadStorePassword)
                keyAlias = requireNotNull(uploadKeyAlias)
                keyPassword = requireNotNull(uploadKeyPassword)
            }
        }
    }

    buildTypes {
        debug {
            applicationIdSuffix = ".debug"
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
            if (uploadSigningRequested) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
        // The baseline profile plugin owns these two. They measure and profile the release code
        // against a server on localhost, under their own application id, and are never shipped.
        listOf("benchmarkRelease", "nonMinifiedRelease").forEach { name ->
            create(name) {
                initWith(getByName("release"))
                applicationIdSuffix = ".benchmark"
                signingConfig = signingConfigs.getByName("debug")
                matchingFallbacks += "release"
            }
        }
    }

    sourceSets {
        getByName("debug") {
            kotlin.directories += "src/localServer/kotlin"
            res.directories += "src/localServer/res"
        }
        listOf("benchmarkRelease", "nonMinifiedRelease").forEach { name ->
            getByName(name) {
                kotlin.directories += listOf("src/benchmark/kotlin", "src/localServer/kotlin")
                res.directories += "src/localServer/res"
            }
        }
    }

    // Cap is only in English. Without this the libraries' own words ship in 85 other languages, and
    // a phone set to one of them would mix them into Cap's English.
    androidResources {
        localeFilters += "en"
    }

    buildFeatures {
        buildConfig = true
        compose = true
    }

    lint {
        warningsAsErrors = true
        disable += "NewerVersionAvailable"
        disable += "GradleDependency"
        abortOnError = true
        baseline = file("lint-baseline.xml")
    }
}

kotlin {
    jvmToolchain(17)
    compilerOptions {
        allWarningsAsErrors = true
    }
}

composeCompiler {
    stabilityConfigurationFiles.add(layout.projectDirectory.file("compose-stability.conf"))
    // -PcomposeReports writes which composables can be skipped and why not to app/build/compose.
    if (providers.gradleProperty("composeReports").isPresent) {
        reportsDestination = layout.buildDirectory.dir("compose")
        metricsDestination = layout.buildDirectory.dir("compose")
    }
}

val releaseShrinkTestLibrary: Configuration = configurations.create("releaseShrinkTestLibrary")

dependencies {
    implementation(project(":capkit"))
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.browser)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.compose.material3.adaptive)
    implementation(libs.androidx.graphics.core)
    implementation(libs.androidx.navigation3.runtime)
    implementation(libs.androidx.profileinstaller)
    implementation(libs.androidx.navigation3.ui)
    implementation(libs.coil.compose.core)
    implementation(libs.coil.network.okhttp)
    implementation(libs.datastore.preferences.core)
    implementation(libs.kotlinx.coroutines.android)
    implementation(libs.media3.datasource.okhttp)
    implementation(libs.media3.effect)
    implementation(libs.media3.exoplayer)
    implementation(libs.media3.exoplayer.hls)
    implementation(libs.media3.session)
    implementation(libs.media3.transformer)
    implementation(libs.media3.ui.compose)
    implementation(libs.okhttp)
    implementation(libs.work.runtime)

    implementation(project(":media"))
    implementation(project(":speech"))
    baselineProfile(project(":baselineprofile"))

    testImplementation(libs.junit)
    releaseShrinkTestLibrary(libs.junit)
    testImplementation(libs.kotlinx.coroutines.test)

    androidTestImplementation(platform(libs.androidx.compose.bom))
    androidTestImplementation(libs.androidx.compose.ui.test.junit4)
    androidTestImplementation(libs.androidx.test.espresso.core)
    androidTestImplementation(libs.androidx.test.ext.junit)
    androidTestImplementation(libs.androidx.test.runner)
    androidTestImplementation(libs.androidx.test.uiautomator)
}

abstract class ShrinkReleaseUnitTest : DefaultTask() {
    @get:Classpath abstract val programJars: ListProperty<RegularFile>

    @get:Classpath abstract val programDirectories: ListProperty<Directory>

    @get:Classpath abstract val testJars: ListProperty<RegularFile>

    @get:Classpath abstract val testDirectories: ListProperty<Directory>

    @get:Classpath abstract val libraryJars: ConfigurableFileCollection

    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val configuration: RegularFileProperty

    @get:OutputDirectory abstract val output: DirectoryProperty

    @TaskAction
    fun shrink() {
        val rules = temporaryDir.resolve("rules.pro")
        rules.writeText(
            configuration
                .get()
                .asFile
                .readLines()
                .filterNot { it.startsWith("-print") }
                .joinToString("\n") +
                "\n-keep class so.cap.mobile.ReleaseShrinkTest { public <init>(); @org.junit.Test public void *(); }\n" +
                "-keepattributes RuntimeVisibleAnnotations\n"
        )
        val out = output.get().asFile
        out.deleteRecursively()
        out.mkdirs()
        val classFiles =
            (programDirectories.get() + testDirectories.get()).flatMap { directory ->
                directory.asFile
                    .walk()
                    .filter { it.isFile && it.extension == "class" }
                    .map { it.toPath() }
                    .toList()
            }
        val command =
            R8Command.builder(
                    object : DiagnosticsHandler {
                        override fun info(info: Diagnostic) = Unit
                    }
                )
                .addProgramFiles((programJars.get() + testJars.get()).map { it.asFile.toPath() })
                .addProgramFiles(classFiles)
                .addLibraryFiles(libraryJars.files.map { it.toPath() })
                .addProguardConfigurationFiles(rules.toPath())
                .setProgramConsumer(ClassFileConsumer.DirectoryConsumer(out.toPath()))
                .build()
        R8.run(command)
    }
}

androidComponents {
    // The baseline profile plugin points these source sets at the release manifest, so theirs has
    // to
    // be added to the variant instead.
    listOf("benchmarkRelease", "nonMinifiedRelease").forEach { name ->
        onVariants(selector().withBuildType(name)) { variant ->
            variant.sources.manifests.addStaticManifestFile("src/benchmark/AndroidManifest.xml")
        }
    }
    beforeVariants(selector().withBuildType("release")) { variant ->
        variant.hostTests.getValue(HostTestBuilder.UNIT_TEST_TYPE).enable = true
    }
    onVariants(selector().withBuildType("release")) { variant ->
        val classes = layout.buildDirectory.dir("intermediates/release_shrunk_unit_test")
        val shrink =
            tasks.register<ShrinkReleaseUnitTest>("shrinkReleaseUnitTest") {
                dependsOn("minifyReleaseWithR8")
                configuration.set(
                    layout.buildDirectory.file("outputs/mapping/release/configuration.txt")
                )
                libraryJars.from(sdkComponents.bootClasspath, releaseShrinkTestLibrary)
                output.set(classes)
            }
        variant.artifacts
            .forScope(ScopedArtifacts.Scope.ALL)
            .use(shrink)
            .toGet(
                ScopedArtifact.CLASSES,
                ShrinkReleaseUnitTest::programJars,
                ShrinkReleaseUnitTest::programDirectories,
            )
        variant.hostTests[HostTestBuilder.UNIT_TEST_TYPE]!!
            .artifacts
            .forScope(ScopedArtifacts.Scope.PROJECT)
            .use(shrink)
            .toGet(
                ScopedArtifact.CLASSES,
                ShrinkReleaseUnitTest::testJars,
                ShrinkReleaseUnitTest::testDirectories,
            )
        tasks.register<Test>("testReleaseShrunkUnitTest") {
            description = "Runs the release unit tests against the classes R8 shrinks for release."
            group = "verification"
            testClassesDirs = files(shrink.flatMap { it.output })
            classpath =
                files(
                    shrink.flatMap { it.output },
                    releaseShrinkTestLibrary,
                    sdkComponents.bootClasspath,
                )
            useJUnit()
        }
    }
}

tasks.withType<Test>().configureEach {
    systemProperty(
        "capFixtures",
        rootDir.resolve("../mobile-ios/CapKit/Tests/CapKitTests/Fixtures").absolutePath,
    )
}
