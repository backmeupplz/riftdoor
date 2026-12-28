// Riftdoor for Android. It has no libraries but Kotlin's own and Riftdoor itself, which packaging/phone.sh builds first:
//   packaging/phone.sh android && android/gradlew -p android assembleDebug
plugins { id("com.android.application") version "9.4.1" }

repositories { google(); mavenCentral() }

android {
    namespace = "com.riftdoor"
    compileSdk = 36
    defaultConfig {
        applicationId = "com.riftdoor"
        minSdk = 26 // as in packaging/phone.sh
        targetSdk = 36
        versionCode = 301 // 0.3.1, spelled out because F-Droid looks for it here
        versionName = Regex("""^version = "(.+)"$""", RegexOption.MULTILINE).find(file("../Cargo.toml").readText())!!.groupValues[1]
        val expected = versionName!!.split(".").fold(0) { code, part -> code * 100 + part.toInt() }
        check(versionCode == expected) { "Riftdoor $versionName needs versionCode = $expected in android/build.gradle.kts" }
    }
    sourceSets["main"].jniLibs.directories.add("build/jniLibs")
    // Already stripped. Compressed, the three make a download of 3 MB instead of 6.
    packaging.jniLibs { keepDebugSymbols += "**/*.so"; useLegacyPackaging = true }
    // A list of dependencies that only Google can read.
    dependenciesInfo { includeInApk = false; includeInBundle = false }
    buildFeatures { buildConfig = true }
    lint { warningsAsErrors = true; disable += listOf("GradleDependency", "AndroidGradlePluginVersion", "OldTargetApi") }
    buildTypes {
        // Unsigned: packaging/sign.sh signs it, where nothing that builds it can see the key.
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            vcsInfo.include = false
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard.pro")
        }
    }
}
