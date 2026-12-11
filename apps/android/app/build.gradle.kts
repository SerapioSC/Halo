import java.util.Properties

plugins {
    id("com.android.application")
}

// Your own settings, kept out of git (local.properties):
//   aureola.host=<pc>.<tailnet>.ts.net         the address Aureola's phone panel shows
//   aureola.keystore=C:\\path\\aureola-release.jks  the key the app is signed with
//   aureola.keystore.password=...
val local = Properties().apply {
    rootProject.file("local.properties").takeIf { it.exists() }?.inputStream()?.use { load(it) }
}
val host: String = local.getProperty("aureola.host")
    ?: error("Set aureola.host in apps/android/local.properties (the address shown in Aureola's phone panel).")

android {
    namespace = "dev.aureola.app"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.aureola.app"
        minSdk = 26
        targetSdk = 35
        versionCode = 5
        versionName = "3.1"

        manifestPlaceholders["host"] = host
        // ?app= tells the page which Android app opened it (2: with "Controle do celular").
        resValue("string", "launch_url", "https://$host/?app=$versionCode")
        resValue(
            "string",
            "asset_statements",
            """[{"relation":["delegate_permission/common.handle_all_urls"],"target":{"namespace":"web","site":"https://$host"}}]""",
        )
    }

    signingConfigs {
        create("release") {
            local.getProperty("aureola.keystore")?.let { storeFile = file(it) }
            storePassword = local.getProperty("aureola.keystore.password")
            keyAlias = "aureola"
            keyPassword = local.getProperty("aureola.keystore.password")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName("release")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    // Opens the app in Chrome as a Trusted Web Activity: full screen, Chrome's own speech, voice and
    // notifications, with Aureola's icon, splash and name.
    implementation("com.google.androidbrowserhelper:androidbrowserhelper:2.5.0")
    // The link to the PC (WebSocket) and file transfers.
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    implementation("androidx.core:core:1.13.1")
}
