// SPDX-License-Identifier: MIT OR Apache-2.0
package dev.replen.ide;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.net.StandardProtocolFamily;
import java.net.UnixDomainSocketAddress;
import java.nio.ByteBuffer;
import java.nio.channels.SocketChannel;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.util.concurrent.atomic.AtomicLong;
import java.util.function.Consumer;
import java.util.regex.Pattern;

/** JSON-RPC 1.1 client for the local Replen daemon Unix socket. */
public final class RpcClient implements AutoCloseable {
    public static final String PROTOCOL_VERSION = "1.1";
    public static final int MAX_FRAME_BYTES = 1024 * 1024;
    private static final List<Pattern> TOKEN_PATTERNS = List.of(
            Pattern.compile("github_pat_[A-Za-z0-9_]{20,}"),
            Pattern.compile("gh[pousr]_[A-Za-z0-9_]{10,}"),
            Pattern.compile("glpat-[A-Za-z0-9_\\-]{10,}"),
            Pattern.compile("Bearer\\s+[A-Za-z0-9._~+/=-]{8,}"));

    public static final class RpcException extends RuntimeException {
        private final Object code;

        public RpcException(Object code, String message) {
            super(message);
            this.code = code;
        }

        public Object code() {
            return code;
        }
    }

    private static final class Pending {
        final CompletableFuture<Object> future = new CompletableFuture<>();
    }

    private final String socketPath;
    private final long timeoutMs;
    private final List<String> secrets;
    private final AtomicLong nextId = new AtomicLong(1);
    private final Map<Long, Pending> pending = new ConcurrentHashMap<>();
    private final Object writeLock = new Object();
    private SocketChannel channel;
    private Thread reader;
    private volatile boolean closed;
    private volatile Consumer<Map<String, Object>> eventListener = event -> {};
    private volatile Consumer<Throwable> errorListener = error -> {};
    private Map<String, Object> server;
    private String protocol;
    private List<String> features = List.of();
    private long cursor;

    public RpcClient(String socketPath) {
        this(socketPath, 30000);
    }

    public RpcClient(String socketPath, long timeoutMs) {
        this.socketPath = socketPath;
        this.timeoutMs = timeoutMs;
        this.secrets = new ArrayList<>();
    }

    public RpcClient withSecret(String secret) {
        if (secret != null && secret.length() >= 4) {
            secrets.add(secret);
        }
        return this;
    }

    public RpcClient onEvent(Consumer<Map<String, Object>> listener) {
        this.eventListener = listener == null ? event -> {} : listener;
        return this;
    }

    public RpcClient onError(Consumer<Throwable> listener) {
        this.errorListener = listener == null ? error -> {} : listener;
        return this;
    }

    public String protocol() {
        return protocol;
    }

    public List<String> features() {
        return features;
    }

    public Map<String, Object> server() {
        return server;
    }

    public long cursor() {
        return cursor;
    }

    public static String redactText(String value, List<String> secrets) {
        String text = value == null ? "" : value;
        if (secrets != null) {
            for (String secret : secrets) {
                if (secret != null && secret.length() >= 4) {
                    text = text.replace(secret, "[REDACTED]");
                }
            }
        }
        for (Pattern pattern : TOKEN_PATTERNS) {
            text = pattern.matcher(text).replaceAll("[REDACTED]");
        }
        return text;
    }

    public void connect() throws IOException {
        if (socketPath == null || socketPath.isEmpty()) {
            throw new IOException("socket path is required");
        }
        channel = SocketChannel.open(StandardProtocolFamily.UNIX);
        channel.connect(UnixDomainSocketAddress.of(socketPath));
        reader = new Thread(this::readLoop, "replen-ide-rpc-reader");
        reader.setDaemon(true);
        reader.start();
    }

    private void readLoop() {
        ByteArrayOutputStream line = new ByteArrayOutputStream();
        ByteBuffer chunk = ByteBuffer.allocate(8192);
        try {
            while (!closed) {
                chunk.clear();
                int count = channel.read(chunk);
                if (count < 0) break;
                chunk.flip();
                while (chunk.hasRemaining()) {
                    byte next = chunk.get();
                    if (next == '\n') {
                        String frame = line.toString(StandardCharsets.UTF_8);
                        line.reset();
                        if (frame.isBlank()) continue;
                        try {
                            dispatch(Json.asObject(Json.parse(frame)));
                        } catch (RuntimeException error) {
                            errorListener.accept(new IOException(redactText("daemon sent invalid JSON", secrets)));
                        }
                        continue;
                    }
                    if (line.size() >= MAX_FRAME_BYTES) {
                        throw new IOException("daemon frame exceeds " + MAX_FRAME_BYTES + " bytes");
                    }
                    line.write(next);
                }
            }
        } catch (IOException error) {
            if (!closed) errorListener.accept(new IOException(redactText(error.getMessage(), secrets)));
        } finally {
            close();
        }
    }

    @SuppressWarnings("unchecked")
    private void dispatch(Map<String, Object> message) {
        if (!"2.0".equals(message.get("jsonrpc"))) {
            errorListener.accept(new IOException("daemon frame is not JSON-RPC 2.0"));
            return;
        }
        Object method = message.get("method");
        Object id = message.get("id");
        if ("event".equals(method) && id == null) {
            Object rawParams = message.get("params");
            if (rawParams instanceof Map<?, ?> params) {
                Object seq = params.get("seq");
                if (seq instanceof Number number) cursor = number.longValue();
                eventListener.accept((Map<String, Object>) params);
            }
            return;
        }
        if (!(id instanceof Number number)) return;
        Pending waiting = pending.remove(number.longValue());
        if (waiting == null) return;
        Object error = message.get("error");
        if (error instanceof Map<?, ?> errorMap) {
            Object code = errorMap.get("code");
            String text = redactText(Json.asString(errorMap.get("message")), secrets);
            waiting.future.completeExceptionally(new RpcException(code, text));
        } else if (message.containsKey("result")) {
            waiting.future.complete(message.get("result"));
        } else {
            waiting.future.completeExceptionally(new RpcException(-32603, "response has no result"));
        }
    }

    public Object request(String method, Map<String, Object> params) {
        return request(method, params, timeoutMs);
    }

    public Object request(String method, Map<String, Object> params, long requestTimeoutMs) {
        if (closed || channel == null) throw new IllegalStateException("daemon connection is closed");
        long id = nextId.getAndIncrement();
        Map<String, Object> envelope = new LinkedHashMap<>();
        envelope.put("jsonrpc", "2.0");
        envelope.put("id", id);
        envelope.put("method", method);
        if (params != null) envelope.put("params", params);
        String frame = Json.stringify(envelope);
        byte[] bytes = (frame + "\n").getBytes(StandardCharsets.UTF_8);
        if (bytes.length > MAX_FRAME_BYTES) throw new IllegalArgumentException("request frame too large");
        Pending waiting = new Pending();
        pending.put(id, waiting);
        try {
            synchronized (writeLock) {
                ByteBuffer buffer = ByteBuffer.wrap(bytes);
                while (buffer.hasRemaining()) channel.write(buffer);
            }
            return waiting.future.get(requestTimeoutMs, TimeUnit.MILLISECONDS);
        } catch (TimeoutException error) {
            pending.remove(id);
            throw new RpcException("timeout", "request " + method + " timed out");
        } catch (InterruptedException error) {
            Thread.currentThread().interrupt();
            pending.remove(id);
            throw new RpcException("interrupted", "request interrupted");
        } catch (ExecutionException error) {
            Throwable cause = error.getCause();
            if (cause instanceof RpcException rpc) throw rpc;
            throw new RpcException("rpc", redactText(String.valueOf(cause), secrets));
        } catch (IOException error) {
            pending.remove(id);
            throw new RpcException("io", redactText(error.getMessage(), secrets));
        }
    }

    @SuppressWarnings("unchecked")
    public Map<String, Object> hello(String clientName, String clientVersion) {
        Map<String, Object> params = Json.object(
                "protocol", PROTOCOL_VERSION,
                "client", Json.object("name", clientName, "version", clientVersion),
                "features", List.of("event.cursor", "event.filter", "session.multiplex"));
        Object result = request("hello", params);
        Map<String, Object> view = Json.asObject(result);
        if (!PROTOCOL_VERSION.equals(view.get("protocol"))) {
            throw new RpcException(
                    "protocol.version_mismatch",
                    "daemon speaks protocol " + view.get("protocol") + ", client requires " + PROTOCOL_VERSION);
        }
        Object rawServer = view.get("server");
        server = rawServer instanceof Map<?, ?> ? (Map<String, Object>) rawServer : Map.of();
        protocol = PROTOCOL_VERSION;
        Set<String> offered = new LinkedHashSet<>();
        if (view.get("features") instanceof List<?> list) {
            for (Object item : list) {
                if (item instanceof String text) offered.add(text);
            }
        }
        Set<String> wanted = Set.of("event.cursor", "event.filter", "session.multiplex");
        List<String> negotiated = new ArrayList<>();
        for (String feature : offered) {
            if (wanted.contains(feature)) negotiated.add(feature);
        }
        features = negotiated;
        return view;
    }

    public Map<String, Object> subscribe(long from, List<String> sessions) {
        Map<String, Object> params = new LinkedHashMap<>();
        if (from >= 0) params.put("from", from);
        if (sessions != null) params.put("sessions", sessions);
        return Json.asObject(request("subscribe", params));
    }

    public Map<String, Object> sessionEnsure() {
        return Json.asObject(request("session.ensure", Map.of()));
    }

    public Map<String, Object> sessionList() {
        return Json.asObject(request("session.list", Map.of()));
    }

    public Map<String, Object> sessionCreate(String title) {
        Map<String, Object> params = new LinkedHashMap<>();
        if (title != null && !title.isEmpty()) params.put("title", title);
        return Json.asObject(request("session.create", params));
    }

    public Map<String, Object> sessionResume(String session) {
        return Json.asObject(request("session.resume", Map.of("session", session)));
    }

    public Map<String, Object> sessionPrompt(String session, String text) {
        return Json.asObject(request("session.prompt", Map.of("session", session, "text", text)));
    }

    public Map<String, Object> sessionCancel(String session, String run) {
        Map<String, Object> params = new LinkedHashMap<>();
        params.put("session", session);
        if (run != null && !run.isEmpty()) params.put("run", run);
        return Json.asObject(request("session.cancel", params));
    }

    public Map<String, Object> permissionsAnswer(String ask, String answer) {
        Set<String> allowed = Set.of("allow_once", "allow_session", "allow_workspace", "allow_global", "deny");
        if (!allowed.contains(answer)) throw new IllegalArgumentException("invalid permission answer");
        return Json.asObject(request("permissions.answer", Map.of("ask", ask, "answer", answer)));
    }

    public Map<String, Object> askAnswer(String session, String question, Map<String, Object> answer) {
        return Json.asObject(
                request(
                        "ask.answer",
                        Json.object("session", session, "question", question, "answer", answer)));
    }

    public Map<String, Object> trustRequest(List<Map<String, Object>> answers) {
        Map<String, Object> params = new LinkedHashMap<>();
        if (answers != null && !answers.isEmpty()) params.put("answers", answers);
        return Json.asObject(request("workspace.trust.request", params));
    }

    @Override
    public void close() {
        if (closed) return;
        closed = true;
        try {
            if (channel != null) channel.close();
        } catch (IOException ignored) {
            // Closing is best effort; the daemon releases the peer on process exit.
        }
        for (Pending waiting : pending.values()) {
            waiting.future.completeExceptionally(new RpcException("closed", "daemon connection closed"));
        }
        pending.clear();
    }
}

