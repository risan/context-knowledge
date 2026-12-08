# Collect scope by repo owner, and collect progress

Status: ready
Type: feature
Route: bounded-change — two small client-side changes to `ck collect` (scope rules and terminal progress), one PR
Next: draft-plan
Scout: scout-context-knowledge.md

## Request
Owner, 2026-12-09, after the first `ck collect --history` on this WSL:
- "Is it possible to only collect from certain org like github.com/jbandassociates?" Config-only (paths plus exact repo excludes) was applied as a stopgap; now: "Let's also work on the repo org/profile exclude+include as well."
- "When I ran `ck collect --history` I don't see any progress indicator, wouldn't it be nice to have one?"
- Standing instruction: plan, build, check, PR and merge without asking.

## Goal
The owner can scope collection to whole GitHub orgs or user profiles (include or exclude) in one line, and a manual `ck collect` shows that it is working and how far along it is.

## Target
- `/home/risan/code/context-knowledge` — the `ck` binary, client side (main @ 45f28e1 plus #12).
- Pattern to follow: `src/config.rs:266-277` path-vs-identity split for `exclude`; `src/repo.rs::canonical_identity`; `src/collect/scope.rs::ScopeRules::decide`; `src/cli/collect_commands.rs::print_summary`; PTY helper `tests/common/mod.rs:~690-760`.

## Requirements
- R1 — Owner patterns: a `[collect]` entry (in `include` or `exclude`) that does not start with `~` or `/` and ends with the segment `/*` is an owner pattern. Its prefix (everything before the final `/*`) must have a host segment containing a `.` and at least one owner segment after it. The prefix is normalised like a repo identity for host case (lowercase), path case (lowercase for github.com, gitlab.com, bitbucket.org; kept otherwise) and empty segments (dropped), but a `.git` suffix is NOT stripped from a prefix. The pattern matches every canonical repo identity that starts with `prefix + "/"`, at any depth (`gitlab.com/group/*` also matches `gitlab.com/group/sub/repo`). Rejected, with an error that names the entry and the config file: `*` anywhere other than as the whole final segment, `**`, a prefix with no owner segment (`github.com/*`), a host without a `.`, and anything `canonical_identity` already rejects (`://`, whitespace, `@` or `:` in the host).
- R2 — `exclude` accepts owner patterns in addition to today's paths and exact identities. Path entries keep their literal parsing. A non-path entry (in `include` or `exclude`) that contains `*` must satisfy the owner-pattern grammar of R1 or is rejected; this is a deliberate tightening (today `exclude = ["github.com/a*/x"]` parses as a literal identity). Exact-identity parsing in `exclude` is otherwise unchanged for entries without `*`.
- R3 — `include` accepts exact repo identities and owner patterns in addition to path roots. An exact identity in `include` is parsed with `canonical_identity` and additionally must have a host segment containing a `.`; otherwise the entry is rejected (so `relative/path` stays rejected). With a non-empty `include`, all include alternatives evaluate the chain root (the top-most ancestor, or the session itself when it has no parent): the root counts when its cwd is under an include path root, OR its identity is a repository found under an include path root (today's lazy walk), OR its identity equals an included identity, OR its identity matches an included owner pattern. A root with no identity counts only through a path root. When `include` holds no path roots, the directory walk is never started. Upload attribution (the `repo` sent with each session) stays per session, as today.
- R4 — Precedence: after ancestor resolution succeeds (an unresolved parent is still counted as `unknown parent` before any scope check), own-job sessions are skipped first, then any exclusion wins over every include form (built-in paths, exclude paths, exclude identities, exclude patterns; checked for the session and every ancestor), then the include check on the chain root, then the time scope.
- R5 — Identities used for matching are exactly the ones scope uses today: the git remote of the cwd wins; the Codex `repo_hint` is the fallback per session and never cached per cwd; a missing cwd is resolved through its nearest existing ancestor only under an include path root; without include path roots, missing-cwd filesystem detection returns no identity, and the per-session Codex `repo_hint` fallback still applies. Dry-run groups and the skipped counters count pattern- and identity-matched sessions under the existing reasons (`excluded`, `outside include roots`). No new skip reason.
- R6 — Progress, shown only when stderr is a terminal (decided by stderr alone; stdout being a pipe or file does not matter). It is one live line on stderr, rewritten in place, through the phases:
  - scanning: the harness being read and the number of sessions found so far in that harness (every discovered session, unknown-format ones included);
  - looking for repositories under include roots: only when that walk actually starts;
  - uploading (not in dry-run): `N/M sessions` and turns, where M is the length of the existing candidate list after scope and saved-position filtering (including candidates that later produce zero uploadable turns, e.g. all cleaned away), N counts candidates whose processing has finished (uploaded, nothing new accepted, or refused), and turns is the sum of turns the server accepted so far. With zero candidates the uploading phase is not shown; this never bypasses local run-report persistence, report delivery, delivery-error handling or exit behavior.
  A phase's first render and the final clear happen immediately; before leaving the uploading phase (normally or on abort) its latest counts are rendered immediately, bypassing the throttle, then cleared; repeated count updates inside one phase are throttled to about 10 per second. The line is cleared before the final summary, and before an error (including an aborted upload) is printed. Progress counts never change the summary counters.
- R7 — When stderr is not a terminal (the systemd timer, pipes, tests), nothing extra is written; stdout and stderr stay byte-for-byte as today.
- R8 — README `[collect]` section documents owner patterns and identities in `include`, with an example that limits collection to one org, and mentions the progress line.

## Acceptance criteria
- AC1 [R1,R3] Parsing: `github.com/JBandAssociates/*` → pattern prefix `github.com/jbandassociates`; `gitlab.com/Group//Sub/*` → `gitlab.com/group/sub`; `git.example.com/Team/*` keeps `Team`; `git.example.com/Team.git/*` keeps `Team.git`; include `github.com/Acme/Widgets.git` → identity `github.com/acme/widgets`. Rejected with entry text and config path in the message: `github.com/*`, `github.com/a*/x`, `github.com/acme/**`, `*/acme/*`, `https://github.com/acme/*`, `localhost/acme/*`, and in include `relative/path`.
- AC2 [R1] Matching: prefix `github.com/acme` matches `github.com/acme/widgets` and `github.com/acme/team/widgets`; does not match `github.com/acmeco/widgets`, `github.com/acme`, or `gitlab.com/acme/widgets`. Prefix `git.example.com/Team.git` matches `git.example.com/Team.git/Repo`.
- AC3 [R2,R4] Decision table: an identity matching an exclude pattern is `Excluded` even when its cwd is under an include root or it matches an include identity/pattern; a child whose parent (or intermediate ancestor) matches an exclude pattern is `Excluded`; an unresolved parent is still counted as unknown parent.
- AC4 [R3] Decision table (chain root semantics): with `include = ["github.com/acme/*"]`: a root in `github.com/acme/widgets` outside any path root counts; `github.com/other/x` is `OutsideInclude`; a root with no identity is `OutsideInclude`; a child in `github.com/other/x` whose root is in `github.com/acme/widgets` counts (and is uploaded with its own repo); a child in `github.com/acme/widgets` whose root is in `github.com/other/x` is `OutsideInclude`. With `include = ["github.com/acme/widgets"]` that repo counts and `github.com/acme/other` does not.
- AC5 [R3,R6] Mixed include (`~/code` plus an exact identity plus a pattern): each alternative alone admits its session (OR); a worktree outside the root whose repo is under the root still counts; the lazy walk, its limit and its error handling are unchanged. With identity/pattern-only include and sessions that miss, the walk is never invoked: a test asserts zero walk invocations directly (not only the absence of an error or phase), and the once-per-run walk assertion is kept.
- AC6 [R5] Codex hint: a Codex session whose cwd has no detectable repo but whose `repo_hint` is `github.com/acme/x` is admitted by `include = ["github.com/acme/*"]` and excluded by `exclude = ["github.com/acme/*"]`; when git detection and the hint disagree, git wins; two sessions sharing one cwd with different hints are each judged by their own hint; a Codex session with a deleted cwd, no include path roots and hint `github.com/acme/x` is admitted by the include pattern and excluded by the exclude pattern.
- AC7 [R2,R3,R5] Integration (`tests/collect.rs`): `--history` with `include = ["github.com/acme/*"]` uploads only chains rooted in acme repos and the stdout summary counts the rest as outside include roots; `--history --dry-run` lists only those groups; `exclude = ["github.com/acme/*"]` uploads no turns from acme repos.
- AC8 [R6] Terminal runs (PTY), without timing sleeps: (a) stdout to a file, stdin from `/dev/null`, stderr on the PTY (e.g. `sh -c 'ck collect --history >out </dev/null'`): the PTY shows the scanning phase and `uploading N/M sessions`, and `out` equals the normal summary byte-for-byte; (b) stdout on the PTY and stderr to a file: the file is empty and no progress text appears; (c) `--history --dry-run` under a PTY shows scanning and no uploading phase; (d) an upload that fails (server unreachable) clears the line before the `ck:` error; (e) zero candidates shows no uploading phase; (f) a run whose outside-root worktree forces the include walk shows the "looking for repositories" phase; (g) N/M and the accepted-turn total are right with a candidate whose turns are all cleaned away, one whose upload is accepted with zero new turns, and one refused (400), and the stdout summary counters are unchanged by them. A unit test of the progress line covers immediate phase renders, throttled count updates, the final count render when the phase ends within one throttle interval, and clearing.
- AC9 [R7] Every existing `tests/collect.rs` stdout/stderr assertion passes unchanged, and a non-TTY successful run writes nothing to stderr.
- AC10 [R8] README `[collect]` example and text describe owner patterns, identities in include, and the progress line.

## Interfaces and data
- Client `~/.config/ck/config.toml` `[collect]` keys stay `include` and `exclude` (arrays of strings); accepted forms expand, except for the deliberate non-path wildcard tightening in R2. No server, API, run-report JSON or schema change.
- `ck collect` flags unchanged; no new dependency (plain stderr line with carriage return and clear).

## Edge cases and failures
- The same repo matched by an include pattern and an exclude identity or pattern → excluded.
- A narrow terminal: the line stays short; clearing does not assume a width.
- Ctrl-C during upload: no special handling; whatever was saved stays saved, as today.

## Must not change
- Ancestor resolution before scope (`UnresolvedParent` precedence, unknown-format parents stay available for chain resolution) — `src/collect/mod.rs:563-570`.
- Exclude-wins ordering, exclusions checked for the whole chain, built-in `~/.cache` and `/tmp` exclusions, job-directory skip — `src/collect/scope.rs:107-147`, `tests/collect.rs:381,456,827`.
- Include counting a worktree outside the root whose repo is under a root; the lazy once-per-run walk, its 200 000-directory limit and its refusal error — `src/collect/mod.rs:583-601`, `tests/collect.rs:316,1568`, `src/collect/scope.rs:795`.
- Identity sources: git detection wins over `repo_hint`; hints are per header, never cached per cwd; missing-cwd ancestor detection only under include path roots — `src/collect/scope.rs:192-233`, tests at `src/collect/scope.rs:1011,1029`.
- Canonical identity form and idempotence, and exact-identity parsing in `exclude` for entries without `*` — `src/repo.rs:3-46,154-222`, `src/config.rs:266-277`.
- Existing rejected-entry tests keep passing except `github.com/acme/widgets` in include, which moves to an accepted case.
- Stdout summary and dry-run lines — `tests/collect.rs:202,219,243,293,573-605,1401`; errors on stderr as `ck: <message>`.
- Upload loop: privacy cleaning and carry state, chunk/batch limits, checkpoint advancement, retry/deduplication and server-gap recovery are unchanged; progress never advances a checkpoint — `src/collect/mod.rs:708-829`, `tests/collect.rs:250,1419`.
- Run-report persistence and delivery after the upload loop, including zero-candidate runs and the unreachable-report failure — `src/collect/mod.rs:841-850`, `tests/collect.rs:1391`.
- Timer unit text (`src/setup.rs:247`), single-run lock (`tests/collect.rs:872`), `--dry-run` contacts no server.
