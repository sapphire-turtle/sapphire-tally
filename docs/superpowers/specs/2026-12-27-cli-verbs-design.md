# The tally's own CLI verbs: activity, stamp and heatmap on the command line

Issue: #92. Spec-scale (a new subcommand surface), so this document is the
deliverable — no implementation yet.

## Why

`sapphire-tally` runs the framework's verbs and nothing of its own:
`Command` in `crates/sapphire-tally-cli/src/cli.rs` is one flattened
`FrameworkCommand`. Every tally operation — activities, stamps, the heatmap —
is reachable only over MCP or from the desktop window. On a headless host,
recording a stamp means running an MCP client by hand or hitting the HTTP
endpoint with an API key. `sapphire-tally stamp add` is the obvious command
and it is not there. The READMEs already imply a full CLI surface.

## Goals

- The tally's verbs sit beside the framework's, at the top level:
  `sapphire-tally activity …`, `sapphire-tally stamp …`,
  `sapphire-tally heatmap`.
- Each verb is a thin client of the **running server**, over the same IPC the
  desktop window and `sapphire-tally mcp` use — the same `sapphire-tally.*`
  methods in `crates/sapphire-tally-mcp/src/methods.rs`. No new server
  surface, no new IPC methods, no change to `APP_API`.
- The framework's verbs keep their top-level place (`Command::Framework`
  stays flattened); the tally's join them as sibling variants.
- Exit codes follow the framework's convention: 0 on success, non-zero on a
  refused call, with the server's error text on stderr.

Non-goals:

- An in-process mode that runs without a server. The tally's data lives in
  the workspace the server serves; a verb that worked without one would have
  to guess the workspace, and the framework's own client verbs (`status`,
  `mcp`) already say "talks to the running server, which it does not start".
  The tally's verbs follow that shape exactly.
- Interactive pickers, TTY formatting beyond the default tables, `--json`
  (the methods already return JSON; see Output).
- Settings: `TallySettings::defs()` stays `Vec::new()` until a verb needs a
  key of its own.

## Design

### Command surface (`crates/sapphire-tally-cli/src/cli.rs`)

```rust
#[derive(Subcommand)]
pub enum Command {
    /// Activities: what the tally counts.
    #[command(subcommand)]
    Activity(ActivityCommand),
    /// Stamps: one occurrence of an activity.
    #[command(subcommand)]
    Stamp(StampCommand),
    /// Counts per period, with each activity's target and status.
    Heatmap(HeatmapArgs),
    #[command(flatten)]
    Framework(FrameworkCommand),
}
```

Argument shapes (clap structs; flags mirror the MCP tool params one-for-one,
so the two surfaces cannot drift in what they accept):

- `activity add --title <T> [--unit <day|week|month>] [--target <N-bound>]
  [--color <swatch|oklch>] [--description <D>]`
- `activity list`
- `activity get <id>`
- `activity update <id> [--title <T>] [--unit <u>|--no-unit]
  [--target <t>|--no-target] [--color <c>|--no-color] [--description <D>|--no-description]`
  — the `--no-*` flags are the CLI face of the methods' `clearable`
  empty-string semantics (an empty arg removes the field on update).
- `activity delete <id> [--with-stamps]`
- `stamp add <activity-id> [--at <ISO-8601>] [--comment <C>]`
- `stamp list [--activity <id>] [--from <date>] [--to <date>]`
- `stamp get <id>`
- `stamp update <id> [--activity <id>] [--at <ISO-8601>] [--comment <C>]`
- `stamp delete <id>`
- `heatmap [--activity <id>] [--from <date>] [--to <date>]`

`<id>` is a grain id, parsed by the same `parse_id` the methods use — an
invalid id is refused client-side with clap's error, before any IPC.

### Dispatch (`crates/sapphire-tally-cli/src/lib.rs`)

`run()` gains a match arm per tally variant, before the framework's:

1. Build the tokio runtime as today.
2. `sapphire_ipc::connect_or_absent(Endpoint::for_app("sapphire-tally"),
   "sapphire-tally", ClientInfo { … })` — the same dial `sapphire-tally mcp`
   makes. `Ok(None)` prints `no sapphire-tally server is running — start it
   with \`sapphire-tally serve\`` to stderr and exits 1; an
   `ApiVersionMismatch` prints its advice and exits 1.
3. `client.call(names::…, params)` with the params struct the method already
   takes (`ActivityAddParams` etc. from `sapphire-tally-mcp`), which are
   `Serialize` + `DeserializeOwned` today.
4. The methods return `Result<String, String>` of pretty JSON. The CLI
   re-serialises it through serde and prints it; an `Err` goes to stderr
   verbatim (it is already the user-facing text) and exits 1.

`Command::Framework` keeps its existing arm untouched, including the
`warn_if_shadowed()` behaviour on `status`.

### Output

Pretty JSON to stdout, exactly what the MCP tools return today — including
the decorated log entries (`activity_title`, `target`, `status` on stamps
and heatmap buckets). Rationale: the JSON is the contract the agent tools
already ship, it round-trips through `jq`, and a human-facing table format
is a separate cosmetic decision that should not gate the verbs. A `--quiet`
flag printing just the new record's id on `add` is a possible follow-up, not
in this spec.

### Tests

- `crates/sapphire-tally-cli/tests/cli_parse.rs`: every new verb parses;
  the framework's verbs still parse as `Command::Framework(_)`; a bad
  `--target` shape is refused at parse time.
- One end-to-end test in the style of `crates/sapphire-tally-server/tests/
  mcp_tools.rs`: start a server on a temp endpoint, run `activity add` →
  `stamp add` → `heatmap` through `run()` (or the dispatch function directly,
  if `run`'s process-exit makes it awkward — in which case extract the
  per-verb body into a testable function and keep `run` as the exit-code
  wrapper).

### Docs

- `README.md` / `README.ja.md`: the Usage block lists the tally's verbs
  beside the framework's; the Desktop section's "with a subcommand" sentence
  gains `activity`, `stamp`, `heatmap` to its list.
- This spec's implementation, when it lands, references #92 and closes it
  only on a verified merge.

## Design decisions (self-answered, per the spec-first flow)

1. **IPC to the running server, not in-process.** The tally's data lives in
   the workspace the server serves; `workspace select` can move it
   underneath. Every other client (desktop, MCP) goes through the server's
   router, and the verbs reuse that path with zero new server code.
2. **Flags mirror MCP params 1:1.** One vocabulary for both surfaces; the
   `clearable` semantics get explicit `--no-*` flags because an empty string
   is not expressible in clap otherwise.
3. **JSON output, not tables.** The methods' JSON is already the shipped
   contract; tables can come later without changing the verbs' shape.
4. **No server start-on-demand.** Matches `mcp`'s documented behaviour and
   keeps the failure mode ("server not running") identical across verbs.
5. **`APP_API` stays 3.** No method signature changes; the CLI is a new
   client of existing methods.

## Open questions for Fumito

Both answered by Saphina on 2026-12-27; the spec is unchanged by them.

- **Is JSON-only output acceptable as the first cut?** Yes. These verbs are
  the scripting surface, not the human surface — the desktop window already
  owns the human view, and every verb here is a thin client of a method the
  MCP server exposes. A table would be a second formatter to keep in step
  with methods that can still change shape. Ship JSON; add tables only when
  a concrete non-script consumer asks for one.
- **Should `stamp add` without `--at` default to now?** Yes, default to now,
  matching the MCP tool. Requiring an explicit timestamp on the CLI would
  make the common case (recording something that just happened) pay a flag
  for nothing, and would diverge from the MCP surface for no gain. The
  `--at` flag stays for back-filling.

## Migration

None. Purely additive: no existing command, flag or output changes.