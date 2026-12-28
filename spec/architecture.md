# mcpup v0.1 architecture

## Scope and product boundary

`mcpup` owns detection, installation, and removal of local stdio MCP server entries for local coding agent hosts. It does not install Agent Skills, serve MCP tools, run a daemon, or act as a remote registry client. Version 0.1 supports stdio server entries only.

The repository has four specification artifacts and one reference interpreter:

| Path | Role |
| --- | --- |
| `spec/hosts.json`, `spec/hosts.schema.json` | Declarative host catalog and its JSON Schema. |
| `spec/architecture.md` | Public types, state rules, safety rules, protocol, and process rules. |
| `testdata/cases/*.json`, `testdata/cases.schema.json` | Black-box golden cases and their JSON Schema. |
| `scripts/run-conformance` | Schema checks, golden cases, fault-injection self-tests, and clean-room replay. |
| `rust/` | `mcpup` Rust library and `mcpup` binary. |

The Rust crate embeds a generated copy of `spec/hosts.json` (`rust/src/hosts.generated.json`, refreshed by `scripts/sync-catalog.mjs`) at compile time. Host IDs, aliases, paths, environment variable names, container keys, entry shapes, and CLI templates come from the catalog. The crate branches only on catalog policy fields.

## Host catalog model

The catalog root has `schemaVersion`, `policy`, and `hosts`. `policy.nonStdioUrlKeys` lists the JSON keys that mark a remote entry. `policy.stdioTransport` is the accepted value for a `transport` field. `policy.notFoundExclusions` lists phrases that exclude a line from not-found classification. `policy.notFoundWithoutName` lists not-found phrases that need no server name on the line.

Each host has these fields:

| Field | Meaning |
| --- | --- |
| `id`, `displayName`, `aliases` | Canonical ID, label, and accepted alternate names. IDs and aliases are unique across all hosts. |
| `binaries` | Executable names that detect the host and can serve as its CLI. The first match on `PATH` wins. |
| `desktopPaths` | Path templates whose existence detects the host. |
| `autoDiscovery` | Optional rule with `mode` and optional `env`. |
| `env` | Map from environment variable name to a path policy or `{ "barrier": true }`. |
| `acceptedTypes` | Values of the entry `type` field that count as stdio. |
| `sources` | Ordered configuration sources and barrier paths. |
| `cli` | Optional native command policy. |

A config source has `path`, `format` (`json`, `toml`, or `yaml`), `container` key path, optional `nestedContainer`, `writable`, optional `whenEnvSet`, optional `whenEnvUnset`, and optional `entry` policy. A barrier source has `path` only. A writable source must use JSON and must have an entry policy.

The entry policy has `typeField`, `typeValue`, `command` (`string` or `array`), `defaults`, and `overrides`. `defaults` adds keys only when the existing entry lacks them. `overrides` sets keys on every install.

The CLI policy has `add` and `remove` templates, `stdin` (`"\n"` or `null`), `successRequires` (`"Saved '{name}'"` or `null`), `alreadyExists` patterns, and `notFound` patterns.

Template tokens:

| Token | Meaning |
| --- | --- |
| `~`, `~/...` | The home directory or a path under it. |
| `$VAR`, `$VAR/...` | An environment path value plus an optional suffix. |
| `{name}`, `{command}` | The server name or executable. |
| `{args}` | All server arguments as one string, or as separate arguments when the template token is exactly `{args}`. |

Environment path policies have these fields:

| Field | Values | Rule |
| --- | --- | --- |
| `default` | path template or absolute path | Used when the variable is unset and when it is empty with `empty: "default"`. |
| `empty` | `default` or `reject` | An empty value uses the default or fails with `invalid-env`. |
| `tilde` | `expand` or `reject` | A value that starts with `~` expands against home unless the policy rejects it. `~user` is invalid. |
| `relative` | `reject` | A relative value fails with `invalid-env`. |
| `windows` | path policy object | On Windows, replaces the variable name with `windows.env` when present and uses the inner policy. |

An environment path value is checked before its policy applies. A value with leading or trailing whitespace, a control or Unicode formatting character, or a `..` path segment fails with `invalid-env`. On Unix, a value with a backslash or a drive prefix also fails. On Windows, native drive-prefixed and backslash paths are valid absolute paths. The control and formatting character set is the same set used for server names. A value that starts with `~` must be `~` or start with `~/`, and `~//` fails. An empty value skips these checks and follows the `empty` policy.

A barrier variable marks layered configuration. A non-empty barrier variable makes the host indeterminate or blocks a write with `not-lossless`. The same rule applies to a barrier source path that exists.

The catalog order is alphabetical by host ID. Host selection keeps catalog order. Automatic mode is selected by `Auto`, `auto`, `*`, `all`, an empty host list, or a list that contains any of `auto`, `*`, and `all`. For detection, automatic mode selects each present host. For install and uninstall, automatic mode selects each present host that has a resolved CLI binary on `PATH` or a writable configuration source, before prompting, dry-run, or execution. An explicit list or a single name resolves IDs and aliases after trimming whitespace and ignoring case, removes duplicates, and fails the whole request with `unknown-host` when one name is unknown. Explicit selection still returns `executable-not-found` for a CLI-only host whose binary is not on `PATH`.

## Presence and automatic discovery

A host is present when one of these conditions holds:

1. A name in `binaries` resolves to an executable file on `PATH`. On Unix, the file has an execute bit.
2. The host has `autoDiscovery` with mode `binary-or-absolute-env-dir`, and the named environment variable expands to an absolute path that is an existing directory. Tilde expansion follows the environment policy of that variable. A value that fails the environment value rules counts as absent. An unset or empty variable does not select the host.
3. The host has no `autoDiscovery`, or has `autoDiscovery` with mode `binary-or-desktop`, and a path from `desktopPaths` exists. Path resolution errors count as absent.

For `gemini-cli`, condition 2 applies with `GEMINI_CLI_HOME`. An existing `~/.gemini/settings.json` alone does not select `gemini-cli`. The `gemini` binary or an existing absolute directory from `GEMINI_CLI_HOME` is necessary.

Detection never starts a child process and never writes a file.

## Detection states

Each detection result has state `configured`, `missing`, or `indeterminate`, and an optional reason. `HostState::Missing` (`missing`) means that no applicable configuration source contains an entry for the requested server. It does not indicate whether the host executable is installed or available on `PATH`. Explicit selection can return `missing` for an absent host. `HostState::Configured` (`configured`) indicates only that a configuration source contains an entry for the requested server.

| Reason | Cause |
| --- | --- |
| `invalid-env` | An environment path fails its host policy. |
| `not-lossless` | A barrier variable or barrier path applies, or a writable JSON file contains comments or trailing commas. |
| `malformed-config` | JSON, TOML, or YAML parsing fails. |
| `invalid-config` | The root or a container has the wrong JSON shape. |
| `unreadable` | The file exists but reading fails, the path is not a regular file, or the file is larger than 8 MiB. |

Detection evaluates a host in this order:

1. If a barrier variable for the host is non-empty, return `indeterminate` with `not-lossless`.
2. For each barrier source, resolve its path. A resolution error returns `indeterminate` with the matching reason. An existing path returns `indeterminate` with `not-lossless`.
3. For each config source that passes its gate, read and parse the file. `whenEnvSet` requires a non-empty variable. `whenEnvUnset` requires an unset or empty variable.
4. Missing files and empty files produce an empty object. A source with the server name in its container sets a configured flag.
5. Keep the first indeterminate reason in source order. Indeterminate wins over configured and missing.
6. Return `configured` when a source contains the server name. Otherwise return `missing`.

Parsing rules:

| Format | Rule |
| --- | --- |
| JSON, writable | Strict JSON only. A file that parses only after comment and trailing comma removal returns `not-lossless`. |
| JSON, read-only | Strict JSON first. A file that parses after comment and trailing comma removal is accepted. |
| TOML, read-only | TOML parsing must succeed. Values convert to JSON for container lookup. |
| YAML, read-only | YAML parsing must succeed. An empty document is an empty object. Values convert to JSON for container lookup. |
| All formats | The root value must be an object. A missing container key means no entry. A container that exists but is not an object returns `invalid-config`. |

For a source with `nestedContainer`, lookup uses the nested path when `nestedContainer` extends `container` and the top container has the next `nestedContainer` key. For `opencode`, the top container is `mcp` and the next key is `servers`. Otherwise lookup uses the top container. Writes use the same rule so existing files keep their layout.

## Public Rust API

The crate exports these types from `mcpup`:

| Type | Fields or meaning |
| --- | --- |
| `Server` | `name`, `executable`, `args`. Construct with `Server::new` and `with_args`. |
| `HostSelector` | `Auto` or `Explicit(Vec<String>)`. |
| `HostState` | `Configured`, `Missing`, `Indeterminate`. |
| `HostDetection` | `host`, `display_name`, `state`, `reason`. |
| `DetectOptions` | `server_name`, `hosts`. Construct with `DetectOptions::new`. |
| `PromptPolicy` | `Never` or `TerminalDefaultNo`. |
| `InstallOptions` | `server`, `hosts`, `dry_run`, `prompt`. Construct with `InstallOptions::new`, `with_dry_run`, and `with_prompt`. |
| `Outcome` | `Installed`, `Uninstalled`, `Unchanged`, `Canceled`, `Error`. |
| `HostOutcome` | `host`, `outcome`, `changed`, `error`, `message`, `command`, `path`. |
| `OperationReport` | `ok`, `canceled`, `results`, `messages`. |
| `PromptIo` | Trait with `write` and `read_line`. `StdPromptIo` uses standard streams. `CapturePromptIo` uses in-memory buffers. |
| `Category` | Error category with `as_str`. |
| `Reason` | Indeterminate reason with `as_str` and `category`. |
| `Failure` | `category` and `message`. `Result<T>` is `std::result::Result<T, Failure>`. |
| `Context` | `home`, `env`, `cwd`, `path_dirs`. `from_process` reads the process environment. |
| `Catalog` | `load` parses and validates the embedded catalog. `resolve_selection` resolves names after trimming whitespace and ignoring case. |

The `mcpup::spec` and `mcpup::faults` modules are public.

The crate exports these functions:

| Function | Behavior |
| --- | --- |
| `detect_hosts` | Select hosts and return one `HostDetection` for each. |
| `install_server` | Install with `StdPromptIo`. |
| `install_server_with_prompt_io` | Install with a caller-supplied `PromptIo`. |
| `uninstall_server` | Remove the server from selected hosts. It never prompts. |
| `host_present` | Report whether one host is present. |
| `display_command`, `quote_arg` | Render a command preview with the same quoting as CLI messages. |

The functions return structured results and never exit the process. A selector error, an invalid server name, or an empty executable returns `Err(Failure)`.

A server name is invalid when it is empty after trimming whitespace, starts with `-`, or contains a control or Unicode formatting character. The leading `-` check uses the untrimmed name. The formatting characters are U+061C, U+200B to U+200F, U+2028 to U+202E, U+2060 to U+206F, U+FEFF, and U+FFF9 to U+FFFB. Detection, installation, and removal all apply this rule. Per-host failures become `Outcome::Error` results and keep the report `ok` false. A report is `ok` when no result has outcome `error`.

Human-facing text replaces control and Unicode formatting characters with one space each. This rule applies to every `OperationReport.messages` value, every `HostOutcome.message` value, every prompt line, and the top-level `message` of a failure response. Raw values in `command` and `path` fields stay unchanged.

Error categories:

| Category | Meaning |
| --- | --- |
| `invalid-request` | Bad request fields, an invalid server name, an empty executable for install, or an invalid prompt mode. |
| `unknown-host` | A host name in an explicit selection matches no ID or alias. |
| `invalid-env` | An environment path violates its host policy. |
| `not-lossless` | Layered configuration or a lossy writable format prevents a safe edit. |
| `invalid-config` | Malformed or wrongly shaped configuration, or no install target. |
| `non-stdio-transport` | The existing entry uses a remote URL or a non-stdio type or transport. |
| `executable-not-found` | A CLI-only host has no binary on `PATH`. |
| `command-failed` | A native CLI command failed or its output did not confirm success. |
| `hermes-confirmation-missing` | A command with `successRequires` exited zero without the required text. |
| `already-exists` | The CLI still reports an existing server after a remove and retry. |
| `io-error` | Reading or writing a file failed. |

## Installation and removal

Install validates the server name and executable, selects hosts, and optionally prompts. Uninstall validates the server name. A leading `-` in a server name is forbidden because it can become an option in a native CLI command. Each operation then processes the hosts in catalog order. A failure in one host does not stop later hosts.

Prompt rules:

1. Prompt only for install with `PromptPolicy::TerminalDefaultNo`, no dry-run, a non-empty host list, and either assumed TTY or both stdin and stdout as TTYs.
2. Never read stdin in other cases.
3. Print the target list and one question to `PromptIo`. Replace control and Unicode formatting characters in each listed target with spaces. Accept only trimmed, case-insensitive `y` or `yes`.
4. Add every prompt line to `OperationReport.messages` in order before the outcome messages. `CapturePromptIo` receives the lines written to `PromptIo`: the prompt lines and, on cancel, `Canceled.`. On cancel, the prompt lines are followed by `Canceled.` in `report.messages` too. Other outcome messages go only to `report.messages`.
5. Any other answer cancels all hosts. Each result has outcome `canceled` and `changed: false`. The report has `canceled: true` and `ok: true`.
6. `CapturePromptIo` returns the provided input line. `StdPromptIo` writes to stdout and reads one line from stdin.

Install and uninstall choose one target for each host:

1. If a CLI binary resolves on `PATH`, run the native CLI.
2. Otherwise, if a writable config source exists, edit that JSON file. This branch covers the `agy` fallback when `agy` is absent.
3. Otherwise, return `executable-not-found` for a host with a CLI policy, or `invalid-config` for a host without a target.

JSON install steps:

1. Check barrier variables and barrier paths. A barrier returns `not-lossless`.
2. Resolve the writable source path and read it. A missing file is an empty object. Install and uninstall reads apply the same regular-file and 8 MiB limit as detection; a file that fails the limit or the read returns `io-error`.
3. Find the container path and the existing entry.
4. If the entry is an object, run the non-stdio guard. Keep the object so unrelated fields survive. If the entry is not an object, return `invalid-config`.
5. Apply the entry policy. Set the type field and value when configured. Write `command` as a string plus `args`, or as one array of executable and arguments. Insert missing `defaults`. Set `overrides` without condition.
6. Insert the entry into the container, create missing container objects, and render pretty JSON with a final newline.
7. Write atomically unless this is a dry-run.
8. Return outcome `installed`.

The non-stdio guard rejects an entry when any of these conditions holds:

1. The entry has a key from `policy.nonStdioUrlKeys`.
2. The entry has a `type` value that is not in the host `acceptedTypes`.
3. The entry has a `transport` value that is not `policy.stdioTransport`.

JSON uninstall steps:

1. Check barriers.
2. Read the file, find the container, and find the entry. A missing file, container, or entry returns outcome `unchanged` with `changed: false` and no write.
3. Run the non-stdio guard on an existing object entry. A non-object entry returns `invalid-config`.
4. In dry-run, return outcome `uninstalled` with `changed: false` and no write.
5. Remove only the named entry, render, and write atomically. Return outcome `uninstalled` with `changed: true`.

Dry-run never prompts, never runs the target binary, and never writes a file. It reports outcome `installed` or `uninstalled` with `changed: false`, the planned path or command, and a plan message.

## Child-process rules

The native CLI path runs only for a host with a CLI policy and a binary on `PATH`.

1. Expand the add or remove template. Prepend the resolved binary name as `argv[0]`. The add template places `--` before the executable. The remove template lists the name as an argument, and name validation rejects a leading `-`. Expansion scans the template once from left to right. Inserted values are not expanded again, so a value that contains `{name}`, `{command}`, or `{args}` stays literal. An unknown brace sequence stays unchanged.
2. Pass arguments directly to the child without a shell.
3. Set stdin to null when `cli.stdin` is null. Otherwise pipe the literal `cli.stdin` value, which is one newline for `hermes`, and close the pipe. A closed pipe from a child that exits early does not fail the command.
4. Capture stdout and stderr. Combine them as stdout, one newline, then stderr.
5. Match `alreadyExists`, non-zero `notFound`, and `successRequires` patterns against the combined text without case sensitivity. Zero-exit uninstall not-found matching checks stdout only. Replace `{name}` in `successRequires`.
6. The child uses the environment and working directory from `Context`. The caller does not connect a TTY.

CLI install steps:

1. Run a read-only preflight. Barrier variables and paths return `not-lossless`. Each gated config source must parse and have a valid container. An existing non-object entry returns `invalid-config`. An existing non-stdio entry returns `non-stdio-transport`. An invalid environment path returns `invalid-env`. An unreadable file returns `io-error`. No child process starts after a preflight failure.
2. In dry-run, return outcome `installed`, `changed: false`, the add command, and a plan message.
3. Run the add command. On success without an already-exists pattern, check `successRequires`, then return `installed` with `changed: true`.
4. If the add output matches an already-exists pattern, run the remove command, keep its exit outcome for failure diagnostics, and run the add command again. A success without the pattern passes the success check. A repeated pattern returns `already-exists` and records any remove failure status in the diagnostic message. Any other retry failure (including spawn/wait errors, non-zero exit, or missing confirmation) preserves its error category and records whether the remove step failed or succeeded.
5. A failed add without an already-exists pattern returns `command-failed` with the binary name, stage, and exit status. Default error messages do not echo raw child stdout or stderr.

CLI uninstall steps:

1. Run the same preflight.
2. In dry-run, return outcome `uninstalled`, `changed: false`, the remove command, and a plan message.
3. Run the remove command. When the command exits zero and every non-empty stdout line matches a `cli.notFound` pattern with no `policy.notFoundExclusions` phrase and names the server as one token, return `unchanged` with `changed: false`. Any other zero exit returns `uninstalled` with `changed: true`. A non-zero exit with a not-found match on combined output returns `unchanged` with `changed: false`. Other failures return `command-failed` with the binary name, stage, and exit status.

A line is a not-found match when it contains a `cli.notFound` pattern, contains no `policy.notFoundExclusions` phrase, and either names the server as one token or contains a `policy.notFoundWithoutName` pattern. Splitting a line at characters other than ASCII alphanumeric, `_`, `-`, `/`, `\`, and `.` gives the tokens of that line.

Messages use these formats and the sanitizer rule above:

| Situation | Message |
| --- | --- |
| Config install | `installed <host> (<path>)` or `would install <host> (<path>)` |
| Config uninstall | `uninstalled <host> (<path>)` or `would uninstall <host> (<path>)` |
| Nothing to remove | `<host> unchanged (<path>)` |
| CLI install or uninstall | `installed <host> via cli`, `uninstalled <host> via cli`, or `<host> unchanged` |
| CLI dry-run | `would run: <command>` |
| Host failure | `error <host>: <category>` |
| Prompt cancel | `Canceled.` |

Paths in messages show the home directory as `~` and use forward slashes. Command previews quote an argument with single quotes when it is empty or contains whitespace, a single quote, or a double quote. A single quote inside quotes becomes `'\''`.

## Atomic file writes and symlinks

Each config write uses one replacement sequence:

1. If the target path is a symlink, resolve it to its canonical target. Keep the symlink itself in place.
2. Create missing parent directories of the target.
3. Create a unique temporary file in the target directory with the name `.<file>.mcpup-tmp-<pid>-<counter>-<nonce>`. Creation uses exclusive create mode (`create_new`), sets Unix mode `0600` at open time (subject to process umask, so a new file has mode at most `0600`), and retries on collision without removing any pre-existing file.
4. Write all bytes to the open temporary file.
5. When the target exists, apply its permission mode to the open temporary file descriptor.
6. Sync the temporary file and rename it over the target in the same directory.
7. Remove only a temporary file created by this call when a subsequent step fails.

A write error returns category `io-error`. The rename keeps the file mode of an existing target. Ownership, ACLs, and extended attributes are outside the v0.1 contract. Windows behavior for `windows` environment policies is specified in the catalog but is not verified in v0.1.

## Conformance binary protocol

The runner invokes the binary as `mcpup conformance '<request-json>'`. The request JSON is `argv[2]`. The command prints one JSON response line to stdout and exits with code 0 for every request result, including invalid request JSON. A missing argument or a wrong subcommand writes usage to stderr and exits with code 2. Invalid request JSON produces an `invalid-request` response with exit code 0.

Request fields:

| Field | Rule |
| --- | --- |
| `operation` | `detect`, `install`, or `uninstall`. |
| `server` | Object with required `name` and optional `executable` and `args`. Required for every operation. Install requires a non-empty `executable`. Uninstall and detect use `name` only. |
| `hosts` | One string or a list of strings. It follows the selector rules. One string other than an auto selector selects that host. |
| `dryRun` | Boolean, default false. |
| `prompt` | `never`, `terminal`, or `assume-tty`. Default `never`. Unknown values return `invalid-request`. |

`assume-tty` sets native TTY detection to true for the prompt decision. For install without dry-run in this mode, the binary reads at most one line from stdin and passes it to `CapturePromptIo`. In all other modes the conformance path does not read stdin. `terminal` keeps real TTY detection, which is false for a piped conformance process. Unknown request fields return `invalid-request`.

The response has `operation`, `ok`, `canceled`, `error`, `message`, `messages`, and `results`. A top-level failure sets `error` to the category, `message` to the failure text, and leaves `results` and `messages` empty. A normal report sets `error` and `message` to null. The response is one JSON line. Control characters in JSON strings use standard JSON escapes such as `\n`, or a `\uXXXX` escape. Unicode formatting characters in JSON strings use a `\uXXXX` escape. The sanitizer rule makes every human-facing message a single line without control or formatting characters, so the parsed message fields are safe single-line text.

Detection results have `host`, `state`, optional `reason`, `changed: null`, and `error: null`. Outcome results have `host`, `outcome`, `changed`, `error`, and optional `message`, `command`, and `path`. Absent optional fields are omitted from JSON. Result order follows catalog order. The `message` of an error result is diagnostic text and golden cases do not compare it.

Prompt text lines:

1. `MCP hosts to update:`
2. One line `  - <host> (<target>)` for each selected host.
3. `Install MCP server '<name>' for <host>? [y/N]` for one host, or `Install MCP server '<name>' for N host(s)? [y/N]` for several hosts. The target is the CLI command preview when a CLI binary resolves, or the config path otherwise.

## Fault injection

A Cargo feature named `fault-injection` enables test hooks. The helper `mcpup::faults::dropped(name)` returns true only when the feature is enabled and the comma-separated `MCPUP_FAULT_DROP` environment variable contains the name.

| Guard name | Dropped check |
| --- | --- |
| `non-stdio` | Install, uninstall, and CLI preflight skip the non-stdio entry guard. |
| `relative-path` | Environment path resolution accepts a relative value as a relative path instead of returning `invalid-env`. |
| `key-preservation` | JSON install discards the existing entry map and replaces the root with a fresh object that holds only the new entry. |
| `hermes` | CLI success skips the `successRequires` text check. |

A build without the feature ignores `MCPUP_FAULT_DROP`.

## Conformance runner

`scripts/run-conformance` runs outside the working tree for its temporary files and returns a nonzero exit code when a check fails. It performs four stages:

1. Schema stage. Validate `spec/hosts.json` against `spec/hosts.schema.json`. Validate every `testdata/cases/*.json` against `testdata/cases.schema.json`. Require the file name to match the case ID, require unique IDs, and require each catalog host ID to appear in at least one expected result.
2. Golden stage. Build the crate offline and run every case. Then run the protocol checks: no arguments and a wrong subcommand exit with code 2 and write usage to stderr, and a malformed request JSON returns exit code 0 with an `invalid-request` response. For each case, the runner creates a temporary sandbox with these parts: `home`, a `bin` directory with one Node stub per declared binary, `cwd`, declared files, directories, and symlinks, declared permission modes, and a fresh environment that contains only `HOME`, `PATH`, `TMPDIR`, `MCPUP_STUB_CONFIG`, plus case `env` values with `{sandbox}` replaced. Every declared sandbox or expected path must be a relative POSIX path. Each segment must match `[A-Za-z0-9._@+-]+` and must not be `.` or `..`. The schema and the runner enforce the same rule. The path must stay inside the sandbox after both a lexical check and a canonical real-path check, resolved through the deepest existing ancestor directory. A symlink target follows the same rule. A sandbox path or symlink target must not start with a `bin` segment in any letter case; that directory holds the runner stubs and no case writes there. A stub name must be a single path segment. Case `env` and `unsetEnv` names must be environment variables that appear in a catalog environment policy. A case `env` value must be empty, `~`, start with `~/`, start with `{sandbox}/` with the rest as a safe sandbox path, or be a relative path. It must not have leading or trailing whitespace, a C0 or C1 control character or a Unicode formatting character, a backslash, `//`, a `.` or `..` path segment, a leading `/`, or a drive prefix. A `{sandbox}` token is allowed only at the start and must be followed by `/`. The schema and the runner enforce the same rule. This case fixture rule is stricter than the SDK value rule so cases stay portable. Declared permission modes must be integers from 0 to 438 with no execute bits; the schema and the runner enforce the same set of 64 modes. The runner starts the conformance command with `terminalInput` on stdin. It compares response fields, messages, the ordered stub command log with stdin, file contents, parsed JSON, permission modes when declared, absent paths, and preserved symlinks. An error while preparing or checking a case fails that case.
3. Fault-injection stage. Build with `--features fault-injection` and rerun one target case for each guard with `MCPUP_FAULT_DROP` set to that guard. Require each target case to fail. Then rebuild without the feature. The target pairs are `non-stdio` with `install-refuses-non-stdio`, `relative-path` with `install-rejects-relative-env`, `key-preservation` with `install-key-preservation`, and `hermes` with `install-hermes-confirmation-missing`.
4. Clean-room stage. Copy `spec` and `testdata` to a new temporary directory outside the repository. Copy `rust/Cargo.toml` and `rust/Cargo.lock` when present. Before the clean-room command runs, mutate the copied catalog, hosts schema, cases schema, and every case. The mutator collects these catalog tokens: host IDs, display names, aliases, and binary names; environment variable names, including Windows environment names and the auto-discovery environment name; path segments from desktop paths, source paths, environment defaults, and Windows defaults, except `$` placeholders and the literal segment `config`; container and nested container keys; `whenEnvSet` and `whenEnvUnset` names; keys and string values in entry `defaults` and `overrides`; policy URL keys, the stdio transport value, and not-found phrase lists; literal CLI arguments from `add` and `remove`, except `{...}` placeholders and `--`; and `alreadyExists` and `notFound` phrases. Tokens shorter than two characters are omitted. It sorts tokens longest first and replaces each token with a fresh `zq<N>qz` token. A leading `.` stays unchanged. The mutator maps `$NAME` to `$` plus the replacement for `NAME`, so environment templates and environment names stay aligned. It replaces tokens case-insensitively at identifier boundaries in string values. In the catalog it mutates every string value and mutates JSON keys only inside `env`, `defaults`, and `overrides` maps. In the hosts schema it mutates only `enum` and `const` string values, so schema-fixed values that share a mutated token stay aligned with the catalog. Catalog structural keys and schema-fixed enum values without a mutated token stay unchanged. Because policy `stdioTransport` shares the token `stdio` with entry `typeValue` and `acceptedTypes`, those values mutate together with the hosts schema enum. In the cases schema and every case it mutates every JSON key and string value. It keeps the exact uppercase word `MCP` only under expected `messages`, `messagesContain`, and `messagesNotContain` keys. It mutates every other occurrence so CLI stub output matches the mutated policy. The before-stage self-test checks a synthetic catalog and sample for token residue, prompt `MCP`, container keys, environment template alignment, Windows env tokens, entry map keys, CLI words, the unchanged `config` path segment, and the unchanged catalog structural keys. Without `MCPUP_CLEAN_ROOM_CMD`, copy `rust/src` into the clean root after the mutation, then regenerate `rust/src/hosts.generated.json` from the mutated catalogue with `scripts/sync-catalog.mjs --root <clean root>`. When `MCPUP_CLEAN_ROOM_CMD` is set, run that shell command in the clean root with `CLEAN_ROOM_ROOT` set, and let the command create `rust/src` from the mutated specification and cases. Validate the mutated catalog against the mutated hosts schema. Build the clean copy offline. Run every mutated golden case and the protocol checks against the clean binary. Run one mutated detect case against the original binary and require that case to fail. Run the fault-injection stage against the clean build. A build that hard-codes a mutated catalog value that a mutated golden case exercises fails that case. The stage does not mutate schema-fixed enum values without a mutated token, such as CLI `stdin` and `successRequires`, entry `typeField` and `command`, source `kind` and `format`, discovery modes, and environment policy enums, the literal `config` path segment, single-character path segments or default values, CLI placeholders and `--`, and catalog structural keys. Values that no golden case exercises, such as `displayName` or unused aliases, are not checked by the clean-room run. It also runs on the current platform only, so Windows-only policy behavior has no golden case and is not proven by this stage.

Flags `--no-faults`, `--no-clean-room`, and `--keep-sandbox` control the expensive stages and sandbox cleanup for local diagnosis.
