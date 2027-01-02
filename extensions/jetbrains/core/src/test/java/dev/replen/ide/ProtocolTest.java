// SPDX-License-Identifier: MIT OR Apache-2.0
package dev.replen.ide;

import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

/** Offline conformance tests for the shared JetBrains core client. */
public final class ProtocolTest {
    private static String secret = "canary-jetbrains-secret-xyz";

    private ProtocolTest() {}

    private static void check(boolean condition, String message) {
        if (!condition) throw new AssertionError(message);
    }

    private static void equal(Object actual, Object expected, String message) {
        if (expected == null ? actual != null : !expected.equals(actual)) {
            throw new AssertionError(message + ": expected " + expected + " got " + actual);
        }
    }

    private static Path findFakeDaemon() {
        String explicit = System.getProperty("replen.fakeDaemon", "");
        if (!explicit.isEmpty() && Files.isRegularFile(Path.of(explicit))) return Path.of(explicit);
        Path cwd = Path.of("").toAbsolutePath();
        for (Path current = cwd; current != null; current = current.getParent()) {
            Path candidate = current.resolve("extensions/shared/fake_daemon.py");
            if (Files.isRegularFile(candidate)) return candidate;
        }
        Path relative = cwd.resolve("../shared/fake_daemon.py").normalize();
        if (Files.isRegularFile(relative)) return relative;
        throw new IllegalStateException("cannot locate extensions/shared/fake_daemon.py from " + cwd);
    }

    private static List<Map<String, Object>> readLog(Path log) throws Exception {
        List<Map<String, Object>> entries = new ArrayList<>();
        if (!Files.isRegularFile(log)) return entries;
        for (String line : Files.readAllLines(log, StandardCharsets.UTF_8)) {
            if (!line.isBlank()) entries.add(Json.asObject(Json.parse(line)));
        }
        return entries;
    }

    private static long countMethod(Path log, String method) throws Exception {
        return readLog(log).stream().filter(entry -> method.equals(entry.get("method"))).count();
    }

    private static void waitFor(java.util.function.BooleanSupplier condition, String message) throws Exception {
        long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5);
        while (System.nanoTime() < deadline) {
            if (condition.getAsBoolean()) return;
            Thread.sleep(10);
        }
        throw new AssertionError("timed out waiting for " + message);
    }

    private static void testJsonAndDiscovery() throws Exception {
        Map<String, Object> value = new LinkedHashMap<>();
        value.put("text", "line1\n\"quoted\" \\ \u00e9");
        value.put("n", 42L);
        value.put("flag", Boolean.TRUE);
        value.put("list", List.of("a", "b"));
        String encoded = Json.stringify(value);
        Map<String, Object> decoded = Json.asObject(Json.parse(encoded));
        equal(decoded.get("text"), value.get("text"), "json string round trip");
        equal(decoded.get("n"), 42L, "json number");
        equal(decoded.get("flag"), Boolean.TRUE, "json bool");
        Path tmp = Files.createTempDirectory("replen-jb-test-");
        Path workspace = tmp.resolve("workspace");
        Path state = tmp.resolve("state");
        Files.createDirectories(workspace.resolve(".replen"));
        Files.writeString(
                workspace.resolve(".replen/config.toml"),
                "[workspace]\nstate_dir = " + Json.stringify(state.toString()) + "\n",
                StandardCharsets.UTF_8);
        SocketDiscovery.Result discovered = SocketDiscovery.discover(workspace, Map.of("HOME", tmp.toString()), "");
        equal(
                discovered.socketPath(),
                state.resolve("run/replen.sock").toString(),
                "socket discovery from workspace config");
        equal(
                SocketDiscovery.discover(workspace, Map.of("HOME", tmp.toString()), "/tmp/override.sock").source(),
                "override",
                "explicit socket override");
        equal(
                SocketDiscovery.discover(
                                workspace,
                                Map.of("HOME", tmp.toString()),
                                "~/tilde-state/run/replen.sock")
                        .socketPath(),
                tmp.resolve("tilde-state/run/replen.sock").toString(),
                "tilde expansion");
        boolean refused = false;
        try {
            SocketDiscovery.validateSocketPath("/" + "a".repeat(120));
        } catch (IllegalArgumentException expected) {
            refused = true;
        }
        check(refused, "over-long socket path must be refused");
    }

    public static void main(String[] args) throws Exception {
        testJsonAndDiscovery();
        Path tmp = Files.createTempDirectory("replen-jb-flow-");
        Path workspace = tmp.resolve("workspace");
        Path state = tmp.resolve("state");
        Path socket = state.resolve("run/replen.sock");
        Path log = tmp.resolve("daemon.jsonl");
        Files.createDirectories(workspace.resolve(".replen"));
        Files.writeString(
                workspace.resolve(".replen/config.toml"),
                "[workspace]\nstate_dir = " + Json.stringify(state.toString()) + "\n",
                StandardCharsets.UTF_8);
        Files.createDirectories(socket.getParent());
        Process daemon = new ProcessBuilder(
                        "python3",
                        findFakeDaemon().toString(),
                        "--socket",
                        socket.toString(),
                        "--log",
                        log.toString())
                .redirectErrorStream(true)
                .start();
        try {
            BufferedReader stdout = new BufferedReader(
                    new InputStreamReader(daemon.getInputStream(), StandardCharsets.UTF_8));
            String ready = stdout.readLine();
            equal(ready, "READY", "fake daemon ready line");
            String socketPath = SocketDiscovery.discover(workspace, Map.of("HOME", tmp.toString()), "").socketPath();
            equal(socketPath, socket.toString(), "discovered socket path");
            RpcClient client = new RpcClient(socketPath).withSecret(secret);
            IdeSession session = new IdeSession(client).withSecret(secret);
            CountDownLatch permissionLatch = new CountDownLatch(1);
            AtomicReference<Map<String, Object>> pendingPermission = new AtomicReference<>();
            session.onPermissionAsked(pending -> {
                pendingPermission.set(pending);
                permissionLatch.countDown();
            });
            session.initialize("replen-jetbrains-test", "0.1.0");
            equal(client.protocol(), "1.1", "negotiated protocol");
            Map<String, Object> attached = session.attach("");
            equal(attached.get("session"), "sess_0000000000000000000000000a", "session ensure");
            equal(session.title(), "Fixture session", "session title");
            String context = IdeSession.formatFileContext(
                    "src/demo.py", "python", "line1\nline2", "line2", 2, 2);
            check(IdeSession.formatFileContext("../escape", "python", "x", null, 0, 0).isEmpty(), "path traversal refused");
            check(context.contains("UNTRUSTED_FILE_CONTEXT"), "file context marker");
            CountDownLatch firstFinished = new CountDownLatch(1);
            session.onChange(() -> {
                if ("finished".equals(session.status())) firstFinished.countDown();
            });
            session.sendPrompt("fix the bug", context);
            check(permissionLatch.await(5, TimeUnit.SECONDS), "permission asked");
            equal(pendingPermission.get().get("action"), "fs.write", "permission action");
            equal(pendingPermission.get().get("resource"), "src/demo.py", "permission resource");
            check(countMethod(log, "permissions.answer") == 0, "permission must not be auto answered");
            check(session.diffs().size() == 1, "diff recorded");
            check(IdeSession.renderDiff(session.diffs().get(0)).contains("+new = 2"), "diff text");
            check(session.items().stream().anyMatch(item -> "tool".equals(item.get("kind")) && Json.asString(item.get("summary")).contains("stdout=hi")), "tool item");
            String promptText = Json.asString(
                    Json.asObject(readLog(log).stream()
                                    .filter(entry -> "session.prompt".equals(entry.get("method")))
                                    .findFirst()
                                    .orElseThrow()
                                    .get("params"))
                            .get("text"));
            check(promptText.contains("UNTRUSTED_FILE_CONTEXT"), "file context sent in prompt");
            session.answerPermission("perm_1", "once");
            check(firstFinished.await(5, TimeUnit.SECONDS), "run finished after approval");
            equal(session.stop(), "stop.answer", "stop reason");
            List<Map<String, Object>> logEntries = readLog(log);
            Map<String, Object> answer = logEntries.stream()
                    .filter(entry -> "permissions.answer".equals(entry.get("method")))
                    .findFirst()
                    .orElseThrow();
            Map<String, Object> answerParams = Json.asObject(answer.get("params"));
            equal(answerParams.get("answer"), "allow_once", "permission answer wire spelling");
            check(session.items().stream().anyMatch(item -> "assistant".equals(item.get("kind"))
                    && Json.asString(item.get("text")).equals("Working done")), "streamed assistant text");
            CountDownLatch askLatch = new CountDownLatch(1);
            AtomicReference<Map<String, Object>> pendingAsk = new AtomicReference<>();
            session.onAskAsked(pending -> {
                pendingAsk.set(pending);
                askLatch.countDown();
            });
            CountDownLatch askFinished = new CountDownLatch(1);
            session.onChange(() -> {
                if ("finished".equals(session.status())) askFinished.countDown();
            });
            session.sendPrompt("ASK me");
            check(askLatch.await(5, TimeUnit.SECONDS), "ask.asked delivered");
            equal(pendingAsk.get().get("prompt"), "Which option?", "ask prompt");
            boolean refused = false;
            try {
                Map<String, Object> bad = new LinkedHashMap<>();
                bad.put("index", 0L);
                bad.put("decline", true);
                session.answerAsk("ask_1", bad);
            } catch (IllegalArgumentException expected) {
                refused = true;
            }
            check(refused, "ask answer shape must be validated");
            Map<String, Object> askAnswer = new LinkedHashMap<>();
            askAnswer.put("index", 0L);
            session.answerAsk("ask_1", askAnswer);
            check(askFinished.await(5, TimeUnit.SECONDS), "run finished after ask answer");
            Map<String, Object> askLog = readLog(log).stream()
                    .filter(entry -> "ask.answer".equals(entry.get("method")))
                    .findFirst()
                    .orElseThrow();
            equal(
                    Json.asObject(Json.asObject(askLog.get("params")).get("answer")).get("index"),
                    0L,
                    "ask answer index sent");
            Map<String, Object> trust = session.requestTrust();
            long beforeTrust = countMethod(log, "workspace.trust.request");
            check(trust.get("delta") instanceof List<?> delta && delta.size() == 1, "trust delta");
            check(beforeTrust >= 1, "trust request recorded");
            List<Map<String, Object>> answers = new ArrayList<>();
            Map<String, Object> trustAnswer = new LinkedHashMap<>();
            trustAnswer.put("artifact", "workflow:board");
            trustAnswer.put("accept", Boolean.TRUE);
            trustAnswer.put("hash", "abc123");
            answers.add(trustAnswer);
            Map<String, Object> resolved = session.answerTrust(answers);
            equal(resolved.get("pending"), Boolean.FALSE, "trust resolved");
            check(countMethod(log, "workspace.trust.request") == beforeTrust + 1, "explizit trust answers sent");
            boolean redacted = false;
            try {
                client.request("unsupported-" + secret, Map.of());
            } catch (RpcClient.RpcException error) {
                redacted = !error.getMessage().contains(secret)
                        && error.getMessage().contains("[REDACTED]");
            }
            check(redacted, "RPC error must redact configured secret");
            client.close();
            System.out.println("PROTOCOL TEST OK: 19 assertions");
        } finally {
            daemon.destroy();
            if (!daemon.waitFor(2, TimeUnit.SECONDS)) daemon.destroyForcibly();
        }
    }
}

