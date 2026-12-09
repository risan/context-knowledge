# Right repo scope, durable findings, no guessed pronouns

Status: ready
Type: bug
Route: quick-change — known spots (collect's touched-path rules and its persisted rules key in src/collect/mod.rs, the extract system text); the existing re-count, metadata delivery and union mechanisms suffice
Next: build
Review: sol round 1 revise (3 Major, 2 Minor, applied), round 2 approve

## Request
Owner, 2026-12-09, after the 16-session test: "if it's $15, then let's do it! However, can you fix those 'Some problems' first?" The problems reported:
1. A few repo-specific facts are filed as "global" (example: "PaginatedList paginates a clone…" is about `jb-admin-api`, filed global).
2. Some records only describe one moment ("Auth, SQL and proxy boundaries of jb-oem-sales-reports held up to an adversarial review").
3. Also seen: a record says "he asked twice…" about the owner — a guessed pronoun.

## Goal
Improve repository scope of new extractions when the target repository resolves and is included in the offered repository list; skip standalone one-moment status reports; never guess a person's name or pronouns.

## Evidence
- Cause of 1: Codex session `01a1c0aa-…` ran commands through a code-mode script tool whose input is one JS string, e.g. `tools.exec_command({cmd:"nl -ba app/Services/PaginatedList.php", workdir:"/home/risan/code/jb-admin-api"})`. `custom_candidates` → `input_candidates` takes a string only when the whole value is a path (src/collect/touched.rs `whole_value_candidate`, `walk`), so `jb-admin-api` never became a touched repo; session_repos holds only jb-mcp. EXTRACT_REPO_RULES (src/extract/prompt.rs:36) then says a repo not in session.repos is "global".
- Touched counts are re-scanned from the start when the collect rules key changes (src/collect/mod.rs:826-829; key = `rules.exclusion_key()`, :626). The server merges touched repos as a union (src/store/sessions.rs:911 test).
- Causes of 2 and 3: EXTRACT_SYSTEM (src/extract/prompt.rs:14-35) says only "Skip … transient state"; nothing about pronouns.

## Acceptance criteria
- [ ] AC1 — Collect: inside a tool-call string value that is not itself a path (any key, including a root string such as a Codex `custom_tool_call` whose `payload.input` is one JS string, src/collect/codex.rs:406, and decoded function-call arguments), every quoted string literal ('…' or "…") that is an absolute path (`/…` or `~/…`, no `$`, backtick, `*`, `?`, `{`) is a touched-path candidate. An escaped delimiter (`\"`) does not end a literal; an unterminated literal adds nothing. The historical example `workdir:"/home/risan/code/jb-admin-api"` yields that path and resolves to the repo. Existing candidates are preserved; the new detection is additive, except inside `apply_patch` bodies (header-only handling stays, src/collect/touched.rs:113) and malformed function arguments stay rejected (src/collect/touched.rs:101). Quoted-path detection is a heuristic: a quoted search pattern inside a real repo may add that repo as a candidate. Existing ranking, first-accepted order and the 20-repo caps stay. Fixtures: the root-string example, a home-level probe (`/home/risan/AGENTS.md`, not a checkout → no repo), a pattern path inside a real repo, an escaped quote, an unterminated quote, and a stored list that is already full.
- [ ] AC2 — Collect: touched-path detection gets a version that is part of the persisted rules key, beside the exclusion fingerprint (src/collect/mod.rs:626, src/collect/scope.rs:113). On the next successful non-dry collect, otherwise-eligible sessions stored with the old key are fully re-counted, and their ranked touched list is delivered through the existing upload format, including metadata-only uploads for fully uploaded sessions (src/collect/mod.rs:744, 824, 887). Existing turns and upload checkpoints stay unchanged; server union behavior stays (src/store/sessions.rs:168). Cost: one full counting pass over every eligible session source, once. Tests: an old-key state is re-counted and delivered once; a following unchanged run delivers nothing again.
- [ ] AC3 — Extract system text: skip standalone completion or status reports and incidental changing counts or lists (a review, test or check passing, a PR or task's progress). Keep supported facts, gotchas, constraints, procedures and decisions with future value, including time-bounded knowledge (valid_from/valid_until). From a review or test, extract the knowledge it established, not its pass/fail status. The session summary may still record progress and open work. The example answer and all other rules stay.
- [ ] AC4 — Extract system text: in generated summaries, titles and bodies, never infer anyone's name or pronouns. Use an established name or role, or neutral "they" when pronouns are unknown; pronouns the session states may be kept. Quotes stay verbatim.
- [ ] AC5 — `cargo test -j 2 -- --test-threads=2`, `cargo clippy --all-targets -j 2 -- -D warnings`, `cargo fmt --check` green; prompt-text tests updated where they pin EXTRACT_SYSTEM.

## Must not change
- Quote checks, judge, scope rules in EXTRACT_REPO_RULES, and job ordering.
- A path the exclusion rules exclude stays excluded.

## Out of scope
- Re-filing records already stored with the wrong scope (the owner can edit them in the web view).
- Paths mentioned only in user or assistant text.

## Changes after build
- A quoted literal never spans a line (a newline ends it unterminated): a literal path with a line break in it is not a real path, and one apostrophe in a comment must not swallow later literals. AC1 reads "unterminated adds nothing" with this single-line meaning.
- check: embedded `*** Begin Patch` ... `*** End Patch` bodies (code-mode scripts, shell heredocs) are cut before the literal scan, so a path written inside a patch body is not a candidate (AC1's apply_patch exception). The shell lexer's own behavior is unchanged.
- check: added the fixture for a stored list that is already full (a quoted repo found after 20 repos were stored: outgoing list stays at 20, server union appends).
