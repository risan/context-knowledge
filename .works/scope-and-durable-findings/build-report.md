# Right repo scope, durable findings — build

Status: complete
Contract: brief.md
Branch: fix/scope-and-durable-findings in /home/risan/code/context-knowledge/.claude/worktrees/scope-and-durable-findings — base main @ 85c3d7f
Builder: implementer (Claude Sonnet)
Tests: `cargo test -j 2 -- --test-threads=2` → all suites ok (lib: 1004 passed; tests/collect.rs: 60 passed; 0 failed); `cargo clippy --all-targets -j 2 -- -D warnings` clean; `cargo fmt --check` clean

## Steps
- S1 — see `git log` (commit "Count quoted paths in tool-call strings and recount old sessions") — AC1 quoted-path candidates in src/collect/touched.rs; AC2 `DETECTION_VERSION` + `ScopeRules::rules_key()` (src/collect/scope.rs) used as the persisted key in src/collect/mod.rs; unit tests plus integration tests in tests/collect.rs (root-string fixture, home-level probe, pattern path, escaped quote, unterminated quote, full 20 list, old-key re-count delivered once and not repeated)
- S2 — see `git log` (commit "Skip status reports and never guess names or pronouns in extraction") — AC3, AC4 two new rules in EXTRACT_SYSTEM; prompt-text tests; the pinned budget in `disabled_prompt_is_byte_for_byte_today` moved 28780 → 28070 (system text grew by 710 chars)

## Deviations
- Existing unit test `custom_tool_input_follows_the_value_rule` pinned that a JSON-looking root string yields no candidate; it now yields its quoted literal `/x` (the brief's root-string rule), test updated.
- A literal never spans a line (newline ends it unterminated, so an apostrophe in a JS comment cannot swallow later literals); escape sequences stay verbatim in the candidate text. Shell `command`/`cmd` values (and joined Codex command arrays) also get the quoted-literal scan, deduped against the lexer's own candidates.
- Tests were written before the change, but the AC1/AC2 implementation was drafted before they were first run. Red was then checked by disabling the quoted scan and the new key: the three integration tests failed for the stated reasons (no repo from the script string; list without the pattern repo; no re-delivery under an unchanged key). Prompt tests failed before the text was added.
