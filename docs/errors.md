# Errors

`automata-errors` is the closed set of refusal codes. Every refusal carries one of the 61 codes below, one sentence, structured detail, whether a retry can help, and the catalog hint and next actions.

A model-facing refusal is rendered as:

```text
path.not_found: `a.txt` does not exist under the workspace root
hint: the path does not exist under the workspace root the detail names
retryable: no
next: check the spelling
next: list the parent directory and use a name from the listing
docs: docs/errors.md#path
```

Classes: `terminal` means the same call cannot succeed; change the call. `retryable` means it may succeed later; wait `retry_after_ms` when given and retry once. `needs-human` means stop and say what a person must decide.

A code not in this set is reported as `internal.unexpected` rather than guessed.

## permission

| code                       | class    | retryable | hint                                                                                                   | next actions                                                                                                                                 |
| -------------------------- | -------- | --------- | ------------------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------- |
| `permission.denied`        | terminal | no        | the policy refused this action; the detail names the action, the resource and the scope that denied it | do not retry the same call; read details.action, details.resource and details.scope; ask for a grant, or choose a resource the policy allows |
| `permission.ask_timeout`   | terminal | no        | the decision was `ask` and no client was connected to answer it, so it resolved to deny                | do not retry until a client is connected; or choose an action the policy allows without asking                                               |
| `permission.grant_expired` | terminal | no        | the grant that allowed this call has expired; the detail names the grant and the resource              | ask again to renew the grant; or choose a resource a current grant covers                                                                    |

## path

| code                     | class    | retryable | hint                                                                                                   | next actions                                                                  |
| ------------------------ | -------- | --------- | ------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------- |
| `path.outside_workspace` | terminal | no        | the path resolves outside the workspace root named in the detail, so it was refused before any syscall | do not retry the same path; name a path inside the workspace root             |
| `path.not_found`         | terminal | no        | the path does not exist under the workspace root the detail names                                      | check the spelling; list the parent directory and use a name from the listing |
| `path.invalid`           | terminal | no        | the path is malformed or cannot be resolved; the detail says why                                       | remove `..`, a NUL byte or an empty component; do not retry the same path     |

## sandbox

| code                      | class    | retryable | hint                                                                                                                    | next actions                                                                                   |
| ------------------------- | -------- | --------- | ----------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------- |
| `sandbox.landlock_failed` | terminal | no        | the sandbox ruleset could not be applied, so the kernel was refused; the harness never falls back to running unconfined | do not retry; the failure is the host's; report the correlation id so the ruleset can be fixed |
| `sandbox.profile_missing` | terminal | no        | the named sandbox profile does not exist; the detail names the profile that was asked for                               | name a profile the configuration declares; or ask for the profile to be added                  |

## kernel

| code                     | class     | retryable | hint                                                                                                                   | next actions                                                                                              |
| ------------------------ | --------- | --------- | ---------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------- |
| `kernel.not_running`     | retryable | yes       | the kernel for this session is not running                                                                             | start a kernel, then retry once                                                                           |
| `kernel.crashed`         | retryable | yes       | the kernel crashed; the session survives and the last snapshot is restored, and the cell that crashed is marked failed | retry once against the restored snapshot; do not re-run the cell that crashed unchanged                   |
| `kernel.timeout`         | retryable | yes       | the call outlived the cell's deadline; the kernel is kept if it still answers                                          | retry once with a smaller input; or split the work across several calls                                   |
| `kernel.snapshot_failed` | terminal  | no        | a snapshot could not be taken; the session is kept and the snapshot is marked stale                                    | do not retry the snapshot in the same cell; read the artifact the detail names for the underlying failure |
| `kernel.failed`          | terminal  | no        | the kernel answered the cell with an error instead of a result; the detail carries the kernel's own message            | do not retry the same cell; the failure is the host's; report the correlation id and the kernel's message |

## session

| code                     | class       | retryable | hint                                                                                                                                                                                             | next actions                                                                                                                            |
| ------------------------ | ----------- | --------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------- |
| `session.collect_failed` | needs-human | no        | the session directory's older per-run logs could not be swept, so the run was refused; this is a disk problem in the session directory, not a kernel failure, and the detail names the directory | do not retry until the session directory is writable and has room; check the directory the detail names for a permission or a full disk |

## tool

| code                    | class    | retryable | hint                                                                                                    | next actions                                                                                                  |
| ----------------------- | -------- | --------- | ------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------- |
| `tool.unknown`          | terminal | no        | the capability is not one this host declares; the detail lists the ones it does                         | call `ai.capability.list` and use a name from it; check the namespace and member spelling                     |
| `tool.invalid_argument` | terminal | no        | an argument is missing, unexpected, or not the type the schema declares; the detail names the parameter | fix the named parameter and retry once; call `ai.capability.describe` for its type and whether it is required |
| `tool.failed`           | terminal | no        | the capability ran and failed; its own message is the detail                                            | read the message and correct the input; do not retry; report the message                                      |
| `tool.cancelled`        | terminal | no        | the call was cancelled before it finished, so nothing ran to an answer; the run it belonged to is over  | do not retry in this run; start a new run to call it again                                                    |

## net

| code               | class     | retryable | hint                                                                                                                                                                                    | next actions                                                                 |
| ------------------ | --------- | --------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------- |
| `net.blocked`      | terminal  | no        | the network policy refused the host before the socket opened; the detail names the host and the rule                                                                                    | do not retry the same host; use a host the policy allows, or ask for a grant |
| `net.body_refused` | terminal  | no        | the server answered, and the response body carried a value registered as a credential, so the body was not written; the detail names the host and quotes neither the value nor the body | do not retry the same request; the same body would arrive                    |
| `net.dns_failed`   | retryable | yes       | the host name did not resolve                                                                                                                                                           | retry once; if it fails again, check the host spelling                       |
| `net.timeout`      | retryable | yes       | the request did not complete within the deadline                                                                                                                                        | retry with a bound; stop at the bound and report                             |

## secret

| code                     | class       | retryable | hint                                                                                                                          | next actions                                                                                                      |
| ------------------------ | ----------- | --------- | ----------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------- |
| `secret.missing`         | needs-human | no        | no source held a credential for the provider the detail names; the detail lists the sources that were tried and never a value | do not retry; a person must supply the credential; tell the operator the provider and the sources that were tried |
| `secret.unreadable`      | needs-human | no        | the credential file could not be read; the detail names the file and the problem                                              | do not retry; the file must be fixed; check that the file is mode 0600 and owned by the user                      |
| `secret.permission_mode` | needs-human | no        | the credentials file is readable by somebody else, so it is refused rather than used                                          | set the file named in the detail to mode 0600; then retry once                                                    |

## provider

| code                              | class       | retryable | hint                                                                                                                                        | next actions                                                                                                                             |
| --------------------------------- | ----------- | --------- | ------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| `provider.auth_failed`            | needs-human | no        | the provider rejected the credential                                                                                                        | do not retry with the same credential; a person must replace it                                                                          |
| `provider.rate_limited`           | retryable   | yes       | the provider rate-limited the call; `retry_after_ms` says how long to wait                                                                  | wait `retry_after_ms`, then retry once; a routing fallback may answer sooner                                                             |
| `provider.context_overflow`       | terminal    | no        | the request exceeded the model's context window                                                                                             | compact the conversation, then retry once; if it overflows again, stop                                                                   |
| `provider.bad_response`           | retryable   | yes       | the provider returned a response the adapter could not parse; the raw body is in the artifact the detail names                              | retry once; if it fails again, read the artifact and report                                                                              |
| `provider.timeout`                | retryable   | yes       | the provider did not answer within the deadline                                                                                             | retry across the routing order; stop at the bound and report                                                                             |
| `provider.refused`                | terminal    | no        | the provider refused the request with a status that is neither a rate limit nor a server error; the detail names the status and its message | read the status and the message the detail carries; do not retry the same request unchanged                                              |
| `provider.server`                 | retryable   | yes       | the provider failed with a server error; the detail names the status and its message                                                        | retry once; if it fails again, stop and report the status                                                                                |
| `provider.transport`              | retryable   | yes       | the transport failed before a response was read, so no bytes arrived                                                                        | retry once; if the transport fails again, report the message                                                                             |
| `provider.not_admitted`           | needs-human | no        | the provider is not in the catalogue this build was told to use, so the run was refused before a run id was minted                          | admit the provider in the catalogue and restart the daemon; do not retry; admission is a configuration decision, not a transient failure |
| `provider.unknown_model`          | needs-human | no        | the provider has no capability record for the model the run names, so the request was refused before it reached the wire                    | do not retry; a person must register the model or choose one that is; check the model name against the provider's catalog                |
| `provider.unsupported_capability` | terminal    | no        | the model's capability record does not carry what the request asks for, so the call was refused before it was billed                        | drop the capability the detail names; or use a model whose record carries it                                                             |

## trust

| code                 | class       | retryable | hint                                                                                                                               | next actions                                                                                                                                                                                                                           |
| -------------------- | ----------- | --------- | ---------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `trust.not_accepted` | needs-human | no        | a checkout workflow or prompt is not accepted, or the trust request's window closed before a person answered; silence never grants | run `automata trust list` and accept the artifact with `automata trust accept <artifact>`; a checkout skill with a tools section stays refused until S5.6; do not read this as a malformed request: the artifact or the window changed |

## budget

| code                        | class       | retryable | hint                                                                                                 | next actions                                                                                             |
| --------------------------- | ----------- | --------- | ---------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------- |
| `budget.exhausted`          | needs-human | no        | the run's budget is spent                                                                            | do not retry; a budget increase is a human decision; stop the run and say what it would cost to continue |
| `budget.reservation_denied` | terminal    | no        | the call was refused before it was made, because its reservation exceeded what is left of the budget | make a smaller call; or stop and report what remains                                                     |

## schema

| code             | class    | retryable | hint                                                                                       | next actions                                                          |
| ---------------- | -------- | --------- | ------------------------------------------------------------------------------------------ | --------------------------------------------------------------------- |
| `schema.invalid` | terminal | no        | the document does not fit its schema; the detail names the violation and the line it is on | fix the named field at the named line; do not retry the same document |

## config

| code             | class       | retryable | hint                                                                                                                                                           | next actions                                                                                                              |
| ---------------- | ----------- | --------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| `config.invalid` | needs-human | no        | the workspace's configuration layers could not be resolved, so the launch was refused before a kernel started; the detail names the file, the line and the key | fix the configuration file the detail names, then retry the run; `automata config explain` names the layer that set a key |

## state

| code                       | class    | retryable | hint                                                                                                      | next actions                                                                         |
| -------------------------- | -------- | --------- | --------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------ |
| `state.conflict`           | terminal | no        | the proposal was written against a state that has since moved                                             | reload the projection, then propose once more                                        |
| `state.invalid_transition` | terminal | no        | the transition is not allowed from the current state; the detail names the state and the field that broke | read the state and the field the detail names; choose a transition that state allows |

## gate

| code              | class       | retryable | hint                                                                            | next actions                                                                    |
| ----------------- | ----------- | --------- | ------------------------------------------------------------------------------- | ------------------------------------------------------------------------------- |
| `gate.failed`     | terminal    | no        | the gate ran and a step failed; the detail names the step and its log           | read the log the detail names; fix the step, then run the gate again            |
| `gate.cannot_run` | needs-human | no        | the gate could not run because a required tool is missing; a skip is not a pass | do not report green; install the tool the detail names, then run the gate again |

## git

| code           | class       | retryable | hint                                                                            | next actions                                                           |
| -------------- | ----------- | --------- | ------------------------------------------------------------------------------- | ---------------------------------------------------------------------- |
| `git.refused`  | terminal    | no        | the git policy refused the operation; the detail names the rule that refused it | read the rule the detail names; do not retry the same operation        |
| `git.conflict` | needs-human | no        | the merge produced a textual conflict, which is a human decision in v1          | stop; a person resolves the conflict; do not retry the merge unchanged |

## mcp

| code                     | class     | retryable | hint                                                                                           | next actions                                                           |
| ------------------------ | --------- | --------- | ---------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------- |
| `mcp.server_unavailable` | retryable | yes       | the MCP server did not answer; the detail names the server                                     | restart it once, then retry; if it fails again, report the server name |
| `mcp.tool_error`         | terminal  | no        | the MCP server returned an error; its text is the detail and it is external, not a harness bug | read the server's message; do not treat it as a defect in this harness |

## protocol

| code                          | class    | retryable | hint                                                                                                                                   | next actions                                  |
| ----------------------------- | -------- | --------- | -------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------- |
| `protocol.malformed_frame`    | terminal | no        | the frame is not a JSON-RPC message; the connection stays open                                                                         | send one JSON object per line                 |
| `protocol.frame_too_large`    | terminal | no        | the frame exceeded the size limit; the connection is closed after the refusal                                                          | send a smaller frame, or page the request     |
| `protocol.invalid_request`    | terminal | no        | the message is not a request; a client that sends a response is told it sends requests                                                 | send a request with an id and a method        |
| `protocol.unknown_agent`      | terminal | no        | `session.create` named an agent this build does not declare; the detail names the agent and the roles this build knows                 | name one of the agents the detail lists       |
| `protocol.unknown_field`      | terminal | no        | the message carried a field the protocol does not define; the detail names the field and whether it was in the envelope or in `params` | remove the field the detail names             |
| `protocol.unknown_method`     | terminal | no        | the method is not one this daemon serves; the detail names the one that was sent                                                       | use a method the daemon serves                |
| `protocol.invalid_params`     | terminal | no        | the params do not fit the method's schema; the detail quotes the violation, not the schema                                             | fix the parameter the detail names            |
| `protocol.version_mismatch`   | terminal | no        | the client and the daemon speak different protocol versions; the detail names both                                                     | use a client that speaks the daemon's version |
| `protocol.handshake_required` | terminal | no        | the client called a method before `hello`                                                                                              | send `hello` first                            |
| `protocol.unsupported_method` | terminal | no        | the method is in the protocol and this daemon does not implement it yet; the detail names it                                           | use a method the daemon implements            |
| `protocol.unknown_session`    | terminal | no        | the session id is not one this daemon holds; the detail names it                                                                       | call `session.list` for the live sessions     |

## internal

| code                  | class       | retryable | hint                                                                                                    | next actions                                          |
| --------------------- | ----------- | --------- | ------------------------------------------------------------------------------------------------------- | ----------------------------------------------------- |
| `internal.unexpected` | needs-human | no        | the harness failed in a way that is not the call's fault; the trace is in the artifact the detail names | do not retry the same call; report the correlation id |
