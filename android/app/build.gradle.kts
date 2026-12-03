plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "com.sahfar.phonebridge"
    compileSdk = 35

    defaultConfig {
        applicationId = "com.sahfar.phonebridge"
        minSdk = 24
        targetSdk = 35
        // CI sets PB_VERSION / PB_BUILD so the phone app and the Windows app
        // built from the same commit carry the same version.
        versionCode = (System.getenv("PB_BUILD") ?: "1").toInt()
        versionName = System.getenv("PB_VERSION")?.removePrefix("v") ?: "0.1.0-dev"
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Signed with the debug key so CI can produce an installable APK
            // without secrets. Swap in a real keystore before publishing.
            signingConfig = signingConfigs.getByName("debug")
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
    lint {
        checkReleaseBuilds = false
        abortOnError = false
    }
}
