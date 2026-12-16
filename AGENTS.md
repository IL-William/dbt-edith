# Working on dbt-edith

A browser IDE for dbt projects: editor, terminal and lineage, served from one
binary that contains its own frontend. It reads a dbt project, it never runs
dbt.

**The constraint behind most of this codebase:** it has to run on a locked-down
Windows VM where nothing can be installed. No runtime, no npm, no installer.
That is why there is no build step, no framework, and a short dependency list.

## Verify

```
./scripts/check.sh          # Rust tests, Clippy, rustfmt, both audits, the Snowflake script, the linters, dbt itself, the MCP server, the tour, the depth control, Edith's menu and the static site in Chrome, browser tests, syntax
```

Run it before saying a change works. It is the only answer to "how do I check
this", and it needs nothing installed beyond Rust and macOS. Clippy is held to
`-D warnings` on stable, with three lints allowed crate-wide in `Cargo.toml`
and any other allow carrying its reason where it sits (0171); it skips itself
without the `clippy` component. Run `cargo fmt` before it: only the Rust code
is formatted, by `rustfmt.toml`, and `check.sh` fails on a file that is not
(0172); never resolve a conflict in a formatted file by hand, take one side and
run `cargo fmt`. The audit step
needs `cargo install cargo-audit --locked` and skips itself without it, like
the browser half without a JavaScript shell. A passing run that skipped
anything ends on `passed, but skipped:` and the parts it left out, never on
`all good`, so say which when reporting it. The second audit compares
`web/vendor/` with its upstream releases by hash, offline too, and asks OSV
about it when online. GitHub Actions runs the Rust tests and both audits on
every push and every Monday, Clippy and rustfmt on every push only (0171, 0172), never the browser half, which wants
macOS (0013). The Snowflake script is tested against a fake connector, so it
needs no warehouse, only Python 3.10 or later, and skips itself without one.
`scripts/lint.py` runs Ruff, ShellCheck and Biome at the versions CI runs, each
fetched from its GitHub release and checked against a SHA-256 pinned in the
script, so nothing is installed; offline with nothing cached it skips itself,
and CI runs it on every push and pull request (0173).
The selection engine and the lineage are compared with `dbt ls`, and the unused
config paths with dbt's warning (0103) and the Checks lists with what the
manifest says (0116), on `tests/fixtures/jaffle_shop` and on Fivetran's Shopify,
cloned at a pinned tag, which needs dbt-core and dbt-duckdb: set `DBT_PYTHON` to
a Python that has them, or `DBT` to a dbt executable. It skips itself without
either, and skips Shopify without git or the network; CI runs it on every model
for two versions of dbt-core (0033, 0056). The MCP server is driven over its
stdio on the same Jaffle Shop by `scripts/walk_mcp.py` and compared with the
command line's answers; it needs the same dbt, skips itself without it, and CI
runs it (0110).
The guided tour is walked step by step in headless Chrome on the same Jaffle
Shop by `scripts/walk_tour.py`, which needs that dbt and Chrome and skips
itself without either; CI does not run it, having no Chrome to drive (0074).
`scripts/walk_depth.py` drives the lineage's depth control there the same way,
`scripts/walk_menu.py` Edith's menu under a real pointer, and
`scripts/walk_export.py` an export of the lineage with the Halloween theme on and in Light, and the Export menu, and
`scripts/walk_site.py` the static site, written on Jaffle Shop and Shopify and compared with the server, column lineage over an invented cache and invented DAGs in a repository beside the project included, from `file://` and over HTTP (0177, 0182, 0183).
[docs/testing.md](docs/testing.md) lists each part and how to run it alone.
Updating a vendored library means replacing its files and changing its
version and each file's SHA-256 in `scripts/audit_vendored.py`, and its
version in `THIRD_PARTY_NOTICES.md`: the audit fails when they disagree. A
hash is the one of the file in the upstream npm tarball of that version, which
the audit fetches to check, never one taken on the copied file.

## Run

```
cargo run -- /path/to/dbt-project --port 4399 --no-open    # debug: serves web/ from disk
cargo build --release --locked                             # release: embeds web/
./scripts/build_windows.sh                                 # a Windows .exe cross-built here, and its SHA-256
```

Debug reads `web/` from disk, so edit and refresh. Release embeds it, so a
frontend fix does not exist in a release binary until it is rebuilt (see 0005).

## Rules

- **No new dependency** without a decision record saying why. The absence of a
  regex, YAML or HTTP crate is deliberate (0003).
- **No build step for the frontend.** What ships is what is in `web/` (0004).
- **Never run dbt.** The binary never talks to a warehouse either:
  `tools/sf_lineage.py` does, started by the server only once the user picks
  Snowflake as the column lineage tool, opens the query history or a
  relation's Snowsight menu, reads the last builds, or asks for the columns of
  the tables a YAML update is compared with, with Snowflake's
  features on for the project, under their own credentials (0002, 0016, 0031,
  0048, 0051, 0117, 0188). collin, which
  parses the compiled SQL and reaches nothing, is started only once Collin is
  picked, a column is clicked or Regenerate pressed, never at startup (0042),
  and from the command line only when `--column` or `--site` is asked with
  `--run-collin` (0099, 0182), `--column` typed or in the MCP tool's line (0110).
- **Never return or log a `.env` value**, beyond the three things allowed to
  leave: resolved locations, `DBT_TARGET` (0012, 0017), and a resolved
  `env_var()` in the hover card, which passes two guards first (0019). A site
  is published, so it is built from the manifest, the catalog, collin's column
  lineage cache and report beside them, the jobs `.dbt-edith/jobs.yml` names and git's
  `HEAD` and origin alone: no `.env`, no `env_var()` resolved, no profile (0177,
  0182, 0183).
- **Nothing outside the project is read or written**, except the dbt profile,
  found where dbt looks for it, through its own route (0017, 0049), and that
  route never sends its passwords, tokens or keys (0054). The clone route reads
  it too, and sends only the active target's name, database and schema (0058).
  `--site` writes one folder inside the project, and only one Edith marked or
  found empty, never anywhere else (0178), and reads, through the same gate, four
  things of the repository each job source it read is in: the top of its working
  tree, `HEAD`, origin and the folder's place in it. A repository that is an
  ancestor of the project is refused unless it is the project's own, and none at
  or above the home folder is read, for a job source or the project (0183).
  The job folders the user names are read as well, in the settings or in the
  project's own `.dbt-edith/jobs.yml`, which the command line and MCP read too
  and which is written on the person's click only (0115). Their `.yml` and
  `.yaml` files only, and only what was parsed from them leaves, never a
  `--vars` value (0063). To pick one, the sources form lists any folder, by the
  names of its folders and YAML files only (0070). Whether this binary was
  installed by cargo or built in a clone is told from which files exist beside
  it, never from inside them (0068), unless it is a release's own `.exe`, which
  CI built with a flag and which downloads its update (0123), and whether
  another was installed in its place from the time its own file was written
  (0095). A path the manifest records for a compiled file is held to the target
  directory, as a path the browser sends is to the project.
- **Treat this repository as public.** Fixtures and examples are invented, never
  taken from a real project (0014).
- **The browser is not trusted.** Every route sits behind the Host and Origin
  guard in `src/api.rs`, and no CORS header is ever added (0015). Every
  `/api/` and `/ws/` route also wants the key the launch printed, sent as a
  header and never as a cookie (0052, 0122).
- **Nothing in the project runs on its own.** Learn about a venv from its files,
  never by running it, and never run one git tracks (0053), nor a collin git
  tracks, beside the binary or on the PATH (0094), nor an install others can
  write to (0128). Git itself runs nothing a
  repository's own configuration names: its monitor is switched off on every
  call and its hooks on what runs without a click, and a key outside a list of
  data-only ones pauses git there (0121). A link the repository
  commits is held to the project, a `profiles.yml` included; one the user made
  outside it, a dotfiles one, is followed and kept (0094).
- **A pull request never bumps the version.** It adds its line under
  `## Unreleased`. Whoever merges a batch of pull requests groups them into
  versions: a large feature is a minor of its own, small fixes share a patch or
  take several when unrelated, an unrelated batch is its own release, a major
  only on the maintainer's word. The bump (`Cargo.toml`, the root entry of
  `Cargo.lock`, and in CHANGELOG.md a dated `## <version> - <merge day>` cut
  from `## Unreleased`, which stays above it, empty) rides on the last pull
  request of its group that adds a CHANGELOG line, never a `no changelog` one,
  added at its turn and never as a pull request of its own: CI refuses a version without its section, or the reverse. A batch ends
  with no line waiting under `## Unreleased`, and a fix needed at once may
  still bump alone. Merging the bump is the whole release: the release workflow
  tags that commit and publishes the section as its notes (0045, 0175). Between
  tags the build stamp tells builds apart; the version is what says a release
  happened.
- **Read the deferred list before starting a feature**, in
  [docs/state.md](docs/state.md). The work is usually already there, in the
  order it was chosen, with the trap that deferred it written down: that trap is
  the reason it is not built, and it has not gone away. When the feature ships,
  strike its entry from that list in the same change. It is the only list of
  what is missing, and the README points at it rather than repeating it, because
  two such lists drift apart and it is the stale one that gets believed.
- **Every change someone using the tool would notice adds a line to
  [CHANGELOG.md](CHANGELOG.md)**, under `## Unreleased`, in the same sentence
  form as a commit subject. CI refuses a pull request that touches `src/`,
  `web/` or `tools/` without one, unless it carries the `no changelog` label,
  which is how a refactor or a dependency bump opts out. That file is appended
  to and never rewritten, unlike `docs/state.md`.
- **What a feature does is written in its page under
  [docs/features/](docs/features/)**, changed in the same pull request as the
  feature. The README is not that place: it is what a developer reads before
  installing dbt-edith, a line per area, how to install and run it, the options
  and the common fixes, and it changes only when one of those does. Nor is
  either page a record of what went wrong on the way: a trap a change ran into
  goes in its commit body, or in a decision when it shapes the code. A change
  that alters what one of the pictures in the README or in a feature page shows
  retakes it with `scripts/take_shots.py`, copying only the names whose screen
  changed (0082, 0144).
- **Comments say why, not what.** The code already says what it does.
- **No em dash** in code, comments or documentation.

## Conventions

- **`web/app.js`** is one IIFE with a single state object `S`. Pure logic goes
  in named `function` declarations, because the test harnesses slice the file
  between two function names: renaming one breaks its harness (0013).
- **Rust tests** live beside the code in `#[cfg(test)]` modules.
- **Rust modules** are one concern each, with a header comment that states the
  concern and any invariant. `src/git.rs` is the example to follow.
- **API payloads** are `serde` structs in `src/api.rs`, skipping empty fields.
- **Branches** are `<kind>/<what-it-does>`, kebab-case: `feature/` for a new
  capability, `fix/` for a correction, `deps/` for a dependency bump, `docs/`
  for documentation alone, and `archive/<area>/` for history kept but never
  merged. The kind comes first because that is what the branch list gets read
  for. CI checks the four that open a pull request; a `dependabot/` branch is
  exempt, since Dependabot names its own.
- **Commit subjects** say what the commit does, as a sentence and not a label:
  "Fetch a column's Snowflake lineage on click, behind a switch". The body is
  where the why goes, and what was rejected, which no diff can show.
- **Pull request titles** are that same sentence, because a pull request is
  squashed into one commit and its title becomes that commit's subject. So:
  three words or more, capitalised, no full stop at the end, no branch name in
  it. "Feature/breadcrumb bar" is the shape to avoid, and the only one that
  ever reached `main`. The title is also what someone a release behind reads
  in Edith's menu, one line per pull request of each release that changed
  CHANGELOG.md, which is what reaches users (0079, 0176), so:
  - **50 characters at most**, which that line holds;
  - **one idea**, the one someone using it would notice; the rest goes in the
    CHANGELOG entry and the body, not after a comma;
  - **in their words**: what they see (the lineage, the Catalog, the terminal,
    the status bar), not the mechanism behind it;
  - **a verb first**, in the imperative: "Show the incremental strategy on the
    lineage", not "Incremental strategy on the lineage and its key in the
    Catalog".

## Where to read next

| If you are about to | Read |
| --- | --- |
| add a crate, or wonder why some parsing is hand-written | [0003](docs/decisions/0003-minimal-dependencies.md) |
| add a framework, a bundler, or upgrade CodeMirror | [0004](docs/decisions/0004-frontend-without-a-build-step.md) |
| touch a frontend change that seems to have no effect | [0005](docs/decisions/0005-embedded-in-release-disk-in-debug.md) |
| touch `src/git.rs` | [0007](docs/decisions/0007-git-through-the-cli.md), [0121](docs/decisions/0121-git-runs-nothing-a-repositorys-own-config-names.md) |
| change the Git tab's branch row, its rows or its commit button, or how a diff lays out, wraps or folds its lines | [0165](docs/decisions/0165-the-git-tab-says-how-far-it-is-from-origin-in-words-and-the-diff-wraps-its-lines.md), [0168](docs/decisions/0168-the-inline-diff-marks-words-and-both-layouts-read-a-final-newline-as-git-does.md), [0007](docs/decisions/0007-git-through-the-cli.md) |
| touch `src/envs.rs`, or evaluate Jinja | [0009](docs/decisions/0009-env-resolution-by-scanner.md) |
| change the location table or the environment selector | [0010](docs/decisions/0010-moved-compares-parsed-with-built.md) |
| persist anything, or add a write endpoint | [0011](docs/decisions/0011-settings-outside-the-project.md) |
| add a field to a payload, a log line or a route | [0012](docs/decisions/0012-secrets-and-boundaries.md), [0017](docs/decisions/0017-the-profile-is-reachable.md) |
| change which `profiles.yml` is opened, or when it can be, or how it is saved | [0049](docs/decisions/0049-the-profile-is-found-where-dbt-looks.md), [0094](docs/decisions/0094-what-a-repository-brings-is-held-to-it-what-you-bring-is-followed.md) |
| change what the profile route sends or accepts, or which keys are secret | [0054](docs/decisions/0054-the-profile-is-edited-without-its-secrets.md), [0090](docs/decisions/0090-a-credential-is-hidden-by-its-value-as-well-as-its-name.md) |
| change what a tab does when its file changes on disk, or what a save checks first | [0067](docs/decisions/0067-an-open-tab-follows-its-file-on-disk.md) |
| rename a function in `web/app.js`, or add a test | [0013](docs/decisions/0013-tests-without-a-toolchain.md) |
| add or change a linter rule, or bump a linter | [0173](docs/decisions/0173-the-linters-are-fetched-by-hash-and-aim-at-bugs.md), [0085](docs/decisions/0085-what-is-installed-is-what-was-audited.md) |
| add a route, change the port logic, add a CORS header, or change how the key is presented | [0015](docs/decisions/0015-the-browser-is-not-trusted.md), [0052](docs/decisions/0052-the-api-wants-the-key-this-launch-printed.md), [0122](docs/decisions/0122-the-key-travels-in-a-header-per-origin-never-in-a-cookie.md) |
| run a program found in the project, or ask a venv what it holds | [0053](docs/decisions/0053-a-project-is-read-before-anything-in-it-runs.md), [0094](docs/decisions/0094-what-a-repository-brings-is-held-to-it-what-you-bring-is-followed.md), [0121](docs/decisions/0121-git-runs-nothing-a-repositorys-own-config-names.md) |
| start a process from the server, or touch `src/sidecar.rs` | [0016](docs/decisions/0016-column-lineage-on-demand.md), [0031](docs/decisions/0031-column-lineage-is-picked-by-tool.md) |
| add a column lineage tool, or anything that only works on Snowflake | [0031](docs/decisions/0031-column-lineage-is-picked-by-tool.md) |
| show anything read from Snowflake besides lineage, link to Snowsight, or change when the script runs | [0048](docs/decisions/0048-the-query-history-is-read-live-and-never-kept.md), [0051](docs/decisions/0051-a-relation-opens-in-snowsight-by-its-name.md) |
| show when a model last ran per environment, change what the builds read selects or sends, or put a status on a lineage box | [0117](docs/decisions/0117-the-last-build-per-environment-is-read-from-dbt-artifacts.md), [0048](docs/decisions/0048-the-query-history-is-read-live-and-never-kept.md), [0113](docs/decisions/0113-the-card-resolves-a-location-per-env-file.md) |
| start collin, change when it runs or where it is looked for, or bundle a lineage producer | [0042](docs/decisions/0042-collin-runs-on-demand-beside-the-binary.md), [0099](docs/decisions/0099-a-column-may-run-collin-first-when-asked.md), [0094](docs/decisions/0094-what-a-repository-brings-is-held-to-it-what-you-bring-is-followed.md), [0043](docs/decisions/0043-collin-is-updated-by-the-command-that-installs-it.md), [0047](docs/decisions/0047-collin-numbers-restart-at-0-1-0.md), [0060](docs/decisions/0060-collin-versions-sit-side-by-side-and-one-is-picked.md), [0098](docs/decisions/0098-collin-is-wanted-at-0-8-0-and-a-version-installed-by-tag-is-never-called-older.md), [0109](docs/decisions/0109-collin-is-given-the-project-only-for-a-manifest-lying-in-it.md), [0128](docs/decisions/0128-a-collin-others-can-replace-is-not-run.md), [0186](docs/decisions/0186-collin-is-downloaded-on-windows-where-cargo-cannot-build-it.md) |
| change collin's report, its news on the Reports button, or what a run leaves of the report | [0059](docs/decisions/0059-collins-report-is-filed-here-from-the-lists-every-collin-writes.md), [0062](docs/decisions/0062-the-report-page-shows-collins-own-findings-when-it-writes-them.md) |
| show a warning dbt gives as it parses, or judge whether a key of `dbt_project.yml` applies to anything | [0103](docs/decisions/0103-a-config-path-is-unused-when-no-fqn-of-its-kind-begins-it.md), [0039](docs/decisions/0039-a-mapping-without-plus-is-a-folder.md) |
| add a report, or change what opens or closes the Reports panel, what it covers, or how a section lays out its lists | [0064](docs/decisions/0064-project-wide-reports-open-in-a-panel-over-the-editor-and-the-dock.md), [0070](docs/decisions/0070-a-source-is-picked-from-folders-the-server-lists.md), [0137](docs/decisions/0137-reports-open-over-the-whole-window.md) |
| add a panel, or move a view between the dock and a panel | [0091](docs/decisions/0091-what-speaks-of-the-whole-project-opens-in-a-panel.md), [0140](docs/decisions/0140-the-top-bar-switches-between-spaces.md) |
| add a space, change what a top bar tab or the settings button does, what Escape does in a space, what the Lineage space opens on, or how the top bar folds when short | [0140](docs/decisions/0140-the-top-bar-switches-between-spaces.md), [0166](docs/decisions/0166-the-shell-is-laid-out-as-the-boards-draw-it.md), [0091](docs/decisions/0091-what-speaks-of-the-whole-project-opens-in-a-panel.md), [0101](docs/decisions/0101-custom-selection-opens-over-the-whole-window.md), [0137](docs/decisions/0137-reports-open-over-the-whole-window.md) |
| add a setting, or change what the settings button or a status bar pill opens | [0100](docs/decisions/0100-the-settings-open-in-a-panel-of-their-own.md), [0142](docs/decisions/0142-the-status-bars-env-pill-opens-the-environment-menu.md), [0166](docs/decisions/0166-the-shell-is-laid-out-as-the-boards-draw-it.md), [0091](docs/decisions/0091-what-speaks-of-the-whole-project-opens-in-a-panel.md) |
| lay out a section of the settings, add a row to one, or change what its rail says | [0163](docs/decisions/0163-the-settings-are-one-column-of-rows.md), [0100](docs/decisions/0100-the-settings-open-in-a-panel-of-their-own.md) |
| hide the Reports button, or change what it says with no report | [0075](docs/decisions/0075-the-reports-button-stays-in-view-dimmed-while-it-has-nothing.md), [0166](docs/decisions/0166-the-shell-is-laid-out-as-the-boards-draw-it.md) |
| change what the top bar or the status bar holds and in which order, what the status bar says on its left, or what the dock's tabs keep when their row is full | [0166](docs/decisions/0166-the-shell-is-laid-out-as-the-boards-draw-it.md), [0140](docs/decisions/0140-the-top-bar-switches-between-spaces.md), [0142](docs/decisions/0142-the-status-bars-env-pill-opens-the-environment-menu.md) |
| change where a hover card opens, or what bounds it | [0167](docs/decisions/0167-a-hover-card-from-the-editor-stays-in-the-editor.md) |
| give a report news on the Reports button, or change what its chips say | [0066](docs/decisions/0066-each-report-s-news-is-a-short-chip-on-the-reports-button.md), [0126](docs/decisions/0126-job-order-is-a-quiet-section-of-reports.md) |
| read `run_results.json`, or change what the Last run section says or sends | [0065](docs/decisions/0065-the-last-run-is-read-from-run-results-as-dbt-left-it.md), [0012](docs/decisions/0012-secrets-and-boundaries.md) |
| change what a collin run keeps under `target/collin/`, or the comparison of two versions | [0061](docs/decisions/0061-each-collin-version-keeps-its-last-run-to-compare.md) |
| read a `.yml` file from the server, or reach for a YAML parser | [0018](docs/decisions/0018-project-vars-by-scanner.md), [0076](docs/decisions/0076-an-incremental-strategy-is-read-from-the-macros-dbt-runs.md), [0103](docs/decisions/0103-a-config-path-is-unused-when-no-fqn-of-its-kind-begins-it.md) |
| read the orchestrator's jobs, change what leaves them, or resolve a job's dbt command | [0063](docs/decisions/0063-jobs-are-read-from-folders-you-name.md) |
| change where the job sources are kept, what `.dbt-edith/jobs.yml` holds or who writes it, or what the command line and MCP read of the jobs | [0115](docs/decisions/0115-job-sources-may-live-in-the-project.md), [0124](docs/decisions/0124-a-jobs-answer-carries-its-order-as-the-files-write-it.md), [0131](docs/decisions/0131-job-coverage-is-answered-on-the-command-line.md), [0063](docs/decisions/0063-jobs-are-read-from-folders-you-name.md) |
| change how a job's schedule is worded in the Jobs tab, the Reports, Builds by job or a Catalog chip, what marks a job that runs on its own, or what its header and its tab-row buttons say | [0159](docs/decisions/0159-a-jobs-start-is-said-in-words-and-a-clock-marks-the-ones-that-run-alone.md), [0077](docs/decisions/0077-a-start-no-file-says-is-neither-scheduled-nor-unscheduled.md), [0119](docs/decisions/0119-a-jobs-builds-are-judged-against-its-own-clock-in-its-sources-zone.md), [0169](docs/decisions/0169-reports-and-builds-by-job-say-a-start-as-the-card-does.md) |
| change which jobs count as scheduled, or what the job coverage calls unscheduled | [0077](docs/decisions/0077-a-start-no-file-says-is-neither-scheduled-nor-unscheduled.md), [0066](docs/decisions/0066-each-report-s-news-is-a-short-chip-on-the-reports-button.md) |
| judge a job's builds, read a cron or a time zone, or give a job source a key | [0119](docs/decisions/0119-a-jobs-builds-are-judged-against-its-own-clock-in-its-sources-zone.md), [0117](docs/decisions/0117-the-last-build-per-environment-is-read-from-dbt-artifacts.md), [0063](docs/decisions/0063-jobs-are-read-from-folders-you-name.md), [0115](docs/decisions/0115-job-sources-may-live-in-the-project.md) |
| change what `--job-order` lists, what it counts as ordered, or which jobs it looks at | [0125](docs/decisions/0125-the-jobs-are-checked-for-the-dependencies-they-do-not-order.md), [0126](docs/decisions/0126-job-order-is-a-quiet-section-of-reports.md), [0077](docs/decisions/0077-a-start-no-file-says-is-neither-scheduled-nor-unscheduled.md), [0063](docs/decisions/0063-jobs-are-read-from-folders-you-name.md) |
| list a folder outside the project, or change what the sources form's picker shows or writes | [0070](docs/decisions/0070-a-source-is-picked-from-folders-the-server-lists.md) |
| link anything in `dbt_project.yml`, or read `model-paths` | [0036](docs/decisions/0036-a-config-key-links-to-its-folder.md), [0039](docs/decisions/0039-a-mapping-without-plus-is-a-folder.md) |
| show where a node's config comes from, or derive an fqn from a path | [0038](docs/decisions/0038-a-file-lists-the-keys-that-reach-it.md), [0156](docs/decisions/0156-the-keys-reaching-a-file-are-shown-as-written-and-struck-where-dbt-replaces-them.md) |
| return any value derived from a `.env` file | [0019](docs/decisions/0019-a-resolved-value-may-be-shown.md), [0090](docs/decisions/0090-a-credential-is-hidden-by-its-value-as-well-as-its-name.md) |
| make the server read files it was not asked for by name | [0020](docs/decisions/0020-search-never-opens-an-env-file.md) |
| change how the Search tab groups its lines, what a click on a file's header or a line does, or how a long line is cut | [0155](docs/decisions/0155-the-search-tab-groups-its-lines-by-file-and-keeps-the-match-in-sight.md) |
| show the structure inside a file, or parse SQL for it | [0022](docs/decisions/0022-the-outline-is-scanned-in-the-browser.md) |
| read a `.sql` file to work out anything at all | [0002](docs/decisions/0002-lineage-from-the-manifest.md), [0023](docs/decisions/0023-column-lineage-may-be-parsed.md) |
| resolve a dbt selector, or add a selector method | [0024](docs/decisions/0024-selectors-resolved-from-the-manifest.md) |
| change what the freshness badge claims, what its card's button runs, or compare the manifest with a commit | [0025](docs/decisions/0025-freshness-is-mtimes-not-commits.md), [0157](docs/decisions/0157-the-manifests-card-holds-the-parse.md) |
| export the graph, change what an exported file carries, or its menu | [0026](docs/decisions/0026-the-lineage-exports-as-one-html-file.md), [0153](docs/decisions/0153-the-lineage-exports-from-one-menu-that-names-each-output.md) |
| move a box on the lineage canvas, or read `n.depth` | [0027](docs/decisions/0027-the-canvas-lays-out-from-the-edges.md) |
| change the depth control, what its menus list or what its copy writes | [0158](docs/decisions/0158-the-depth-is-written-as-dbt-writes-a-selector.md) |
| change where the canvas draws a test, or what `attached` means | [0034](docs/decisions/0034-a-test-hangs-under-its-model.md) |
| change how many tests show under a model, or what a capped canvas keeps | [0035](docs/decisions/0035-tests-fold-past-five.md), [0087](docs/decisions/0087-a-capped-selection-draws-what-is-nearest-its-start.md) |
| change how many nodes a selection draws, or where a capped one starts | [0087](docs/decisions/0087-a-capped-selection-draws-what-is-nearest-its-start.md) |
| change where a selection is drawn, or what a click on a box does in its panel | [0092](docs/decisions/0092-custom-selection-opens-in-a-panel.md), [0140](docs/decisions/0140-the-top-bar-switches-between-spaces.md) |
| change the Lineage space's bar, By folder's levels, the look of a model's box, a test's slip or the +N pill, the card's narrow layout, or how the canvas counts its tests | [0160](docs/decisions/0160-the-lineage-space-has-one-bar-and-the-levels-sit-beside-their-toggle.md), [0080](docs/decisions/0080-a-band-may-be-cut-by-its-sub-folders.md), [0034](docs/decisions/0034-a-test-hangs-under-its-model.md), [0040](docs/decisions/0040-tests-hang-grouped-by-generic.md) |
| change where a column box says its role, its size, the role colours used as text, how a lit column edge is coloured, or the shape a role has in the legend and the menus | [0162](docs/decisions/0162-a-columns-role-is-a-tag-inside-its-box.md), [0148](docs/decisions/0148-a-meaning-has-one-shape-and-no-marker-is-a-round-dot.md), [0160](docs/decisions/0160-the-lineage-space-has-one-bar-and-the-levels-sit-beside-their-toggle.md) |
| group, label or colour the tests under a model, or add a field a test carries in a payload | [0040](docs/decisions/0040-tests-hang-grouped-by-generic.md) |
| change where opening a data test or a column lands, or find a line in a properties file | [0041](docs/decisions/0041-a-test-opens-at-its-line.md), [0187](docs/decisions/0187-a-column-opens-at-its-line-in-its-properties-file.md) |
| handle a key inside the terminal, or change what Ctrl + C does there | [0044](docs/decisions/0044-the-terminal-copies-like-windows-terminal.md), [0073](docs/decisions/0073-the-terminal-sends-the-line-keys-the-shell-reads-everywhere.md) |
| make the terminal type anything on its own, or change the environment its shell starts with | [0050](docs/decisions/0050-the-terminal-activates-the-venv-it-was-handed.md), [0069](docs/decisions/0069-the-status-bar-names-the-venv-the-terminal-reports.md) |
| make a button type a command in the terminal, or press Enter there | [0071](docs/decisions/0071-a-click-types-a-dbt-command-and-leaves-enter-to-you.md), [0161](docs/decisions/0161-the-terminal-takes-the-themes-colours-and-marks-what-is-typed-for-you.md), [0130](docs/decisions/0130-a-path-that-reads-the-current-folder-is-warned-of-not-typed-around.md), [0025](docs/decisions/0025-freshness-is-mtimes-not-commits.md), [0157](docs/decisions/0157-the-manifests-card-holds-the-parse.md) |
| change the terminal's colours, the Terminal tab's tools in the dock's row, or the chip that marks a typed command | [0161](docs/decisions/0161-the-terminal-takes-the-themes-colours-and-marks-what-is-typed-for-you.md), [0150](docs/decisions/0150-a-theme-is-a-set-of-variables-on-the-page-and-halloween-is-one.md) |
| change what the status bar says about the venv, or what a click on it types | [0069](docs/decisions/0069-the-status-bar-names-the-venv-the-terminal-reports.md), [0072](docs/decisions/0072-a-click-on-an-inactive-venv-types-its-activate-line.md), [0100](docs/decisions/0100-the-settings-open-in-a-panel-of-their-own.md), [0053](docs/decisions/0053-a-project-is-read-before-anything-in-it-runs.md) |
| change the folder bands, how deep they go, or the order the folders go in | [0029](docs/decisions/0029-the-canvas-may-be-drawn-by-folder.md), [0080](docs/decisions/0080-a-band-may-be-cut-by-its-sub-folders.md), [0160](docs/decisions/0160-the-lineage-space-has-one-bar-and-the-levels-sit-beside-their-toggle.md) |
| link something to a macro, or change which one a call reaches | [0028](docs/decisions/0028-a-macro-call-resolves-the-way-dbt-resolves-it.md) |
| change what Update YAML writes into a properties file, decide a type to write, edit a `.yml` file from the page, or change what a folder's Update in Reports leaves out or its dialog shows | [0188](docs/decisions/0188-a-schema-yaml-is-brought-in-line-with-the-warehouse-by-a-patch-you-review.md), [0003](docs/decisions/0003-minimal-dependencies.md), [0025](docs/decisions/0025-freshness-is-mtimes-not-commits.md) |
| change what `Cmd/Ctrl + K` lists, how it ranks a macro, or where opening one lands | [0084](docs/decisions/0084-a-macro-is-searched-by-its-name-and-opens-on-its-line.md), [0154](docs/decisions/0154-the-palette-groups-its-answers-five-rows-a-group.md), [0184](docs/decisions/0184-columns-are-searched-from-the-palette-behind-a-chip-with-collin.md), [0185](docs/decisions/0185-the-greyed-columns-chip-offers-collin.md) |
| say who calls a macro, or that nothing does, or read `depends_on.macros` | [0105](docs/decisions/0105-a-macro-is-counted-by-the-nodes-reaching-it-and-never-called-unused.md) |
| add a rule to the Checks section of Reports, or read a source's `freshness` | [0127](docs/decisions/0127-a-key-is-a-column-list-from-unique-key-or-a-uniqueness-test.md), [0116](docs/decisions/0116-the-tools-own-checks-are-listed-apart-from-dbts-warnings.md), [0103](docs/decisions/0103-a-config-path-is-unused-when-no-fqn-of-its-kind-begins-it.md) |
| show what an incremental model does on a run, follow `adapter.dispatch`, or keep a macro's body | [0076](docs/decisions/0076-an-incremental-strategy-is-read-from-the-macros-dbt-runs.md) |
| change which columns the Catalog tags `KEY`, what makes a key tag dashed, or the three key rules of Checks | [0127](docs/decisions/0127-a-key-is-a-column-list-from-unique-key-or-a-uniqueness-test.md), [0076](docs/decisions/0076-an-incremental-strategy-is-read-from-the-macros-dbt-runs.md), [0116](docs/decisions/0116-the-tools-own-checks-are-listed-apart-from-dbts-warnings.md) |
| hide part of a column graph by role, or make the column walk skip an edge | [0083](docs/decisions/0083-a-role-stops-the-column-walk-downstream-on-the-server.md) |
| change what a column box's badge says, or read a field of collin's cache other than its edges | [0096](docs/decisions/0096-a-column-a-literal-sets-is-generated-not-raw.md), [0162](docs/decisions/0162-a-columns-role-is-a-tag-inside-its-box.md), [0097](docs/decisions/0097-an-indirect-edge-is-hidden-by-default-drawn-dashed-when-shown.md), [0138](docs/decisions/0138-the-rules-and-expressions-collin-writes-are-read-as-text.md), [0145](docs/decisions/0145-a-column-collin-traced-in-part-is-marked-on-the-canvas.md) |
| change what `--rules` or `--casts` print, what the compact `--column` line carries in `from` or after `tests`, or what `--describe` reads from collin's cache | [0138](docs/decisions/0138-the-rules-and-expressions-collin-writes-are-read-as-text.md), [0141](docs/decisions/0141-a-column-collin-traced-in-part-says-so-in-from.md), [0088](docs/decisions/0088-a-column-is-answered-on-the-command-line-from-the-cache-already-written.md), [0102](docs/decisions/0102-a-node-and-the-project-are-described-on-the-command-line.md) |
| change how an edge of a role is drawn or walked, what the legend groups, what the indirect button hides, or how many boxes a column's canvas draws | [0097](docs/decisions/0097-an-indirect-edge-is-hidden-by-default-drawn-dashed-when-shown.md), [0118](docs/decisions/0118-an-indirect-edge-ends-on-its-models-box-and-names-its-clause.md), [0162](docs/decisions/0162-a-columns-role-is-a-tag-inside-its-box.md) |
| change what the stop at menu or a column's Lineage cell counts | [0089](docs/decisions/0089-a-column-count-says-what-it-counts.md), [0083](docs/decisions/0083-a-role-stops-the-column-walk-downstream-on-the-server.md) |
| add a keyboard shortcut, or change what Cmd/Ctrl + F does | [0030](docs/decisions/0030-find-is-the-apps-own.md), [0037](docs/decisions/0037-option-alone-cannot-carry-a-shortcut.md) |
| change what find on the lineage matches, the order it steps in, or where it moves the view | [0081](docs/decisions/0081-find-on-the-lineage-centres-the-box-it-finds.md), [0035](docs/decisions/0035-tests-fold-past-five.md) |
| resolve a named selector, or change which tests a criterion brings along | [0032](docs/decisions/0032-named-selectors-from-the-manifest.md) |
| change what a node is named, or what a versioned model's bare name reaches | [0104](docs/decisions/0104-a-versioned-model-is-named-by-its-version.md), [0024](docs/decisions/0024-selectors-resolved-from-the-manifest.md) |
| change how a selection or the lineage resolves, or touch the Jaffle Shop or Shopify fixture | [0033](docs/decisions/0033-selections-are-checked-against-dbt.md), [0056](docs/decisions/0056-selections-and-the-lineage-are-checked-on-shopify-too.md) |
| iterate a HashMap into anything a route returns, or change the order nodes are numbered in | [0055](docs/decisions/0055-the-same-manifest-answers-the-same-on-every-start.md) |
| change what `--select` prints or exits with, or add a flag that answers without serving | [0057](docs/decisions/0057-a-selection-is-answered-on-the-command-line.md) |
| change what `--column` reads, or let the command line write lineage | [0088](docs/decisions/0088-a-column-is-answered-on-the-command-line-from-the-cache-already-written.md), [0099](docs/decisions/0099-a-column-may-run-collin-first-when-asked.md) |
| answer over MCP, change the `edith` tool, what its line accepts, or what `--mcp` reads and writes, or how long an answer may be | [0110](docs/decisions/0110-an-agent-may-ask-over-mcp-through-one-tool.md), [0135](docs/decisions/0135-an-answer-over-mcp-is-cut-before-the-client-saves-it-to-a-file.md), [0057](docs/decisions/0057-a-selection-is-answered-on-the-command-line.md), [0099](docs/decisions/0099-a-column-may-run-collin-first-when-asked.md) |
| add a key to `--count-by`, or let another mode count instead of list | [0112](docs/decisions/0112-a-selection-may-be-counted-instead-of-listed.md), [0057](docs/decisions/0057-a-selection-is-answered-on-the-command-line.md) |
| change what `--describe` or `--overview` prints, what `--output compact` leaves out, or let the command line read a file of the project | [0102](docs/decisions/0102-a-node-and-the-project-are-described-on-the-command-line.md), [0132](docs/decisions/0132-the-compiled-sql-of-a-node-is-read-from-its-file-under-the-target.md) |
| name a macro to `--describe`, change the order a macro name is looked for in, or what a macro's card says | [0133](docs/decisions/0133-a-macro-is-described-when-no-node-has-the-name.md) |
| change what `--against` prints, what makes two source columns or source tables the same, how the other project's column is searched for, the order of its rules, or offer the comparison over MCP | [0146](docs/decisions/0146-a-column-is-compared-with-another-project-by-its-source-columns.md), [0189](docs/decisions/0189-an-against-card-folds-change-tables-on-request-and-ranks-the-rules-that-decide-the-value.md), [0138](docs/decisions/0138-the-rules-and-expressions-collin-writes-are-read-as-text.md), [0141](docs/decisions/0141-a-column-collin-traced-in-part-says-so-in-from.md), [0110](docs/decisions/0110-an-agent-may-ask-over-mcp-through-one-tool.md) |
| change what `--columns` prints, or what loads the catalog for a selection | [0134](docs/decisions/0134-columns-are-printed-alone-by-one-flag-for-a-card-and-a-selection.md), [0102](docs/decisions/0102-a-node-and-the-project-are-described-on-the-command-line.md) |
| print a location derived from a `.env` file on the command line or over MCP, or change the card's per-file lines | [0113](docs/decisions/0113-the-card-resolves-a-location-per-env-file.md), [0012](docs/decisions/0012-secrets-and-boundaries.md), [0090](docs/decisions/0090-a-credential-is-hidden-by-its-value-as-well-as-its-name.md) |
| change the agent skill or its MCP variant, what `--skill` prints, or let the binary write anything for an agent client | [0114](docs/decisions/0114-a-skill-is-shipped-and-printed-never-installed.md), [0136](docs/decisions/0136-a-client-that-defers-tools-gets-its-own-printed-skill.md), [0110](docs/decisions/0110-an-agent-may-ask-over-mcp-through-one-tool.md) |
| write SQL for the user to run, change what a clone copies or where it lands, or read anything else out of the profile | [0058](docs/decisions/0058-a-model-is-cloned-into-your-schema-by-statements-you-run.md) |
| change what the Compiled or Run tab shows for an environment, what `/api/compiled` carries, or what the page says the SQL may differ in | [0139](docs/decisions/0139-compiled-sql-is-shown-per-environment-by-swapping-its-relations.md), [0143](docs/decisions/0143-a-sandbox-manifests-relations-are-swapped-where-the-file-places-them.md), [0147](docs/decisions/0147-the-compiled-and-run-tabs-offer-every-environment.md), [0164](docs/decisions/0164-the-compiled-tab-says-when-and-where-on-one-line-and-the-environment-is-picked-beside-it.md), [0113](docs/decisions/0113-the-card-resolves-a-location-per-env-file.md), [0058](docs/decisions/0058-a-model-is-cloned-into-your-schema-by-statements-you-run.md) |
| silence a Clippy lint, add an `#[allow]`, or pin a Rust toolchain | [0171](docs/decisions/0171-clippy-runs-on-stable-with-every-lint-an-error.md) |
| format a language other than Rust, change `rustfmt.toml`, or resolve a conflict in formatted Rust | [0172](docs/decisions/0172-only-the-rust-code-is-formatted-by-rustfmt-with-a-packed-config.md) |
| set this up for someone, rather than change it | [README, Getting started](README.md#getting-started) |
| get, build or install the Windows `.exe`, or touch `scripts/build_windows.sh` | [docs/windows.md](docs/windows.md) |
| change what the `.exe`'s properties say, or what a Windows build does without `windres` | [0093](docs/decisions/0093-the-exe-names-its-publisher-when-windres-is-there.md) |
| change what a feature does, or check what it does now | its page in [docs/features/](docs/features/) |
| add a picture to the README or to a feature page, or retake one | [0082](docs/decisions/0082-the-readmes-pictures-are-committed-and-retaken-by-a-script.md), [0144](docs/decisions/0144-the-pictures-also-illustrate-the-feature-pages-and-are-retaken-by-name.md) |
| pick up the next piece of work | [docs/state.md](docs/state.md) |
| find out when something shipped, or in which version | [CHANGELOG.md](CHANGELOG.md) |
| release a version, change how one is tagged and published, or choose which pull request bumps it | [0045](docs/decisions/0045-merging-a-version-bump-releases-it.md), [0175](docs/decisions/0175-a-version-gathers-a-group-of-pull-requests.md) |
| change what `--site` reads or writes, where it writes, what the page it writes may do, or how the browser answers what the server does, or where its SQL and the links to files come from, or whether it starts collin and how it carries column lineage, or how it carries the jobs and links their files | [0177](docs/decisions/0177-a-static-site-is-written-from-dbts-artifacts.md), [0178](docs/decisions/0178-the-site-is-written-inside-the-project-into-a-marked-folder.md), [0180](docs/decisions/0180-the-sites-sql-is-the-manifests.md), [0182](docs/decisions/0182-the-site-carries-collins-column-lineage.md), [0183](docs/decisions/0183-the-site-carries-the-jobs-and-reads-git-where-a-job-source-lives.md), [0026](docs/decisions/0026-the-lineage-exports-as-one-html-file.md), [0121](docs/decisions/0121-git-runs-nothing-a-repositorys-own-config-names.md) |
| make dbt-edith reach the network on its own, or change the update offer | [0068](docs/decisions/0068-a-newer-dbt-edith-is-looked-for-once-a-day-through-git.md) |
| change the colour or the look of what says a newer release is out: Edith's badge, the status bar's pill, the update button | [0181](docs/decisions/0181-a-newer-release-keeps-its-colour-in-every-theme.md), [0148](docs/decisions/0148-a-meaning-has-one-shape-and-no-marker-is-a-round-dot.md), [0150](docs/decisions/0150-a-theme-is-a-set-of-variables-on-the-page-and-halloween-is-one.md) |
| change when a newer release is looked for, or what Edith's menu shows | [0079](docs/decisions/0079-an-update-is-looked-for-hourly-through-the-paris-night-and-on-demand.md), [0068](docs/decisions/0068-a-newer-dbt-edith-is-looked-for-once-a-day-through-git.md) |
| change what the update types, or what the menu offers once it has run | [0095](docs/decisions/0095-the-update-says-when-it-is-installed-and-brings-its-tags.md), [0111](docs/decisions/0111-the-update-ends-on-a-line-and-a-card-and-a-failed-build-is-a-failure.md), [0120](docs/decisions/0120-the-update-empties-the-clones-target-once-installed.md), [0129](docs/decisions/0129-the-update-brings-the-clone-up-to-the-tag-it-announced.md) |
| change what a release carries, how the Windows `.exe` is built, what is checked before it is published, or what the update types for a binary that came from a release | [0123](docs/decisions/0123-the-windows-exe-is-built-by-ci-and-the-update-downloads-it.md), [0152](docs/decisions/0152-a-release-is-checked-on-virustotal-before-it-is-published.md), [0174](docs/decisions/0174-a-release-shows-its-virustotal-result.md), [0179](docs/decisions/0179-the-virustotal-badge-reads-the-json-s-message.md), [0093](docs/decisions/0093-the-exe-names-its-publisher-when-windres-is-there.md), [0111](docs/decisions/0111-the-update-ends-on-a-line-and-a-card-and-a-failed-build-is-a-failure.md) |
| open a menu under the pointer, or change what closes or holds one | [0086](docs/decisions/0086-edith-s-menu-opens-under-the-pointer.md) |
| add or change a theme, its button or its menu, what `look.json` holds, what of it the page is served with, which theme an export is drawn in, or the Halloween theme | [0150](docs/decisions/0150-a-theme-is-a-set-of-variables-on-the-page-and-halloween-is-one.md), [0170](docs/decisions/0170-the-page-is-served-in-the-theme-kept.md), [0106](docs/decisions/0106-the-halloween-look-is-kept-per-machine-and-never-exported.md), [docs/features/look.md](docs/features/look.md) |
| change what the Halloween theme draws on a lineage box, how many boxes, or what an export measures | [0107](docs/decisions/0107-the-box-art-is-drawn-under-a-count-and-never-exported.md), [0106](docs/decisions/0106-the-halloween-look-is-kept-per-machine-and-never-exported.md), [docs/features/look.md](docs/features/look.md) |
| change the dewdrops on the edges under the Halloween theme, or the web on the selected box | [0108](docs/decisions/0108-the-silk-has-dewdrops-and-the-selected-box-grows-a-web.md), [0107](docs/decisions/0107-the-box-art-is-drawn-under-a-count-and-never-exported.md) |
| add a step to the guided tour, or change when it is offered or what it touches | [0074](docs/decisions/0074-the-tour-is-offered-once-per-machine-and-runs-nothing.md), [0078](docs/decisions/0078-the-tour-is-offered-once-there-is-a-model-to-show.md) |
| change the license or the copyright line, or bundle code under another license | [0046](docs/decisions/0046-free-to-use-not-to-resell.md) |
| add a marker for a kind, a state, an environment or a tool | [0148](docs/decisions/0148-a-meaning-has-one-shape-and-no-marker-is-a-round-dot.md) |
| load a library by name on Windows, or change which `snowflake-connector-python` the Snowflake script accepts | [0149](docs/decisions/0149-libraries-and-the-connector-come-from-where-they-were-fixed.md) |
| add a file type to the tree, colour or reshape a file's icon, or show git's status on a row | [0151](docs/decisions/0151-a-files-icon-is-coloured-only-by-what-the-manifest-builds-it-as.md), [0148](docs/decisions/0148-a-meaning-has-one-shape-and-no-marker-is-a-round-dot.md) |

Every decision, with what was rejected each time, is indexed in
[docs/decisions/](docs/decisions/). [docs/features/](docs/features/) says what
each part of the tool does, in full, and the [README](README.md) what a
developer needs to install and run it. Rationale lives in the decisions, never
in both.

## Layout

```
src/main.rs           the command line, startup, and what it prints
src/manifest.rs       manifest.json -> raw structs (only the fields the UI needs)
src/graph.rs          compact node vector, adjacency, search, lineage BFS, selection layering
src/api.rs            HTTP + WebSocket handlers
src/collin.rs         the column lineage cache, merged like catalog.json
src/collin_run.rs     collin, found beside the binary or on PATH and run only on request
src/collin_report.rs  collin's report read whole, filed by kind for the report page
src/collin_compare.rs what two collin versions read in one project, side by side
src/run_results.rs    the last dbt command's results, read from run_results.json as dbt left it
src/select.rs         dbt selector expressions, parsed and resolved against the graph
src/selectors.rs      the named selectors of selectors.yml, as the manifest recorded them
src/ls.rs             --select and --selector: one selection printed, and no server
src/against.rs        --against: a column set beside the same figure in another project, by the source columns they share, printed, and no server
src/describe.rs       --describe and --overview: a node's or macro's card and the project's shape printed, and no server
src/job.rs            --job: one DAG or dbt Cloud job printed step by step, with the nodes each runs and the order its files declare, and no server
src/job_order.rs      --job-order: the dbt dependencies between jobs' steps that no job file orders, printed, and no server
src/job_coverage.rs   --job-coverage: the models no scheduled job runs and the steps that select nothing, printed, and no server
src/site.rs           --site: a static documentation site written from the manifest, the catalog, the column lineage cache and the jobs, into a folder of its own inside the project, and no server
src/mcp.rs            --mcp: the stdio JSON-RPC loop and its one tool, over the same answers
src/mcp_line.rs       the tool's command line: split, parsed by clap, accepted by an allow-list of flags
src/mcp_graphs.rs     the manifest and the base graph the server keeps, reloaded when their files change
src/skill.rs          --skill [mcp]: the agent skill of docs/agent-skill/ (or its MCP variant) printed for this version, and held to the flags this binary accepts
src/jobs.rs           the orchestrator's jobs, read from the folders named (in the settings or `.dbt-edith/jobs.yml`), and the nodes each step acts on
src/command.rs        a dbt command line, read into what it runs and what it selects
src/yaml.rs           a subset of YAML, anchors and merges included, read into a tree
src/yaml_sync.rs      what a model's YAML would change to say what its table says: the columns it lacks or declares in excess, the types to write, and whether the catalog is behind the run, never a file written
src/clone.rs          which nodes a clone into your schema copies: the model, its direct parents, through ephemerals
src/sidecar.rs        the Snowflake script: started once Snowflake is picked, or the history, the last builds or the columns of tables read, one request at a time
src/compiled.rs       the compiled/ and run/ SQL under target/, and how fresh each is
src/macros.rs         macros from the manifest, and which one a call in the editor reaches
src/macro_use.rs      which nodes reach each macro, through the macros calling it, and why one no node reaches may still run
src/env_reads.rs      what a node's SQL or a macro it reaches reads from the environment, kept as findings at load, never a body
src/incremental.rs    which incremental strategy dbt runs for a model, read from those macros
src/freshness.rs      whether manifest.json still matches the files dbt would parse
src/envs.rs           .env parsing and location resolution per environment
src/project.rs        the vars: and dispatch: blocks of dbt_project.yml, read by hand
src/unused_paths.rs   the config paths of dbt_project.yml no fqn of the manifest begins, as dbt warns of them
src/checks.rs         the tool's own checks: sources without freshness, models with no test or description, sources no node reads, keys with a nullable column, unique keys no test checks, models with no key test
src/keys.rs           the keys a node declares: a unique_key, a unique test or a combination test, one entry per column list, and the columns no not_null covers
src/profiles.rs       where dbt looks for profiles.yml, the one file outside the project opened, and its active target
src/redact.rs         the profile's secrets, replaced before it is sent and put back when it is saved
src/git.rs            working tree status and the git commands the UI can run
src/update.rs         whether a newer release is out, asked through git hourly through the Paris night or on demand, and the command that installs it, or downloads the release's `.exe`
src/tour.rs           the guided tour's model, and whether it was offered on this machine
src/look.rs           the theme's choices (theme, follow the system, apparitions, box style), kept per machine in look.json
src/settings.rs       per-project settings, kept outside the project
src/venv.rs           which Python environment is in play
src/files.rs          filesystem access, confined to the project root
src/pty.rs            one PTY per terminal connection
src/program.rs        a program started by its name, found on the PATH and never beside the binary
build.rs              stamps the binary with git describe, so two builds of one release can be told apart, and names its publisher in a Windows .exe
web/                  UI: no framework, CodeMirror 5 and xterm.js are vendored
web/app.js            the shell, including the document outline behind the breadcrumbs and the exported page
web/lineage.js        layered graph layout and SVG renderer, model, column and selection modes, and the snapshot an export is made of
web/site.js           the static site's server: /api/lineage, /api/node, /api/search, the column lineage and the jobs answered in the browser from the data --site wrote, held to Rust's answers by a golden fixture
web/vendor/           CodeMirror, xterm, the merge addon and diff-match-patch
tools/                sf_lineage.py, the only piece that talks to a warehouse
```
