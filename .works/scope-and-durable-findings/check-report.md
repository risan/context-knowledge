# Right repo scope, durable findings — check

Status: fixed
Diff: main...b0ec99d6c885e6284f926e337f0d44e0a67bd58c
Contract: brief.md 68bb15114ca837d1b28afbae7966ba5d552d32f0
Suite: `cargo test -j 2 -- --test-threads=2` → 33 suites, 1398 passed, 0 failed (lib: "test result: ok. 1005 passed; 0 failed; 4 ignored"; tests/collect.rs: "ok. 61 passed; 0 failed"); `cargo clippy --all-targets -j 2 -- -D warnings` clean; `cargo fmt --check` clean
Run: temp HOME + temp `ck serve` on an ephemeral port (never 7878): `ck collect --history --dry-run` → "would collect 1 sessions; nothing uploaded"; `ck collect --history` of a Codex fixture whose custom_tool_call input is one JS string → server session_repos = a, jb-admin-api (root-string workdir example), pattern (escaped-quote literal); the home-level `AGENTS.md` probe and an unterminated literal added nothing, a malformed function-call argument string added nothing; after resetting the persisted rules key and touched rows, one run re-delivered the list (metadata-only upload, 0 turns), the next run uploaded nothing
Verify: 2 rounds, Claude Sonnet 5.5 + Codex sol (high) — "PASS — all three findings are resolved within the requested re-verification scope." (each Codex round needed one fresh rerun with an explicit scope note after it answered about an unrelated worktree)

## Fixed
- b0ec99d6c885e6284f926e337f0d44e0a67bd58c — embedded `*** Begin Patch` bodies (code-mode scripts, shell heredocs) are cut before the quoted-path scan (AC1 apply_patch exception); fixture for a stored list that is already full; brief updated under Changes after build (literal is single-line)

## Pushed back
- none

## Open
- Minor — the shell lexer (`command_candidates`) still tokenises `apply_patch` heredoc bodies in a `command`/`cmd` string (a body line such as `+x = "/abs/p";` yields the token `/abs/p;`); this is unchanged pre-existing behavior, not introduced here — informational, no action needed for this branch
- Info — the first full-suite run failed once in tests/providers.rs `descendant_holding_stdin_is_stopped_after_the_answer` (a descendant process still running); it passed alone and in two later full runs, and the diff does not touch providers — flaky under load
