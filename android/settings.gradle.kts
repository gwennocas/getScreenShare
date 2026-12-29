pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}
dependencyResolutionManagement {
    repositories {
        google()
        mavenCentral()
        maven("https://jitpack.io") // audioswitch, usado pelo SDK do LiveKit
    }
}
rootProject.name = "getScreenShare"
include(":app")
