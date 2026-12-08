# Build report — collect scope by repo owner, and collect progress

Contract: `brief.md`. Plan: `plan.md`. All ten Steps built in order, one commit
each, tests first.

## Commands and limits

Every cargo run used:

```
CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only \
CARGO_INCREMENTAL=0 cargo test -j 2 <filters> -- --test-threads=2
```

All long runs were wrapped in `timeout`. No dependency was added or changed.

## Per Step

### S1 — Owner-pattern prefix and matching (AC1, AC2) — `158b0b5`
- `src/repo.rs`: extracted the shared normaliser into private `split_canonical`
  (unchanged validation, host lowercasing, empty-segment dropping, case folding
  for github.com/gitlab.com/bitbucket.org); `canonical_identity` now adds the
  `.git` strip and empty check; new `pub fn owner_prefix` (rejects `~`/`/`
  entries, needs a whole final `/*`, no other `*`, a dotted host and at least
  one owner segment; does not strip `.git`) and `pub fn matches_owner`
  (prefix plus a `/` byte).
- Tests: `owner_prefix_table`, `matches_owner_needs_a_whole_segment`. Pins
  `canonical_identity_table`, `canonical_identity_is_idempotent` unchanged.

### S2 — `[collect]` parses include identities and owner patterns (AC1) — `32dded3`
- `src/config.rs`: `CollectConfig` gains `include_repos`, `include_owners`,
  `exclude_owners`; `load_collect_config` classifies both keys with new
  `is_path_entry`, `owner_pattern` (entry text and config path in the error)
  and `has_dotted_host` for include identities; exact-identity exclude parsing
  is unchanged for entries without `*`.
- Tests: new `collect_config_parses_owner_patterns_and_include_identities`;
  `collect_config_rejects_bad_entries` extended with the six bad `*` entries
  under both keys (and the old include-identity rejection removed).
  `collect_config_parses_include_and_exclude`,
  `collect_config_defaults_when_missing` unchanged.

### S3 — Scope decisions (AC3, AC4, AC5, AC6) — `e432ab6`
- `src/collect/scope.rs`: `ScopeRules` gains `exclude_owners`, `include_repos`,
  `include_owners`, copied in `ScopeRules::new`; `decide` excludes on repo or
  owner match and counts the chain root when its cwd is under a path root, its
  identity is in the walk result, in `include_repos`, or matches an include
  owner. Check order unchanged.
- Tests: `exclude_owner_wins_over_every_include`,
  `include_owner_judges_the_chain_root`, `mixed_include_admits_through_any_alternative`,
  `codex_hint_meets_owner_patterns` (git-backed, clean-environment child).
  Existing `ScopeRules` literals gained the three empty fields; their
  assertions unchanged.

### S4 — Lazy include walk only with path roots (AC5) — `a697691`
- `src/collect/scope.rs`: new `IncludeWalk` (default, walk once per run, error
  reported once, `None` and no walk call without path roots).
- `src/collect/mod.rs`: `run` uses `IncludeWalk` instead of the local `walk`
  option; `empty_walk` stays for the first pass.
- Tests: `include_walk_never_starts_without_path_roots` (direct zero-invocation
  counter), `include_walk_starts_once_and_reports_its_error_once`.

### S5 — Owner patterns end to end, non-terminal pins (AC7, AC3, AC9) — `d313de1`
- `tests/collect.rs`: new helpers `one_session`, `mixed_outcomes` and constants
  `ONE_SESSION_SUMMARY`, `MIXED_SUMMARY`; new tests
  `include_owner_pattern_collects_only_chains_rooted_in_that_owner`,
  `exclude_owner_pattern_uploads_nothing_from_that_owner`,
  `plain_run_writes_the_exact_summary_and_nothing_on_stderr`,
  `summary_counts_cleaned_unchanged_and_refused_sessions`.
- No `src/` change. The pinned literals were correct on the first run (no
  correction needed). No existing assertion edited.

### S6 — The progress line (AC8 unit, R6, R7) — `2d32668`
- `src/collect/progress.rs` (new): `Progress` with injected writer, injected
  terminal width, 100 ms throttle, immediate phase renders, immediate final
  render in `end_phase`, clear-once, `Drop` clear, disabled no-op; production
  `stderr()` uses `stderr().is_terminal()` and `libc::ioctl(TIOCGWINSZ)`.
  `src/collect/mod.rs`: `pub mod progress;`.
- Tests: `phase_renders_at_once`,
  `updates_inside_the_interval_are_held_and_the_newest_wins`,
  `end_phase_renders_a_held_update_at_once`,
  `clear_erases_a_shown_line_once`, `drop_clears_a_shown_line`,
  `disabled_progress_writes_nothing`, `renders_are_cut_to_the_terminal_width`.

### S7 — Discovery reports sessions found so far (support for R6, AC8a) — `cfc9429`
- `src/collect/mod.rs`: `Discovery::sessions()` (`found + unknown`);
  `discover_harness` and all four `discover` functions take
  `&mut dyn FnMut(usize)`; callbacks after claude's two `add_session` calls,
  codex's per-file match, omp's root and child adds, opencode's unknown-version
  push and `found.push`. `run` passes `&mut |_| {}`.
- Tests: `discover_reports_sessions_found_so_far` in claude, codex, omp and
  opencode; 21 existing test calls gained `&mut |_| {}`.

### S8 — Progress in `ck collect` (AC8 a–g, AC5, AC9, R6, R7) — `07f7026`
- `src/collect/mod.rs`: `run` takes `mut progress: Progress`; renders
  `scanning <harness>: <n> sessions` before/between discoveries, the
  `looking for repositories under include roots` phase inside the walk
  closure, and `uploading <done>/<total> sessions, <turns> turns` only when
  there are candidates. Updates after each accepted batch and after each
  candidate's counters; `end_phase` then `clear` after the loop and before the
  dry-run return. Helpers `scan_line`, `LOOKING_LINE`, `upload_line`.
- `src/cli/collect_commands.rs`: passes `Progress::stderr()`.
- `tests/common/mod.rs`: new `run_tty_cols`; `run_tty` delegates with 80
  columns (signature unchanged). `tests/common/sessions.rs`:
  `CollectHome::ck_tty` and `ck_tty_cols` build owned env pairs and run
  `sh -c <script>`.
- `tests/collect.rs`: `final_clear` helper and nine PTY tests covering stdout
  redirected, stderr redirected, dry run, failed upload, zero candidates, the
  repository walk, pattern-only include, upload counts with cleaned/unchanged/
  refused sessions, and a 30-column terminal. No sleeps.

### S9 — README (AC10) — `0b5da52`
- `README.md`: the `[collect]` example now shows paths, an include identity and
  an exclude owner pattern, plus a second example limiting collection to one
  org (`include = ["github.com/acme/*"]`); text documents owner patterns,
  include chain semantics and exclusions winning; the `ck collect` paragraph
  documents the progress line (stderr terminal only, cleared before the summary
  or an error, silent when stderr is redirected).

### S10 — Full gate — `73b8cbf`
- `cargo fmt` applied to the Step test code; clippy flagged the S8 nested
  `if`, collapsed to `if … && let Some(repos) = …`.
- Full suite, clippy and fmt results below.

## Deviations from the plan

- **S10 (minor, code shape):** the collapsible `if` clippy fix merges the
  `OutsideInclude` re-decide guard into one `if … && let`. Behaviour is
  identical; it exists only to keep `-D warnings` clean.
- **S5 (stronger assertion):** the dry-run stdout is compared for exact
  equality against the four expected lines rather than only `contains`, which
  still satisfies the plan and pins the order (BTreeMap group order).
- **S3 (test plumbing):** the new scope tests reach `Identities` through a
  `RefCell`, as `run` does, because `decide` takes an `Fn` closure while the
  identity cache is mutable. Assertions are as specified.
- Everything else followed the plan as written; no contract gap was found.

## Final gate

- Full suite:
  `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 -- --test-threads=2`
  → exit 0, **1166 passed, 0 failed, 4 ignored** across 31 test targets
  (the 4 ignored are pre-existing tests that need `CK_TEST_MODEL_DIR`).
  `tests/collect.rs`: 45 passed.
- `CARGO_INCREMENTAL=0 cargo clippy --all-targets -j 2 -- -D warnings` → clean.
- `cargo fmt --check` → clean.
