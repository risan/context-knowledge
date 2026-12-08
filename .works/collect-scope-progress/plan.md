# Collect scope by repo owner, and collect progress — plan

Status: ready
Contract: brief.md
Scout: scout-context-knowledge.md
Review: converged — 2 rounds (Codex sol, high; accepted 1 Major, 2 Minor; no push-backs)

## Approach
Two client-side changes to `ck collect`, built scope first, then progress.
Scope: `src/repo.rs` gains the owner-pattern grammar (a normalised prefix plus a
whole-segment prefix match), `src/config.rs` classifies `[collect]` entries into
paths, exact identities and owner patterns (mirroring today's path-vs-identity
split at `src/config.rs:266-277`), and `ScopeRules::decide`
(`src/collect/scope.rs:100-159`) checks the new lists next to `exclude_repos`
and next to the chain-root include check. The lazy include walk moves into a
small `IncludeWalk` so it never starts without path roots and a unit test can
count its invocations. Progress: a new `src/collect/progress.rs` owns one
throttled stderr line; `collect_commands::collect` enables it only when stderr
is a terminal and hands it to `collect::run`, which renders the scanning, walk
and uploading phases and clears the line before returning. Stdout, the summary
counters and every non-terminal byte stay as today.

## Decisions
- D1 — Owner patterns are stored as normalised prefixes (`include_owners`,
  `exclude_owners: Vec<String>`) and matched by `repo::matches_owner(identity,
  prefix)` = `identity.starts_with(prefix)` and the next byte is `/` — R1 is a
  prefix grammar and identities are canonical (no empty segments, no trailing
  `/`); rejected: a glob or the `regex` crate, which invites `*` in positions R1
  rejects.
- D2 — Extract the shared body of `canonical_identity` (`src/repo.rs:3-42`:
  validation, host lowercasing, empty-segment dropping, case folding for the
  three hosts) into a private `split_canonical(text) -> Option<(String,
  String)>`; `canonical_identity` then strips `.git` and rejects an empty path
  as today, `owner_prefix` does not strip `.git` — one normaliser, R1's
  "normalised like a repo identity" holds by construction; rejected: calling
  `canonical_identity` on `prefix + "/x"` and cutting the sentinel.
- D3 — One classifier for both keys, today's exclude test
  (`entry == "~" || entry.starts_with("~/") || entry.starts_with('/')`) as
  `is_path_entry` (new): path entries keep `expand_entry`; a non-path entry
  containing `*` must pass `repo::owner_prefix` or is rejected (R2); any other
  non-path entry is an identity via `canonical_identity` — in `include` it must
  also have a `.` in its host (R3), in `exclude` parsing is byte-for-byte
  today's. `owner_prefix` itself returns `None` for entries starting with `~` or
  `/` (R1); rejected: a second include-only classifier on a leading `~`.
- D4 — `IncludeWalk` (new, `src/collect/scope.rs`) holds the walk result:
  `repos(roots, walk, refused)` returns `None` without path roots and never
  calls `walk`; otherwise it calls `walk` once per run, pushes its error into
  `refused` once, and returns the set every time. `run` passes
  `|roots| repos_under(roots, MAX_WALK_DIRS)` (S4) and, from S8, renders the
  walk phase inside that closure, so the phase shows only when a walk really
  starts. A unit test counts invocations directly (AC5); rejected: a walk
  counter in `RunSummary` (test-only state in a production struct), or a
  run-level unit test (harness fixtures live only in `tests/common`).
- D5 — Each render writes `\r<text>\x1b[K`; clearing writes `\r\x1b[K`, only
  when a line is shown. ANSI erase-in-line needs no width, and the clear is a
  distinct byte sequence the PTY tests can locate. So the line never wraps (a
  wrapped line leaves rows that `\r` cannot reach), each render first cuts the
  text to `width - 1` characters, where `width` is the stderr terminal's column
  count read at that render (the last column is kept free to avoid autowrap);
  an unknown width cuts nothing. The width comes from a `fn() -> Option<usize>`
  given to `Progress::new`: production passes `stderr_width` (new, `libc::ioctl`
  `TIOCGWINSZ` on `libc::STDERR_FILENO`; `libc` is already a dependency and
  `src/providers/cli.rs` already calls it), tests pass a fixed width. Clearing
  needs no width. Rejected: space padding (breaks when a line wraps), relying
  on short texts alone (the 44-character walk text wraps in a 40-column pane),
  reading the width once per run (a resize mid-run would wrap).
- D6 — `Progress` is enabled iff `std::io::stderr().is_terminal()` (stderr
  alone, R6), decided in `collect_commands::collect`, and passed into
  `collect::run` by value. `run` clears explicitly after the upload loop and
  before the dry-run return; `impl Drop` clears too, so no return path (`?`
  included) leaves a line behind before the caller prints the summary or the
  `ck:` error. Rejected: a `progress: bool` in `RunOptions` (the unit tests
  need an injected writer anyway).
- D7 — Throttle interval 100 ms (about 10 updates per second). Time enters
  through private `phase_at`/`update_at(text, now: Instant)`; the public
  `phase`/`update` pass `Instant::now()`. Unit tests drive `Instant` values
  (`t0 + Duration::from_millis(..)`), so no test sleeps; rejected: a clock
  trait object.
- D8 — Scanning counts come from a new parameter
  `on_session: &mut dyn FnMut(usize)` on each harness `discover`, called after
  each session file or row is handled with `Discovery::sessions()` (new:
  `found.len() + unknown.len()`, so unknown-format sessions count); rejected:
  rendering one count when a harness finishes (not "so far"), or a callback
  stored inside `Discovery`.
- D9 — Upload N counts a candidate once its processing ends with `aborted`
  still `None` (uploaded, nothing new accepted, refused by 400 or by a read
  error, all turns cleaned away); the turns figure is the existing
  `uploaded_turns` (the accepted sum the summary prints). Progress only reads
  counters; rejected: counting the candidate that aborted the run.
- D10 — The uploading phase starts only when `candidates.len() > 0`, and
  `end_phase` runs only then, so a held scanning count is never rendered after
  scanning has ended.
- D11 — Summary literals for the PTY cases are pinned first by non-terminal
  tests (S5) that pass on today's summary code; the PTY tests (S8) compare the
  redirected stdout with the same constants, so a progress change that moved a
  counter fails against an independently verified literal.

## Tests
- Command prefix for every cargo test run (disk and memory limits):
  `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0`
- Full suite: `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 -- --test-threads=2`
  (README.md:603-608; about 1134 tests today).
- Lint: `CARGO_INCREMENTAL=0 cargo clippy --all-targets -j 2 -- -D warnings`
  and `cargo fmt --check` (README.md:603-608).
- Run constraints: never more than `-j 2` and `--test-threads=2`; no network
  is needed (no new crate); never `kill` with a negative pid. PTY tests use
  `run_tty`'s own 20 s bound and no sleeps.

## Steps

### S1 — Owner-pattern prefix and matching [AC1, AC2]
- Tests first: `src/repo.rs` `mod tests`
  - `owner_prefix_table` (new): `owner_prefix` maps
    `github.com/JBandAssociates/*` → `github.com/jbandassociates`,
    `GitHub.com/Acme/*` → `github.com/acme`,
    `gitlab.com/Group//Sub/*` → `gitlab.com/group/sub`,
    `git.example.com/Team/*` → `git.example.com/Team`,
    `git.example.com/Team.git/*` → `git.example.com/Team.git`; and returns
    `None` for `github.com/*`, `github.com//*`, `github.com/a*/x`,
    `github.com/acme/**`, `github.com/acme*/*`, `*/acme/*`,
    `https://github.com/acme/*`, `localhost/acme/*`, `git@github.com/acme/*`,
    `github.com:22/acme/*`, `github.com/a b/*`, `~/code/*`, `/srv/*`,
    `github.com/acme/widgets`.
  - `matches_owner_needs_a_whole_segment` (new): prefix `github.com/acme`
    matches `github.com/acme/widgets` and `github.com/acme/team/widgets`; does
    not match `github.com/acmeco/widgets`, `github.com/acme`,
    `gitlab.com/acme/widgets`; prefix `git.example.com/Team.git` matches
    `git.example.com/Team.git/Repo`.
  - Pins, unchanged: `canonical_identity_table`,
    `canonical_identity_is_idempotent`.
- Change: `src/repo.rs` — private `split_canonical(text: &str) ->
  Option<(String, String)>` (new, D2) holding today's lines 4-31;
  `canonical_identity` = `split_canonical` + the `.git` loop + empty check;
  `pub fn owner_prefix(entry: &str) -> Option<String>` (new): `None` when the
  entry starts with `~` or `/`, does not end with `/*`, or its prefix (entry
  minus the final `/*`) contains `*`; then `split_canonical(prefix)`, `None`
  unless the host contains `.` and the path is non-empty; returns
  `host/path`. `pub fn matches_owner(identity: &str, prefix: &str) -> bool`
  (new, D1).
- Verify: `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 --lib repo::tests -- --test-threads=2` → green.

### S2 — `[collect]` parses include identities and owner patterns [AC1]
- Tests first: `src/config.rs` `mod local_tests`
  - `collect_config_parses_owner_patterns_and_include_identities` (new):
    `include = ["~/code", "github.com/Acme/Widgets.git", "github.com/JBandAssociates/*", "gitlab.com/Group//Sub/*"]`,
    `exclude = ["~/scratch", "github.com/Acme/Secret", "git.example.com/Team/*", "git.example.com/Team.git/*", "localhost/acme/x"]`
    → `include == [home/code]`, `include_repos == ["github.com/acme/widgets"]`,
    `include_owners == ["github.com/jbandassociates", "gitlab.com/group/sub"]`,
    `exclude_paths == [home/scratch]`,
    `exclude_repos == ["github.com/acme/secret", "localhost/acme/x"]` (exact
    exclude parsing unchanged: no host-dot rule there),
    `exclude_owners == ["git.example.com/Team", "git.example.com/Team.git"]`.
  - `collect_config_rejects_bad_entries` (changed): remove the
    `include = ["github.com/acme/widgets"]` case (now accepted, above); add
    each of `github.com/*`, `github.com/a*/x`, `github.com/acme/**`,
    `*/acme/*`, `https://github.com/acme/*`, `localhost/acme/*` once under
    `include` and once under `exclude`; keep `include = ["relative/path"]` and
    the other existing cases. The existing assertions (entry text and config
    path in the error) apply to every case.
  - Pins, unchanged: `collect_config_parses_include_and_exclude`,
    `collect_config_defaults_when_missing`.
- Change: `src/config.rs` — `CollectConfig` (line 219) gains
  `include_repos`, `include_owners`, `exclude_owners: Vec<String>` (new);
  `load_collect_config` classifies both keys per D3 with `is_path_entry`
  (new) and `owner_pattern(entry: &str, key: &str, config: &Path) ->
  Result<String, String>` (new), message
  `collect {key} entry {entry:?} in {path} is not an owner pattern like host/owner/*`.
  An include entry that is neither path, pattern nor dotted-host identity:
  `collect include entry {entry:?} in {path} is not an absolute path, repo identity or owner pattern`.
  The exclude message for non-`*` entries stays as is.
- Verify: `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 --lib config::local_tests::collect_config -- --test-threads=2` → green.

### S3 — Scope decisions with owner patterns and include identities [AC3, AC4, AC5, AC6]
- Tests first: `src/collect/scope.rs` `mod tests` (use the existing
  `header`, `child`, `forms`, `identities`, `identity_of`, `no_walk` helpers;
  `/w/...` cwds map to identities through `identities(&[...])`)
  - Existing `ScopeRules { .. }` literals in `rules()`,
    `symlinked_roots_match_both_forms` and `decision_table` gain the three new
    fields as `Vec::new()`; their assertions stay unchanged (pin).
  - `exclude_owner_wins_over_every_include` (new) [AC3]: rules with
    `include: vec![forms("/home/u/code")]`,
    `include_repos: ["github.com/acme/widgets"]`,
    `include_owners: ["github.com/acme"]`, `exclude_owners: ["github.com/acme"]`:
    a session in `/home/u/code/widgets` (acme/widgets) → `Excluded`; a child in
    `/w/x` (other/x) whose parent is `/w/widgets` (acme/widgets) → `Excluded`;
    a child in `/w/x` with chain `[parent in /w/team (acme/team/tool), root in
    /w/y (other/y)]` → `Excluded`; rules with only
    `include_owners: ["github.com/acme"]` and
    `exclude_repos: ["github.com/acme/widgets"]` → that repo `Excluded`.
  - `include_owner_judges_the_chain_root` (new) [AC4]:
    `include_owners: ["github.com/acme"]` only: root in acme/widgets → `Ok`;
    root in other/x → `OutsideInclude`; root with no identity →
    `OutsideInclude`; child in other/x whose root is acme/widgets → `Ok`;
    child in acme/widgets whose root is other/x → `OutsideInclude`. Then
    `include_repos: ["github.com/acme/widgets"]` only: acme/widgets → `Ok`,
    acme/other → `OutsideInclude`.
  - `mixed_include_admits_through_any_alternative` (new) [AC5]: rules with
    `include: [forms("/home/u/code")]`, `include_repos: ["github.com/beta/one"]`,
    `include_owners: ["github.com/acme"]`: `/home/u/code/x` with no identity
    → `Ok`; beta/one outside the root → `Ok`; acme/w outside → `Ok`;
    gamma/wt outside with `repos_under_includes = {github.com/gamma/wt}` →
    `Ok`, with `no_walk()` → `OutsideInclude`; zeta/z → `OutsideInclude`.
  - `codex_hint_meets_owner_patterns` (new, git-backed, starts with
    `if !in_clean_environment("codex_hint_meets_owner_patterns") { return; }`)
    [AC6]: identity through `Identities::identity(header, &rules.include)` as
    `run` does. (1) existing non-git dir, hint `github.com/acme/x`:
    include-owner rules → `Ok`, exclude-owner rules → `Excluded`. (2) repo dir
    from `repo(.., "other-y", "git@github.com:other/y.git")` with hint
    `github.com/acme/x`: include-owner → `OutsideInclude`, exclude-owner →
    `Ok` (git wins). (3) one non-git cwd, two sessions with hints acme/x and
    other/y, one `Identities` instance: include-owner gives `Ok`, then
    `OutsideInclude`, then `Ok` again for the first. (4) a cwd that does not
    exist, rules with no include path roots, hint acme/x: include-owner →
    `Ok`, exclude-owner → `Excluded`.
- Change: `src/collect/scope.rs` — `ScopeRules` gains `exclude_owners`,
  `include_repos`, `include_owners: Vec<String>` (new), copied in
  `ScopeRules::new`. In `decide`, the identity exclusion (lines 129-133)
  becomes `exclude_repos.contains(&identity) || exclude_owners.iter().any(|prefix| matches_owner(&identity, prefix))`.
  The include block (lines 135-147) runs when `include`, `include_repos` or
  `include_owners` is non-empty; the root counts when its cwd is under a path
  root, or its identity is in `repos_under_includes`, in `include_repos`, or
  matches an `include_owners` prefix. Order of checks is unchanged (R4).
- Verify: `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 --lib collect::scope -- --test-threads=2`
  → green, including `identity_falls_back_to_repo_hint`,
  `repo_hint_is_never_shared_between_sessions_of_one_cwd`,
  `unknown_format_parent_still_excludes_its_child`,
  `missing_parent_or_cycle_is_unresolved`, `walk_stops_at_the_limit_with_an_error`.

### S4 — Lazy include walk only with path roots [AC5]
- Tests first: `src/collect/scope.rs` `mod tests`
  - `include_walk_never_starts_without_path_roots` (new): an
    `IncludeWalk::default()`; `repos(&[], walker, &mut refused)` twice, where
    the walker increments a counter → both return `None`, counter is `0`,
    `refused` is empty.
  - `include_walk_starts_once_and_reports_its_error_once` (new): roots
    `[PathBuf::from("/x")]`, walker returns
    `({"github.com/acme/a"}, Some("include-root walk stopped after 3 directories"))`;
    three calls → each returns the set, counter is `1`, `refused` holds the
    error once.
- Change: `src/collect/scope.rs` — `pub struct IncludeWalk` (new, D4,
  `#[derive(Debug, Default)]`) with
  `pub fn repos(&mut self, roots: &[PathBuf], walk: impl FnOnce(&[PathBuf]) -> (BTreeSet<String>, Option<String>), refused: &mut Vec<String>) -> Option<&BTreeSet<String>>`.
  `src/collect/mod.rs::run` — replace `walk: Option<..>` (lines 553-554,
  583-601) with `let mut include_walk = IncludeWalk::default();`; on
  `Err(SkipReason::OutsideInclude)`,
  `if let Some(repos) = include_walk.repos(&config.include, |roots| repos_under(roots, MAX_WALK_DIRS), &mut refused)`
  re-runs `rules.decide` with `repos`. `empty_walk` stays for the first pass.
- Verify: `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 --lib collect::scope -- --test-threads=2`
  and `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 --test collect -- --test-threads=2`
  → green, including `include_root_collects_repo_and_worktree_only` and
  `worktree_of_a_deep_repo_counts_for_include`.

### S5 — Owner patterns end to end, and non-terminal pins [AC7, AC3, AC9]
- Tests first: `tests/collect.rs` (fail on main where `include` rejects
  identities; pass after S1-S4; the two pins pass on main too)
  - `include_owner_pattern_collects_only_chains_rooted_in_that_owner` (new)
    [AC7, AC4]: config `[collect]\ninclude = ["github.com/acme/*"]\n`; repos
    `widgets` (`git@github.com:acme/widgets.git`) and `other-x`
    (`git@github.com:other/x.git`); `claude_session` `acme-1` in widgets with a
    `claude_subagent` `a` whose cwd is other-x; `claude_session` `other-1` in
    other-x with a `claude_subagent` `b` whose cwd is widgets. First
    `--history --dry-run`: stdout has exactly the group lines
    `would collect claude github.com/acme/widgets: 1 sessions` and
    `would collect claude github.com/other/x: 1 sessions`, plus
    `2 outside include roots` and `would collect 2 sessions; nothing uploaded`;
    the server has no sessions. Then `--history`: exit 0, stdout has
    `2 outside include roots` and `uploaded 2 sessions, 2 turns`; the server
    holds exactly `acme-1` and `acme-1/agent-a`, the latter with repo
    `github.com/other/x`.
  - `exclude_owner_pattern_uploads_nothing_from_that_owner` (new) [AC7, AC3]:
    config `exclude = ["github.com/acme/*"]`; repos `widgets` (acme/widgets),
    `team-tool` (`git@github.com:acme/team/tool.git`), `other-x` (other/x);
    sessions `w-1` (widgets), `t-1` (team-tool), `o-1` (other-x),
    subagent `c` of `o-1` with cwd widgets, subagent `d` of `w-1` with cwd
    other-x, and a subagent `x` of a parent file `gone.jsonl` in the widgets
    project directory that is never written (as in
    `child_without_its_parent_waits`). `--history`: exit 0, stdout has
    `4 excluded` and `1 with unknown parent`; the server holds only `o-1`;
    no stored turn text comes from an acme session.
  - `plain_run_writes_the_exact_summary_and_nothing_on_stderr` (new, pin)
    [AC9]: fixture `one_session(&home)` (new helper: repo `widgets`
    acme/widgets, `claude_session` `claude-1` with `FixtureTurn::User("hi")`
    at `2026-12-01T10:00:00Z`); `home.ck(.., ["collect", "--history"])`: exit
    0, stdout equals `ONE_SESSION_SUMMARY` (new const):
    `"claude: 1 sessions, 1 turns\ncodex: not installed\nomp: not installed\nopencode: not installed\nskipped: 0 excluded, 0 own jobs, 0 outside include roots, 0 before setup, 0 with unknown parent\nuploaded 1 sessions, 1 turns\n"`,
    and stderr is empty.
  - `summary_counts_cleaned_unchanged_and_refused_sessions` (new, pin)
    [AC9, AC8g]: fixture `mixed_outcomes(&home, &server)` (new helper): repo
    `widgets`; `claude_session` `dup` (`User("dup")`); run
    `home.ck(server, ["collect", "--history"])` once (exit 0); remove the
    directory `.local/state/ck` so the client forgets `dup`'s position; then
    `claude_session` `kept` (`User("kept")`), `private`
    (`User("<private>gone</private>")`), and `too-long` with cwd `"/" + "a" * 4096`
    (`User("refused")`, as in `refused_session_is_reported_and_others_continue`);
    all at `2026-12-01T10:00:00Z`. Then `--history`: exit 2, stdout equals
    `MIXED_SUMMARY` (new const):
    `"claude: 4 sessions, 3 turns\ncodex: not installed\nomp: not installed\nopencode: not installed\nskipped: 0 excluded, 0 own jobs, 0 outside include roots, 0 before setup, 0 with unknown parent\nuploaded 1 sessions, 1 turns\n"`,
    stderr equals `"ck: 1 sessions were refused or a harness failed; see ck status\n"`.
    (`dup` is re-sent and accepted with 0 new turns, `private` has no turn
    left after cleaning, `too-long` is refused with 400.) If a literal here
    fails on the S4 tree, the literal is wrong, not the code: fix the literal
    from that run's output before S6, and say so in the build report.
- Change: none in `src/`; helpers and constants live in `tests/collect.rs`.
- Verify: `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 --test collect -- --test-threads=2`
  → green; no existing assertion edited.

### S6 — The progress line [AC8 (unit), R6, R7]
- Tests first: `src/collect/progress.rs` (new) `mod tests`, writing into a
  `Shared(Rc<RefCell<Vec<u8>>>)` test writer (new, implements `Write`):
  - `phase_renders_at_once`: `phase_at("a", t0)` then `phase_at("b", t0 + 1ms)`
    → buffer is `"\ra\x1b[K\rb\x1b[K"`.
  - `updates_inside_the_interval_are_held_and_the_newest_wins`:
    `phase_at("p", t0)`, `update_at("u1", t0 + 40ms)`, `update_at("u2", t0 + 80ms)`
    → only `"\rp\x1b[K"`; `update_at("u3", t0 + 120ms)` → `"\ru3\x1b[K"`
    appended.
  - `end_phase_renders_a_held_update_at_once`: `phase_at("p", t0)`,
    `update_at("u", t0 + 10ms)`, `end_phase()` → `"\ru\x1b[K"` appended; a
    second `end_phase()` appends nothing.
  - `clear_erases_a_shown_line_once`: `clear()` on a fresh progress writes
    nothing; after a phase, `clear()` appends `"\r\x1b[K"`; a second `clear()`
    appends nothing; a held update is dropped by `clear()`.
  - `drop_clears_a_shown_line`: a progress with a rendered phase, dropped →
    buffer ends with `"\r\x1b[K"`.
  - `disabled_progress_writes_nothing`: `Progress::new(writer, false, wide)`;
    phase, update, end_phase, clear, drop → buffer empty.
  - `renders_are_cut_to_the_terminal_width` (new, D5): with width `|| Some(10)`,
    `phase_at("uploading 1/1 sessions", t0)` → `"\ruploading\x1b[K"` (9
    characters, last column free); with `|| None` the whole text is written.
  - The tests above use `wide` (`|| Some(200)`) unless they say otherwise.
- Change: `src/collect/progress.rs` (new) — `pub struct Progress { out:
  Option<Box<dyn Write>>, width: fn() -> Option<usize>, shown: bool,
  last_render: Option<Instant>, held: Option<String> }`;
  `pub fn new(out: Box<dyn Write>, enabled: bool, width: fn() -> Option<usize>)`,
  `pub fn stderr() -> Progress` (`new(Box::new(std::io::stderr()),
  std::io::stderr().is_terminal(), stderr_width)`), private
  `fn stderr_width() -> Option<usize>` (`libc::winsize` zeroed,
  `libc::ioctl(libc::STDERR_FILENO, libc::TIOCGWINSZ, &mut size)`; `None` on a
  non-zero result or `ws_col == 0`; a one-line `// SAFETY:` comment),
  `pub fn phase(&mut self, text: &str)`, `pub fn update(&mut self, text: &str)`,
  `pub fn end_phase(&mut self)`, `pub fn clear(&mut self)`, private
  `phase_at`, `update_at`, `render` (cuts to `width - 1` characters, D5, D7);
  `impl Drop` calls `clear` (D6). Write and flush errors are ignored.
  `src/collect/mod.rs` — `pub mod progress;`.
- Verify: `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 --lib collect::progress -- --test-threads=2` → green.

### S7 — Discovery reports sessions found so far [support: R6 scanning, AC8a]
- Tests first: `discover_reports_sessions_found_so_far` (new) in each of
  `src/collect/claude.rs`, `src/collect/codex.rs`, `src/collect/omp.rs`,
  `src/collect/opencode.rs` `mod tests`: discover with a closure that records
  every count; assert the counts never decrease and the last equals
  `discovery.found.len() + discovery.unknown.len()`, which is ≥ 1. Fixtures
  reuse the module's own: claude as in
  `subagent_is_a_child_with_assistant_prompts` (2), codex a known session plus
  the file of `first_line_not_session_meta_is_unknown_format` (2, one
  unknown), omp as in `unknown_format_root_is_still_the_parent_of_its_child`,
  opencode as in `child_session_has_parent_and_assistant_prompts`.
- Change: `src/collect/mod.rs` — `Discovery::sessions(&self) -> usize`
  (new); `discover_harness` gains `on_session: &mut dyn FnMut(usize)` and
  passes it on; `run` passes `&mut |_| {}` for now. `claude::discover`,
  `codex::discover`, `omp::discover` gain `on_session: &mut dyn FnMut(usize)`
  as the last parameter, `opencode::discover(db, on_session)` and its
  `read_discovery` too. Calls (D8): claude after each of the two
  `add_session` calls; codex after the `match header` at the end of the file
  loop; omp after each `add_root` call and each `add_child` call; opencode
  after the unknown-version push (before its `continue`) and after
  `found.push`. Every existing test call (`discover(&projects, &mut state)`,
  `discover(&root, &mut state)`, `discover(&db)`, …) adds `&mut |_| {}`.
- Verify: `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 --lib collect:: -- --test-threads=2` → green.

### S8 — Progress in `ck collect` [AC8 a-g, AC5, AC9, R6, R7]
- Tests first:
  - `tests/common/mod.rs` — `pub fn run_tty_cols(program, args, env, cwd,
    typed, secs, cols: u16) -> TtyRun` (new): today's `run_tty` body with
    `cols` in the `PtySize`; `run_tty` keeps its signature and calls it with
    `80`, so `tests/owner.rs:51` and `TestServer::ck_tty` are untouched.
  - `tests/common/sessions.rs` — `CollectHome::ck_tty_cols(&self, cols: u16, env: &[(&str, &str)], script: &str) -> TtyRun`
    (new) and `ck_tty(&self, env, script)` (new) = `ck_tty_cols(80, ..)`.
    Build the environment as owned pairs first, mirroring
    `TestServer::ck_tty` (`tests/common/mod.rs:382-391`):
    `let mut owned = super::test_env(self.home());` push
    `("CK".to_string(), ck_bin().to_string())` and each caller pair as
    `(key.to_string(), value.to_string())`; then
    `let refs: Vec<(&str, &str)> = owned.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect();`
    and call `super::run_tty_cols("sh", &["-c", script], &refs, self.home(), &[], 20, cols)`.
    Scripts call `"$CK"`; relative files land in the home.
  - `tests/collect.rs` — `final_clear(output: &str) -> usize` (new): asserts
    `output` contains `"\r\x1b[K"`, that no `scanning `,
    `looking for repositories` or `uploading ` text follows its last
    occurrence, and returns that index. Every test below asserts
    `!run.timed_out`.
  - `terminal_stderr_shows_progress_and_stdout_is_unchanged` (new) [AC8a]:
    `one_session`; script `"$CK" collect --history >out </dev/null`; exit 0;
    PTY output contains `scanning claude` and `uploading 1/1 sessions, 1 turns`;
    `final_clear` passes; `out` equals `ONE_SESSION_SUMMARY`.
  - `stderr_to_a_file_gets_no_progress` (new) [AC8b, R7]: `one_session`;
    script `"$CK" collect --history 2>err`; exit 0; file `err` is empty; PTY
    output contains `uploaded 1 sessions, 1 turns` and contains neither
    `\x1b[K` nor `scanning `.
  - `dry_run_shows_scanning_but_no_upload` (new) [AC8c]: `one_session`;
    script `"$CK" collect --history --dry-run`; exit 0; output contains
    `scanning claude`, no `uploading `; `would collect 1 sessions; nothing uploaded`
    appears after `final_clear`.
  - `failed_upload_clears_the_line_before_the_error` (new) [AC8d]:
    `one_session`; env `CK_SERVER` = `free_port_url()`, `CK_TOKEN` = `x`;
    script `"$CK" collect --history`; exit 2; output contains
    `uploading 0/1 sessions, 0 turns`; `final_clear(&output) < output.rfind("ck: ").unwrap()`.
  - `zero_candidates_show_no_upload_phase_and_still_report` (new) [AC8e]: no
    sessions; script `"$CK" collect --history`; exit 0; output contains
    `scanning claude`, no `uploading `; `final_clear` passes;
    `server.store().collect_runs().unwrap().len() == 1`.
  - `outside_root_worktree_shows_the_repository_walk` (new) [AC8f]: fixture
    of `worktree_of_a_deep_repo_counts_for_include`; script
    `"$CK" collect --history`; exit 0; output contains
    `looking for repositories under include roots`; `final_clear` passes; the
    session is stored with repo `github.com/acme/deep`.
  - `owner_only_include_never_shows_the_repository_walk` (new) [AC5]: config
    `include = ["github.com/acme/*"]`; one `claude_session` in repo `other-x`
    (other/x); script `"$CK" collect --history`; exit 0; output contains
    `1 outside include roots` and no `looking for repositories` (the direct
    zero-invocation proof is S4's unit test).
  - `upload_counts_cover_cleaned_unchanged_and_refused_sessions` (new)
    [AC8g]: `mixed_outcomes`; script `"$CK" collect --history >out </dev/null`;
    exit 2; output contains `uploading 0/4 sessions, 0 turns` and
    `uploading 4/4 sessions, 1 turns`; `final_clear(&output) < output.rfind("ck: ").unwrap()`;
    `out` equals `MIXED_SUMMARY`.
  - `narrow_terminal_keeps_one_line` (new) [R6 narrow-terminal edge, D5]:
    fixture of `worktree_of_a_deep_repo_counts_for_include` (so the
    44-character walk text renders); `home.ck_tty_cols(30, ..)` with script
    `"$CK" collect --history >out </dev/null`; exit 0. Split the PTY output
    on `\r`; every piece that contains `\x1b[K` has at most 29 characters
    before it. The output contains `looking for reposito` and not
    `looking for repositories under include roots`; `final_clear` passes.
- Change:
  - `src/collect/mod.rs::run` gains a last parameter `mut progress: Progress`.
    Scanning: before each `discover_harness`,
    `progress.phase(&scan_line(harness, 0))`, and the `on_session` closure calls
    `progress.update(&scan_line(harness, count))`. Walk: the `IncludeWalk`
    closure becomes `|roots| { progress.phase(LOOKING_LINE); repos_under(roots, MAX_WALK_DIRS) }`.
    Dry run: `progress.clear()` before its `return`. Upload (D9, D10):
    `let total = candidates.len();` and `let mut done = 0;`; when `total > 0`,
    `progress.phase(&upload_line(0, total, 0))` before the loop; after
    `uploaded_turns += response.accepted` (inside `Ok(response)`),
    `progress.update(&upload_line(done, total, uploaded_turns))`; after the
    per-candidate counters (before `if aborted.is_some() { break; }`),
    `if aborted.is_none() { done += 1; }` then the same `update`. After the
    loop: `if total > 0 { progress.end_phase(); }` then `progress.clear()`,
    before `run_report` is built.
  - Private helpers in `src/collect/mod.rs` (new):
    `fn scan_line(harness: Harness, count: usize) -> String` →
    `scanning {harness.as_str()}: {count} sessions`;
    `const LOOKING_LINE: &str = "looking for repositories under include roots";`
    `fn upload_line(done: usize, total: usize, turns: i64) -> String` →
    `uploading {done}/{total} sessions, {turns} turns`.
  - `src/cli/collect_commands.rs::collect` passes
    `crate::collect::progress::Progress::stderr()` as the new last argument.
- Verify: `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 --test collect -- --test-threads=2`
  → green: the new tests and every existing `tests/collect.rs` test,
  including `stopped_server_exits_2_and_loses_nothing`,
  `gap_beyond_the_first_chunk_recovers`, `one_record_larger_than_a_batch_is_split`,
  `long_session_is_read_in_chunks`, `report_post_failure_is_kept_locally`,
  `concurrent_run_is_refused`, and the S5 pins.

### S9 — README documents owner patterns, include identities and the progress line [AC10]
- Check first: `grep -n 'owner pattern\|/\*"\|progress' README.md` shows no
  owner-pattern or progress text in `### What counts as your work`.
- Change: `README.md` `### What counts as your work` (lines 344-359): the
  TOML example gains an owner pattern in `exclude`, and a second example
  limits collection to one org (`include = ["github.com/acme/*"]`). Text:
  `include` and `exclude` take paths, repo identities, and owner patterns
  `host/owner/*` (`*` only as the whole last segment; matches every repository
  under that owner or group at any depth, case-folded like identities for
  github.com, gitlab.com and bitbucket.org); with `include`, a session chain
  counts when its top-most session's directory is under a root, or its
  repository is found under a root, listed, or matches a pattern; exclusions
  always win. In the `ck collect` paragraph (lines 337-342): whenever stderr
  is a terminal, `ck collect` shows one progress line on stderr (scanning,
  looking for repositories, uploading N/M sessions) and clears it before the
  summary or an error — also when stdout is redirected; with stderr redirected
  to a pipe or file (as under the timer) there is no progress output.
- Verify: `grep -n 'host/owner/\*\|github.com/acme/\*\|progress line' README.md`
  → hits in that section.

### S10 — Full gate [all]
- Verify: `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 -- --test-threads=2`
  → all green (about 1134 plus the new tests), including
  `setup::tests::unit_files_have_the_exact_text`;
  `CARGO_INCREMENTAL=0 cargo clippy --all-targets -j 2 -- -D warnings` → clean;
  `cargo fmt --check` → clean.

## Risks
- The `canonical_identity` extraction (D2) could shift identity normalisation
  — `canonical_identity_table` and `canonical_identity_is_idempotent` run in
  S1 unchanged.
- The `*` tightening (R2) makes a config with a literal `*` identity in
  `exclude` fail to load — deliberate per the brief; the error names the entry
  and the file.
- PTY flakiness — assertions use only the immediate phase render and the
  forced final render (never a throttled intermediate), the distinct clear
  sequence (D5), and `run_tty`'s bounded drain; no sleeps.
- The S7 signature change touches 21 existing test calls — mechanical; the
  compiler finds any miss.
- S5's literals are derived from today's summary code; the pin runs before any
  progress code exists, so a wrong literal is caught and fixed against
  unchanged code, never against the progress change.
- Between the scan and the upload, scope decisions (one `git remote -v` per
  new cwd) show the last scanning line; the brief fixes the phases, so no
  extra phase is added.

## Coverage
| Criterion | Steps |
|---|---|
| AC1 | S1, S2 |
| AC2 | S1 |
| AC3 | S3, S5 |
| AC4 | S3, S5 |
| AC5 | S3, S4, S8 |
| AC6 | S3 |
| AC7 | S5 |
| AC8 | S6, S7, S8 |
| AC9 | S5, S8, S10 |
| AC10 | S9 |
| Edge: narrow terminal keeps one line | S6 (`renders_are_cut_to_the_terminal_width`), S8 (`narrow_terminal_keeps_one_line`) |
| Must not change: ancestor resolution before scope | S5 (`exclude_owner_pattern_uploads_nothing_from_that_owner` unknown parent), S3 (`unknown_format_parent_still_excludes_its_child`, `missing_parent_or_cycle_is_unresolved`) |
| Must not change: exclude wins, whole chain, built-ins, job dir | S3 (`decision_table`, `exclude_owner_wins_over_every_include`), S10 (`private_text_excluded_repo_and_keys_never_reach_the_server`, `job_directory_sessions_and_children_are_skipped`, `default_scope_skips_cache_and_tmp`) |
| Must not change: worktree include, lazy once-per-run walk, limit, refusal | S4 (`include_walk_*`, `include_root_collects_repo_and_worktree_only`, `worktree_of_a_deep_repo_counts_for_include`), S3 (`walk_stops_at_the_limit_with_an_error`) |
| Must not change: identity sources | S3 (`codex_hint_meets_owner_patterns`, `identity_falls_back_to_repo_hint`, `repo_hint_is_never_shared_between_sessions_of_one_cwd`, deleted-cwd tests) |
| Must not change: canonical identity, exact-identity exclude parsing | S1 (canonical tests), S2 (`collect_config_parses_include_and_exclude`, `localhost/acme/x` exclude case) |
| Must not change: rejected-entry tests | S2 (`collect_config_rejects_bad_entries`) |
| Must not change: stdout summary and dry-run lines, `ck:` errors | S5 (pins), S8 (redirected stdout equals the pins), S10 |
| Must not change: upload loop invariants | S8 (existing `tests/collect.rs` recovery, gap, batch and chunk tests) |
| Must not change: run-report persistence and delivery | S8 (`zero_candidates_show_no_upload_phase_and_still_report`, `report_post_failure_is_kept_locally`) |
| Must not change: timer unit, run lock, dry-run contacts no server | S8 (`concurrent_run_is_refused`, dry-run tests), S10 (`unit_files_have_the_exact_text`) |

## Changes after build

- check: the PTY test scripts quote `"$CK"` as S8 specifies (they were unquoted).
- check: the four `discover_reports_sessions_found_so_far` tests assert the whole count sequence `[1, 2]`, so end-only progress would fail them.

## Review round 1 — 2026-12-09
- Accepted (Major): text length alone does not stop wrapping (the walk text
  wraps at 40 columns). D5 now cuts each render to the stderr width minus one,
  read per render via `libc::ioctl(TIOCGWINSZ)` through an injected
  `fn() -> Option<usize>`; S6 adds `renders_are_cut_to_the_terminal_width`;
  S8 adds `run_tty_cols` (with `run_tty` delegating at 80 columns) and the
  30-column PTY test `narrow_terminal_keeps_one_line`.
- Accepted (Minor): `test_env` returns owned pairs; S8's `ck_tty` now builds
  owned pairs and borrows them as `TestServer::ck_tty` does.
- Accepted (Minor): S9 README text now says progress follows stderr alone,
  shown even with stdout redirected.
- Pushed back: none. Escalated: none.
- status: in-progress

## Review round 2 — 2026-12-09
- No new findings; the round 1 fixes hold. Verdict: safe to implement as-is.
- status: converged
