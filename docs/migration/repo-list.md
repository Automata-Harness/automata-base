# Repository list

GitHub organization: **replen-harness** (Free plan, owner `flouffy0`).
The 13 component/umbrella repositories are public after the coordinated
ADR-0001 flip; `replen-staging` remains private. Module paths, repository
links and CODEOWNERS use
`github.com/replen-harness/...` and `@replen-harness/owners`.

Target branch model: `dev` is the default integration branch; `main` is
release-only. The table records the target state; `dev` is created and set as
default in C2.1.

| Local path                | Repo                      | Visibility | Default branch | Purpose                                                                                                              | Required check       |
| ------------------------- | ------------------------- | ---------- | -------------- | -------------------------------------------------------------------------------------------------------------------- | -------------------- |
| `replen`                  | `replen`                  | public     | `dev`          | Umbrella: docs, migration, prompts, examples, fixtures, packaging, install.sh, cross gates, pin manifest, submodules | `ci-required`        |
| `replen-base`             | `replen-base`             | public     | `dev`          | Headless engine, `replen-base` facade, config/migrations/permissions/plugin host/REPL-Tool host, Python runtime      | `ci-required`        |
| `replen-daemon`           | `replen-daemon`           | public     | `dev`          | daemon, CLI, web backend, WASM web frontend, web tests                                                               | `ci-required`        |
| `replen-tui`              | `replen-tui`              | public     | `dev`          | TUI + TUI-MCP + TUI tests                                                                                            | `ci-required`        |
| `replen-gui`              | `replen-gui`              | public     | `dev`          | GUI client + GUI tests                                                                                               | `ci-required`        |
| `replen-plugin-sdk`       | `replen-plugin-sdk`       | public     | `dev`          | Go plugin SDK/manifest/targets contract                                                                              | `ci-required`        |
| `replen-plugin-goal`      | `replen-plugin-goal`      | public     | `dev`          | Go plugin goal                                                                                                       | `ci-required`        |
| `replen-plugin-todo`      | `replen-plugin-todo`      | public     | `dev`          | Go plugin todo                                                                                                       | `ci-required`        |
| `replen-plugin-ui-panels` | `replen-plugin-ui-panels` | public     | `dev`          | Go plugin ui-panels + design                                                                                         | `ci-required`        |
| `replen-tool-git`         | `replen-tool-git`         | public     | `dev`          | REPL-Tool git                                                                                                        | `ci-required`        |
| `replen-tool-knowledge`   | `replen-tool-knowledge`   | public     | `dev`          | REPL-Tool knowledge                                                                                                  | `ci-required`        |
| `replen-tool-todo`        | `replen-tool-todo`        | public     | `dev`          | REPL-Tool todo                                                                                                       | `ci-required`        |
| `replen-tool-workspace`   | `replen-tool-workspace`   | public     | `dev`          | REPL-Tool workspace                                                                                                  | `ci-required`        |
| `replen-staging`          | `replen-staging`          | private    | `dev`          | Private policy and release-flow validation repository                                                                | `main-policy` checks |

Each repository carries MIT OR Apache-2.0 licence files, governance/community
docs, CODEOWNERS (`@replen-harness/owners @replen-harness/maintainers`), issue/PR templates,
labels/labeler, Renovate, release-plz, security scan workflow and repo-local
hooks. `main` additionally requires `source-is-release`; every PR requires one
`owners`/`maintainers` approval through CODEOWNERS plus `ci-required`,
`secret-scan` and `dependency-review`; `dev` is linear with linear PR
branches and `main` allows the release merge commit. Public repositories
get rulesets, secret scanning, CodeQL, dependency review and Scorecard on the
Free plan. See `docs/adr/0001-public-visibility-and-publishing.md` and
`docs/runbooks/production-activation.md`.
