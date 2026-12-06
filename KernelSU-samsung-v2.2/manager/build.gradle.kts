plugins {
    alias(libs.plugins.agp.app) apply false
    alias(libs.plugins.kotlin) apply false
    alias(libs.plugins.compose.compiler) apply false
}

extra["androidMinSdkVersion"] = 31
extra["androidTargetSdkVersion"] = 37
extra["androidCompileSdkVersion"] = 37
extra["androidCompileSdkVersionMinor"] = 0
extra["androidBuildToolsVersion"] = "37.0.0"
extra["androidCompileNdkVersion"] = libs.versions.ndk.get()
extra["androidSourceCompatibility"] = JavaVersion.VERSION_21
extra["androidTargetCompatibility"] = JavaVersion.VERSION_21
extra["managerVersionCode"] = getVersionCode()
extra["managerVersionName"] = getVersionName()

fun getGitCommitCount(): Int {
    val process = Runtime.getRuntime().exec(arrayOf("git", "rev-list", "--count", "HEAD"))
    return process.inputStream.bufferedReader().use { it.readText().trim().toInt() }
}

fun getGitDescribe(): String {
    val process = Runtime.getRuntime().exec(arrayOf("git", "describe", "--tags", "--always"))
    val description = process.inputStream.bufferedReader().use { it.readText().trim() }
    val exitCode = process.waitFor()
    return description.takeIf { exitCode == 0 && it.isNotBlank() } ?: "samsung-g9910-v2.2"
}

// This checkout is not a git repository, so both the git-derived values have
// an explicit override and a fallback: the LKM is built with KSU_VERSION=32601
// and expects a manager that reports the same versionCode.
fun envOrProp(name: String): String? =
    System.getenv(name)?.takeIf { it.isNotBlank() }
        ?: (project.findProperty(name)?.toString()?.takeIf { it.isNotBlank() })

fun getVersionCode(): Int {
    envOrProp("KSU_MANAGER_VERSION_CODE")?.toIntOrNull()?.let { return it }
    return try {
        30000 + getGitCommitCount()
    } catch (e: Exception) {
        32601
    }
}

fun getVersionName(): String {
    envOrProp("KSU_MANAGER_VERSION_NAME")?.let { return it }
    return try {
        getGitDescribe()
    } catch (e: Exception) {
        "samsung-g9910-v2.2"
    }
}
