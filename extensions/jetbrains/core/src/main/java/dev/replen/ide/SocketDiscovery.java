// SPDX-License-Identifier: MIT OR Apache-2.0
package dev.replen.ide;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** Resolve the daemon Unix socket using the same layer rules as the CLI. */
public final class SocketDiscovery {
    public static final int SOCKET_PATH_LIMIT = 107;
    private static final String SOCKET_NAME = "replen.sock";
    private static final Pattern STATE_DIR =
            Pattern.compile("^state_dir\\s*=\\s*(\"(?:[^\"\\\\]|\\\\.)*\"|'(?:[^']*)')\s*(?:#.*)?$");

    private SocketDiscovery() {}

    public record Result(String socketPath, String source) {}

    public static String expandTilde(String value, String home) {
        if (value.equals("~")) return home;
        if (value.startsWith("~/")) return Path.of(home, value.substring(2)).toString();
        return value;
    }

    public static String parseStateDir(String text) {
        String section = "";
        String found = null;
        for (String rawLine : text.split("\\r?\\n")) {
            int hash = rawLine.indexOf('#');
            String line = (hash >= 0 ? rawLine.substring(0, hash) : rawLine).trim();
            if (line.isEmpty()) continue;
            if (line.startsWith("[") && line.endsWith("]")) {
                section = line.substring(1, line.length() - 1).trim();
                continue;
            }
            if (!"workspace".equals(section)) continue;
            Matcher matcher = STATE_DIR.matcher(line);
            if (!matcher.matches()) continue;
            String raw = matcher.group(1);
            if (raw.startsWith("'") && raw.endsWith("'")) {
                found = raw.substring(1, raw.length() - 1);
            } else {
                try {
                    found = Json.asString(Json.parse(raw));
                } catch (RuntimeException ignored) {
                    found = null;
                }
            }
        }
        return found;
    }

    private static String env(Map<String, String> env, String name) {
        String value = env.get(name);
        return value == null ? "" : value.trim();
    }

    public static Result discover(Path workspaceRoot, Map<String, String> env, String override) {
        String home = env(env, "HOME");
        if (home.isEmpty()) home = System.getProperty("user.home", "");
        String explicit = override == null ? "" : override.trim();
        if (explicit.isEmpty()) explicit = env(env, "REPLEN_SOCKET");
        if (!explicit.isEmpty()) {
            return new Result(Path.of(expandTilde(explicit, home)).toAbsolutePath().normalize().toString(), "override");
        }
        List<Path> layers = new ArrayList<>();
        String replenHome = env(env, "REPLEN_HOME");
        Path globalDir = replenHome.isEmpty() ? Path.of(home, ".replen") : Path.of(replenHome);
        layers.add(globalDir.resolve("config.toml"));
        if (workspaceRoot != null) {
            Path root = workspaceRoot.toAbsolutePath().normalize();
            List<Path> ancestors = new ArrayList<>();
            Path current = root.getParent();
            while (current != null) {
                ancestors.add(current.resolve(".replen").resolve("config.toml"));
                current = current.getParent();
            }
            for (int index = ancestors.size() - 1; index >= 0; index--) {
                layers.add(ancestors.get(index));
            }
            layers.add(root.resolve(".replen").resolve("config.toml"));
        }
        String stateDir = null;
        String source = "default";
        for (Path layer : layers) {
            try {
                String parsed = parseStateDir(Files.readString(layer, StandardCharsets.UTF_8));
                if (parsed != null) {
                    stateDir = parsed;
                    source = layer.toString();
                }
            } catch (IOException ignored) {
                continue;
            }
        }
        if (stateDir == null && !env(env, "REPLEN_STATE_DIR").isEmpty()) {
            stateDir = env(env, "REPLEN_STATE_DIR");
            source = "REPLEN_STATE_DIR";
        }
        if (stateDir == null) stateDir = "~/.local/state/replen";
        Path base = Path.of(expandTilde(stateDir, home));
        if (!base.isAbsolute()) {
            base = (workspaceRoot == null ? Path.of(".").toAbsolutePath() : workspaceRoot.toAbsolutePath()).resolve(base);
        }
        return new Result(base.resolve("run").resolve(SOCKET_NAME).normalize().toString(), source);
    }

    public static String validateSocketPath(String socketPath) {
        int bytes = socketPath.getBytes(StandardCharsets.UTF_8).length;
        if (bytes > SOCKET_PATH_LIMIT) {
            throw new IllegalArgumentException(
                    "socket path is "
                            + bytes
                            + " bytes, over the kernel "
                            + SOCKET_PATH_LIMIT
                            + "-byte limit: set replen.socketPath or move workspace.state_dir");
        }
        return socketPath;
    }
}
