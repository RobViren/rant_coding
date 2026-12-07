plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "app.soapbox"
    compileSdk { version = release(37) { minorApiLevel = 2 } }
    defaultConfig {
        applicationId = "app.soapbox"
        minSdk = 29
        targetSdk = 36
        versionCode = 1
        versionName = "0.1"
        ndk { abiFilters += "arm64-v8a" }
    }
    buildFeatures { compose = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

val repo = rootDir.parentFile
val rustLibs = layout.buildDirectory.dir("rustJniLibs").get().asFile
val cargoNdk by tasks.registering(Exec::class) {
    workingDir = repo
    commandLine(
        "${System.getProperty("user.home")}/.cargo/bin/cargo", "ndk", "-t", "arm64-v8a", "-P", "29",
        "-o", rustLibs.path, "build", "--release", "-p", "soapbox-jni",
    )
}
android.sourceSets.getByName("main").jniLibs.directories.add(rustLibs.path)
tasks.named("preBuild") { dependsOn(cargoNdk) }

val dist by tasks.registering(Copy::class) {
    from(layout.buildDirectory.file("outputs/apk/debug/app-debug.apk"))
    into(File(repo, "dist"))
    rename { "soapbox-debug.apk" }
}
tasks.matching { it.name == "assembleDebug" }.configureEach { finalizedBy(dist) }

dependencies {
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.material3)
    implementation(libs.compose.ui)
    implementation(libs.activity.compose)
    implementation(libs.lifecycle.runtime.compose)
    implementation(libs.lifecycle.viewmodel.compose)
    implementation(libs.coroutines.android)
    implementation(libs.okhttp)
    implementation(libs.core)
    implementation(libs.core.telecom)
}
