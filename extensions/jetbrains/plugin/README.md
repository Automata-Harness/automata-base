# Replen JetBrains plugin

The plugin embeds the shared pure-Java client from `../core` in an IntelliJ tool
window. Permissions, agent questions and workspace trust are shown as modal host
Swing dialogs; nothing is auto-approved from project files.

## Build

Build the offline core tests first:

```sh
gradle -p extensions/jetbrains/core --offline check
```

Packaging the IntelliJ plugin needs the IntelliJ Platform SDK downloaded by
Gradle (not available in the offline production harness):

```sh
gradle -p extensions/jetbrains/plugin buildPlugin
```

The CI packaging proof uses the same command on a runner with network access and
uploads `build/distributions/*.zip`. See `docs/platforms.md` for socket
configuration, trust behavior and the disabled-workflow packaging snippet.
