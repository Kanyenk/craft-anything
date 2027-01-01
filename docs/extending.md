# Extending Craft Anything

Every part people tend to change sits behind a seam: a trait or a table with built-in entries and one
place to add yours. Follow `AGENTS.md` (never crash, layers, external programs through
`craft_anything_platform::process`) and give each addition tests.

| You want to add | Where | How |
|---|---|---|
| A tool | `crates/engine/src/tools/<area>.rs` | A `ToolSpec` (id per [tool-ids.md](tool-ids.md), title, summary, beginner text, toolset, honest effects, a schemars params type, `run`), and one `v.extend(<area>::specs())` line in `tools/mod.rs`. It's then a CLI command, an MCP tool and callable by the agent and the app. It runs only in Deep mode until it's listed in `crates/engine/src/clean_room.rs`; list it there only if it touches no target or watches from outside, as a visitor or user would. |
| A tool from a higher layer | that crate, e.g. `crates/ai/src/rebuild/tools.rs` | Static `ToolSpec`s passed to `Engine::shared(session, extra)`; reach the engine through `ctx.session.ext.get::<EngineRef>()`. Never block a tool on work that calls back into the engine: start it and return. |
| A kind of thing to make | `crates/ai/src/rebuild/kinds/` | Implement `TargetKind` (detection score, default stack, brief sections, checks, refine message (worded for a builder that can or can't look at pictures: `BriefCx::sees_pictures`), the app's words) and `KindRegistry::register` it. |
| A way to judge a build | `crates/ai/src/rebuild/kinds/` | Implement `Check` (`run(&mut CheckCx) -> CheckResult`; `applies` to skip it in some runs, or wrap it in `DeepOnly`); return it from your kind's `checks`. Decide on `passed`/`similarity`, never on text. Record unmeasured comparisons in `unknowns`; `can_refine` may return false when another builder turn cannot resolve them (forward it through wrappers). A check's own program runs go through `cx.stop()`, whose `CheckStop` carries the person's Pause and the round's time limit, so a step that hangs makes no silent wait. |
| A stack | `crates/ai/src/rebuild/stacks.toml` | One `[[stack]]` entry: name, the builder's steps, the phrases that ask for it, its engine, the package.json or Cargo.toml dependencies that show a build uses it, the files that show a person's own folder is built with it, the toolchains (toolchains.toml) its build is checked with. A component or styling library is a `[[library]]` entry (name, phrases, the stacks it works with, steps). |
| A way to build, test or launch a project | `crates/engine/src/toolchains.toml` | One `[[toolchain]]` entry: name, marker files, build/test commands, no-tests messages and optional `launch` recipes. Earlier markers win; `standalone_entrypoints` detects script-only projects only after every manifest has been checked. Each launch recipe has a `file` and argv `command`: an exact path, a suffix in a fixed folder (`*.csproj`, `target/*.jar`), or one named file in each child of a fixed folder (`cmd/*/main.go`, `*/__main__.py`). `{file}` substitutes the matching relative filename without a shell, `{package}` its folder as `./<folder>`, `{module}` its folder as a Python module name. `runnable_jar = true` counts only jars whose manifest names a `Main-Class`. Only a root (non-wildcard) entrypoint makes a folder a `standalone_entrypoints` project. A wildcard entrypoint must match exactly one file within the bounded scan. `local_programs` and `windows_program` replace the toolchain's own program (its build or test command's) in build, test and launch, not another one such as Maven's `java`. Packaged programs, Electron and Godot keep priority. AI's `stacks::Toolchain` and `toolchain_in` re-export this shared catalogue. |
| A coding agent | `crates/ai/src/cli_agents/adapters.rs` | Implement `AgentAdapter` (args, required flags, stream parsing, resume, sign-in check) and register it in `AgentAdapters`. A native agent also goes in `cli_agents::KNOWN` and `BackendKind::AgentCli::suggested_models`, so Detect finds it and Settings offers it. Use `has_model_catalog`, `model_catalog`, `validate_model` and the shared `AgentModel`/`ModelContext` picker and tools for model/thinking selection; set `model_catalog_depends_on_selection` when metadata depends on the selected model. ACP agents also get a row in `cli_agents::acp::ACP_AGENTS`; if their ACP mode takes the backend's model, a row in `ACP_MODEL_FLAGS` too. Flags that belong after those mode words go in `acp_mode_options`, a trailing subcommand such as Grok Build's `stdio` in `acp_trailing`, and options applied with `session/set_config_option` after the session opens in `acp_session_config`. Set `acp_mcp_stdio_type` only when that agent's session list requires `"type": "stdio"` on our MCP server (Grok Build does; other agents do not). Refuse an access mode in `validate_access` when the agent cannot hold that mode (Grok Build refuses Clean room, deep chat, and questions). Override ACP startup options, process setup or `requires_acp` when needed. Also add its row to `cli_agents::grants` (`DECLARED`: our tool server, approvals, a note mid-turn, who limits its shell commands, and how the run reaches the agent), which is what a builder gets of ours; a test fails until the row is there and matches the arguments or session, so verify actual tool exposure, not only startup. |
| An asset provider | `crates/engines/src/assets/` | Implement `AssetProvider` (`key_env` names its environment variable; override `needs_key` to return false for a provider that runs on the person's own machine or network, so it works with no key and the no-key checks skip it); add its models and prices to `assets.toml`. Its key is its own: `assets_key_set` with `provider`, kept as `assets:<id>`. |
| An external engine | `crates/engines/src/table.rs` | One `ExternalEngine` entry (exes, known paths, what it's for, install pins with SHA-256 checked against the publisher), plus a `tool_paths!` id in `settings.rs` if people can point at their own install. |
| A front end for builds | anywhere above L5 | Hold a `rebuild::RunSet` (it queues past its limit) and `poll` it; test it with `RunSet::with_starter(StandIns::starter())`, whose runs report only what the test sends. |
| A persisted file | its owner module | A version field and a migration step; see [file-formats.md](file-formats.md). |
| A screen, a control or a size in the desktop app | `crates/ui-egui/src/` | Use the components in `widgets.rs` and the scale in `theme.rs`; a new size or colour goes into the scale, never into a screen. See [the design system](design-system.md). |
| A UI language | `crates/ui-egui/src/i18n/` and `i18n.rs` | Add a TSV catalog and a language registry entry; preserve placeholders and run the catalog tests and `cargo xtask i18n-coverage`. See [localisation](localization.md) for scope and font setup. |

## Plugins: external MCP servers

Any MCP server, local (stdio) or remote (Streamable HTTP), can add tools without changing code.
Add it in Settings â†’ Plugins, with `plugins_add` (`craft-anything-cli plugins-add --id notes
--command notes-mcp --args '["--stdio"]'`), or list it in `config.toml`. A plugin added through the tool
or the app always asks before each call; `plugins_remove` takes one away.

```toml
[[plugins.mcp]]
id = "notes"            # its toolset id; its tools become notes_<tool>
name = "Notes"          # shown to people (default: the id)
command = "notes-mcp"
args = ["--stdio"]
consent = true          # ask before each call (the default): it runs someone else's code
# enabled = false       # keep it configured but off
# env = { NOTES_DIR = "C:/notes" }

[[plugins.mcp]]
id = "docs"             # a remote server: url instead of command
url = "https://mcp.example.com/mcp"   # https, or http:// to this computer
headers = { Authorization = "Bearer â€¦" }
```

Then `craft-anything-cli plugins-refresh --allow-run` starts it once and caches its tool list; from
the next start its tools are offered everywhere, in a toolset of their own (MCP agents enable it with
`enable_toolset`). `plugins-list` shows what's configured and cached.

- A local server starts on its first call and stays up for the session; one that exits is started
  again. A remote one is reached on its first call; its session id is sent back with each request.
- Effects come from the server's tool annotations (`readOnlyHint`, `destructiveHint`,
  `openWorldHint`), plus launching a process (local) or the network (remote). With
  `consent = true` every call asks first.
- `env` and `headers` values are never shown by `settings_show` or `plugins_list`.
- Another transport implements `engines::mcp_client::Transport` and is passed to
  `McpClient::with_transport`.
- Results are recorded as evidence from an external service (`engine: plugin:<id>`).
- Tool ids are `<plugin id>_<tool name>`, lower-cased with `_` for anything else; a clash is skipped
  and logged.

### REA bridge

REA's own MCP server (`rea --mcp`) is a plugin with the id `rea`: its tools become `rea_<tool>` in
the built-in REA group. `rea_bridge_setup` writes its declaration in `config.toml` and caches its
tools from the next start; `rea_bridge_show` reports whether REA is installed, declared, cached
and exposed (it reads no target, so Clean room allows it). The bridge's other tools are
Deep-only, and Clean room refuses them with an REA message. Every REA call needs a target open
in Craft Anything, and every local path argument must be an open target (or a file inside an
open folder target). REA's stateful targets (`open_binary`, `start_rizin_debug_session`,
`open_jeb_project`, `open_bundle_resources`) are remembered: path-less follow-ups stop working
once one of them is closed. REA absent from PATH gives a clear error with its install remedy.

### Spec and preparation sheet

`crates/engine/src/spec.rs` turns the investigation's findings into `<project>/spec.md` and
`<project>/claims.json` (for a build workspace, inside `investigation.cany/`). Each finding is a
claim; it is proved only when the finding is not inferred, every cited evidence record is still
available, and at least one proof is observed or derived. Proofs keep their origin (`ca` or `rea`,
with the original REA id, provider and confidence), confidence, authority and limits. The files
refresh when a finding or a question changes; `core_spec_write` regenerates them on demand.

`crates/engine/src/readiness.rs` builds the preparation sheet (`core_readiness_show`) with its
three states: `ready`, `ready_with_assumptions` (assumptions, open questions or active
hypotheses), and `blocked` (a non-empty target with no proved rule, or an open high or critical
question). A build refuses a blocked sheet with `ConsentRequired` and
`details.reason = "preparation_blocked"`; the gate runs before queueing and when a run starts.
A person can call `core_readiness_force` with a reason; a coding agent cannot, whether it calls as
`Agent` or through the bundled MCP server (`Mcp`). The app's project page shows the sheet and a
person-only "Build anyway" dialog with a required reason. The decision is saved in
`<project>/readiness-decision.json` with the sheet digest it covers. The digest covers the study
itself (findings with their proofs and checks, evidence availability, questions, hypotheses,
limits and target), so changing any of them needs a new decision, while saving a handoff, plan
or brief note does not expire the decision.
`core_readiness_show` and `core_readiness_force` refresh `spec.md` and `claims.json` first when
the project exists, so the sheet and the files always agree; `spec.md` and `claims.json` are
computed from the project store, never from the session ledger alone. The builder's brief adds a
compact spec section when there are findings, open questions or a forced decision (including a
forced empty sheet), cut to at most a tenth of the brief's length, pointing to the two files.
These tools touch only the investigation and project files (spec, claims and the decision), so
Clean room allows them.

Six follow-up pieces complete the barrier. (1) A rule links to the build check that verified it
with `core_spec_rule_check` (check number or id, optional note): the link lives in
`<project>/rule-checks.json` and counts as passed only while that check in the workspace
manifest exists and passed. `rules.verified` and the builder's final note count those rules.
(2) The app's project card shows "Show details": every rule with its proof and check,
hypotheses, questions, changes since the last build, barrier effect and decision history, plus
buttons that open `spec.md` and `claims.json`. (3) Every force or removal is appended to
`<project>/readiness-decisions.jsonl`; a decision that no longer matches the sheet is shown as
expired, and a person can remove it with `core_readiness_unforce` (also refused to agents and
MCP callers). (4) The card lists what blocks the build and offers direct actions: record a
rule (statement, evidence, confidence) or resolve an open question (resolution, evidence),
through `readiness::record_rule` and `readiness::resolve_unknown`. (5) Each started build pins
the sheet in `<project>/spec-pin.json`; `pin_changes` names new, changed or removed rules, lost
or added proofs, settled hypotheses and resolved questions. (6) `crates/engine/src/barrier_stats.rs`
keeps local counts in `readiness-stats.json` at the workspace root (sheets by state, refused
starts, forces, unblock times, and started, succeeded and failed builds for forced and ready
starts); the sheet shows them as `effect`.

### V2: native checks and the rule status report

`core_spec_function_match` runs the FunctionMatch check on an original program and its rebuild
(two absolute paths): key functions are those at least `MIN_BODY_BYTES` long, the score is the
share of them paired with an unchanged body (calls, strings and bytes), and the check lists
changed functions with their differences (`calls`, `strings`, body), missing functions, extra
functions and ambiguous pairs.

The check is stored in `<project>/spec-checks.json` and takes `rule_ids` to link the rules it
verifies. For each rule and kind, the latest linked check counts (so a rerun after a fix replaces
an earlier failure). `claims.json` and `spec.md` give every rule a `verification` status:
`verified` (a linked check passed), `gap` (a linked check failed, or the rule is only an
assumption), or `untested` (proved, no linked check yet), with its evidence origins (`ca`, `rea`
with id and provider, or `unavailable`), and cite the latest linked spec check of each kind
(`spec_checks`: id, kind, passed, score, summary, at). `spec.md` lists each linked check with
its result and score; `core_report_write` (Markdown and HTML) adds a "Spec rule status" section
with every rule's status, origin evidence and spec check. The readiness sheet's verified rule
count, the builder brief and the project page details use this same verification status, and the
brief and details name the linked check's id, result and score. A corrupt `spec-checks.json` is
reported as an error instead of silently clearing verification. The FunctionMatch tool reads the
programs, so Clean room refuses it. It lives in
`crates/engine/src/tools/spec_verify_tools.rs` and reuses the program loading and analysis of
`program_facts_tools` (`analyse_side`, `MAX_PROGRAM`, `DEFAULT_MATCH_BYTES`).

### Web replay verification

`core_spec_web_record` turns a successful `web_walkthrough_record` run on the original site (run
with `screenshot_each_step` and per-step DOM or accessibility capture) into `web-replay.json`
plus the original's screenshots under `web-replay/`. Each given action must match the original
run's recorded `action_params` (kind and fields; a mismatch or a missing action description is
refused with the step number), and the recording keeps the evidence's scrubbed parameters, so
declared secrets stay redacted in `web-replay.json` and in replay reports.
`core_spec_web_replay` compares that recording with a `web_walkthrough_record` run of the same
actions on the rebuilt site. The browser is driven by `web_walkthrough_record` in both runs (it
needs consent and Deep mode); `core_spec_web_replay` only compares evidence, so it needs no
browser and Clean room allows it. Run both walkthroughs in fresh browser profiles; a click waits
up to half a second for a navigation to start and, when one starts, waits for the page to load
before its capture. A `goto` on the rebuilt side may use the rebuilt origin: its URL compares by
path and query. Every step checks its action's kind and parameters (`action_params` in the
walkthrough evidence; a changed kind, changed parameters or a rebuilt run that carries no
parameters is a gap), its screenshot pixel by pixel (a changed screen reports the differing
pixels, fraction and bounding box), its visible text lines, its URL path and query and the step
status; an extra rebuilt step, a missing step, an aborted rebuilt run or a changed browser
environment is also a gap. A value the rebuilt run redacted (a declared secret) matches any
recorded value. A failed replay (extra or missing step, aborted run, changed environment,
missing screenshot) never reports a score of 100%. The full report is saved once, in
`web-replay-report.json`.

The check is stored in `<project>/spec-checks.json` and takes `rule_ids` to link the rules it
verifies. For each rule and kind, the latest linked check counts (so a rerun after a fix replaces
an earlier failure). A web replay row there keeps only the scenario, tolerance, counts and a
pointer to `web-replay-report.json`, not a second copy of the report. `claims.json` and
`spec.md` give every rule a `verification` status: `verified` (a linked check passed), `gap` (a
linked check failed, or the rule is only an assumption), or `untested` (proved, no linked check
yet), with its evidence origins (`ca`, `rea` or `unavailable`), and cite the latest linked spec check
(`spec_checks`: id, kind, passed, score, summary, at). `spec.md` lists each linked check with
its result and score. The web replay tools touch only project files and recorded evidence, so
Clean room allows them. They live in `crates/engine/src/tools/spec_verify_tools.rs`.

## Plugins: WASM components

A build with `--features wasm-plugins` (it compiles wasmtime, so it's off by default) also loads
WASM components. A component exports `craft-anything:plugin/tools` from
[`crates/engines/wit/plugin.wit`](../crates/engines/wit/plugin.wit): `describe` returns its tools
(name, title, description, input schema) as JSON, and `call(name, input)` answers
`{"ok": â€¦}` or `{"error": "â€¦"}`. List it in `config.toml`:

```toml
[[plugins.wasm]]
id = "wordtools"        # its toolset id; its tools become wordtools_<tool>
path = "C:/plugins/wordtools.wasm"
```

- It may also (or instead) export `craft-anything:plugin/checks`: ways of judging a build, run
  after the built-in checks of each round for the kinds of project they name. A check gets the
  build as JSON (every file's path and size, plus the text of the extensions it asks for) and
  answers passed, an optional 0-100 similarity and a summary; a failed one is shown to the builder
  to fix. Asset providers can't be plugins: they need the network.
- It may import nothing: no files, network, environment or clock, so its tools run without asking.
- Each call runs in a fresh instance with a work limit (fuel) and 256 MiB of memory; one that runs
  past them is stopped with an error.
- A plugin that can't be loaded, or a tool whose id is invalid or taken, is skipped and logged.
- Complete plugins in Rust, with build steps: a tool,
  [`examples/wasm-plugin-wordcount`](../examples/wasm-plugin-wordcount), and a check,
  [`examples/wasm-plugin-readme-check`](../examples/wasm-plugin-readme-check).

### Plugin API versions

The plugin API is `package craft-anything:plugin@<version>` in `plugin.wit`, versioned with semver;
a plugin exports the interfaces at the version it was built against
(`craft-anything:plugin/tools@0.1.0`).

- **Compatible means the same major version, and while it's 0.x the same minor too** (0.1.0 and
  0.1.7 work together; 0.2.0 doesn't). Craft Anything loads a compatible plugin whatever its patch
  version, and refuses an incompatible one by name ("exports â€¦ for API 0.2.0; this Craft Anything
  speaks 0.1.0") instead of silently skipping it.
- **A patch version only adds optional JSON fields**: in what a plugin returns (Craft Anything
  ignores fields it doesn't know) and in what it's given (plugins must ignore unknown fields too).
- **A minor version (while 0.x) or a major one** is anything else: a new or changed function, a
  field that becomes required, a changed meaning. The host's `API_VERSION`
  (`engines::wasm_plugin`) and the WIT package move together; a test checks they agree.

Code that defines tools at run time itself (a WASM host, a proxy for another protocol) uses
`registry::RuntimeTool` with `Engine::shared_with`: owned names, a JSON schema, and a function that
serves its tools, telling them apart by `ctx.tool`.

## Workspace map

```text
crates/
  evidence   L0  Evidence records, canonical ids, confidence, unknowns, ToolError (the error contract)
  formats    L0  Standalone parsers (no workspace deps, no I/O): ELF/PE/Mach-O/WASM/DEX/APK/ASAR/plist/.NET/Go/â€¦
  disasm     L1  Our own native engine (Clean room): decode, functions, CFG, xrefs, call graph, pseudo-C
  js         L1  JavaScript/Electron/web bundles: parse, module graph, IPC, source maps, unbundling
  analysis   L2  Analyzers producing evidence (triage, dossiers, trace, compare, app graph, rebuild ledger)
  platform   L2  Native services: owned processes, PTY capture, sandbox, engine store, atomic files
  engines    L3  Optional external engines: Ghidra bridge (Deep mode), adb, CDP, Frida, JADX, Apktoolâ€¦
  engine     L4  Session, projects (.cany), workspaces (what the person is making), the inbox
                 (questions/approvals), ToolSpec registry, settings, consent, the tool list
  ai         L5  AI backends (Anthropic, OpenAI, OpenRouter, local, agent CLIs, SSH) + agent loop + crews,
                 and the rebuild workflow (study â†’ build â†’ check â†’ refine)
  mcp        L5  MCP server: progressive toolsets, resources, prompts
  setup      L5  Connect to coding-agent apps; doctor; uninstall
  ui-egui    L6  The egui interface (Beginner + Experienced). The only crate that may use egui/eframe/winit/rfd.
  testkit        Test helpers and synthetic sample builders
apps/  craft-anything (desktop) Â· craft-anything-cli (CLI + `mcp`) Â· craft-anything-web (browser viewer)
xtask/ cargo xtask layers | fmt [--check] | tools [--check] | wasm | secrets [--history] | ci | version [set X.Y.Z]
```

Layering is enforced by `cargo xtask layers`.
