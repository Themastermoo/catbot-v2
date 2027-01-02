plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

val catbotVersionName: String = providers.environmentVariable("CATBOT_V2_VERSION").orElse("0.2.10-alpha.0").get()
val catbotVersionCode: Int = providers.environmentVariable("CATBOT_V2_ANDROID_CODE").orElse("5").get().toIntOrNull() ?: 5

android {
    namespace = "com.catbot.v2"
    compileSdk = 36
    buildToolsVersion = "36.0.0"

    defaultConfig {
        applicationId = "com.catbot.v2"
        minSdk = 26
        targetSdk = 36
        versionCode = catbotVersionCode
        versionName = catbotVersionName
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }
}
