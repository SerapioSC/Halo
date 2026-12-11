import java.util.Properties

plugins {
    id("com.android.application")
}

// Your own settings, kept out of git (local.properties):
//   halo.host=<pc>.<tailnet>.ts.net         the address Halo's phone panel shows
//   halo.keystore=C:\\path\\halo-release.jks  the key the app is signed with
//   halo.keystore.password=...
val local = Properties().apply {
    rootProject.file("local.properties").takeIf { it.exists() }?.inputStream()?.use { load(it) }
}
val host: String = local.getProperty("halo.host")
    ?: error("Set halo.host in apps/android/local.properties (the address shown in Halo's phone panel).")

android {
    namespace = "dev.halo.app"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.halo.app"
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
            local.getProperty("halo.keystore")?.let { storeFile = file(it) }
            storePassword = local.getProperty("halo.keystore.password")
            keyAlias = "halo"
            keyPassword = local.getProperty("halo.keystore.password")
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
    // notifications, with Halo's icon, splash and name.
    implementation("com.google.androidbrowserhelper:androidbrowserhelper:2.5.0")
    // The link to the PC (WebSocket) and file transfers.
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    implementation("androidx.core:core:1.13.1")
}
