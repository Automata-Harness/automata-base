plugins {
    java
}

java {
    toolchain {
        languageVersion.set(JavaLanguageVersion.of(17))
    }
}

tasks.register<JavaExec>("protocolTest") {
    group = "verification"
    description = "Run the offline JetBrains core protocol conformance test"
    classpath = sourceSets["test"].runtimeClasspath
    mainClass.set("dev.replen.ide.ProtocolTest")
    systemProperty(
        "replen.fakeDaemon",
        rootProject.projectDir.resolve("../shared/fake_daemon.py").normalize().absolutePath
    )
}

tasks.test {
    enabled = false
}

tasks.named("check") {
    dependsOn("protocolTest")
}
