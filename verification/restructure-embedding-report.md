# Restructure embedding report (V4)

Date: 2027-01-02
Repository: /home/fluffy/workspace/replen/replen-daemon

## API surface

- Public library-first API in src/lib.rs: DaemonBuilder, DaemonConfig, Daemon,
  DaemonHandle (feature embed), Transport/TransportEndpoint, ActionHandler,
  AutomationHandler, DaemonEvent, EventHandler, HttpRequest/HttpResponse,
  HttpRouteHandler; cli, web and server modules are feature-gated; no binary
  target exists in the library package.
- replend/src/main.rs is an 8-line thin wrapper calling
  replen_daemon::server::run(); no parsing or domain logic lives in replend.

## Commands

Command log: /tmp/opencode/v4-embedding.log (EXIT=0)

- cargo test --locked --all-features --offline: exit 0; 855 lib tests passed
  (3 ignored), 3 embedding integration tests passed, doc-tests 0 passed.
- cargo test --locked --no-default-features --features embed --offline: exit 0;
  in_memory_daemon_embeds_actions_routes_events_and_extensions passed.
- cargo run --locked --example specialized_daemon -- --help: exit 0.
- cargo run --locked --example specialized_daemon -- --once: exit 0; output
  endpoint InMemory, created WI-1, webhook received payload, events 1,
  in_memory true.
- cargo metadata --no-deps check: one package replen-daemon, bins [], libs
  [replen_daemon] (exit 0).

## Scenarios covered

- InMemory transport embedded daemon with custom action, automation action,
  HTTP webhook route, event hook and extension state
  (tests/embedding.rs::in_memory_daemon_embeds_actions_routes_events_and_extensions).
- Unix socket transport custom actions
  (tests/embedding.rs::unix_socket_transport_answers_custom_actions).
- HTTP transport actions and custom webhook route
  (tests/embedding.rs::http_transport_routes_actions_and_custom_webhooks).
- specialized_daemon example runs in-process without a listener and prints
  endpoint/created/webhook/events/in_memory summary, then shuts down.
- Lightweight embed feature build and replend thin-wrapper audit.

## Evidence

- /tmp/opencode/v4-embedding.log
- /home/fluffy/workspace/replen/replen-daemon/tests/embedding.rs
- /home/fluffy/workspace/replen/replen-daemon/examples/specialized_daemon.rs
- /home/fluffy/workspace/replen/replend/src/main.rs
