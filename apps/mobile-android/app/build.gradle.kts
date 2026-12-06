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
        versionCode = 1
        versionName = "1.0.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        buildConfigField("boolean", "WEB_UPGRADE", "false")
    }

    buildTypes {
        debug {
            applicationIdSuffix = ".debug"
        }
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"))
        }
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

val releaseShrinkTestLibrary: Configuration = configurations.create("releaseShrinkTestLibrary")

dependencies {
    implementation(project(":capkit"))
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.activity.compose)
    implementation(libs.androidx.browser)
    implementation(libs.androidx.compose.material3)
    implementation(libs.androidx.compose.material3.adaptive)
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
