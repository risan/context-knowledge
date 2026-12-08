Two **Minor** contract gaps remain; no Blocker or Major findings.

1. **Minor — Whitespace before `/*` bypasses R1 validation.** At [src/repo.rs:56](/home/risan/code/context-knowledge/.claude/worktrees/collect-scope-progress/src/repo.rs:56), `github.com/acme /*` loses its suffix before validation. `split_canonical` then trims the trailing space, accepting it as `github.com/acme/*`. R1 requires rejecting this internal whitespace.
   
   **Fix:** Validate whitespace on the full entry before removing `/*`. Add rejection cases for spaces and tabs before the suffix under both config keys, asserting entry text and config path in the error.

2. **Minor — Terminal shrink can leave progress rows behind.** [src/collect/progress.rs:93](/home/risan/code/context-knowledge/.claude/worktrees/collect-scope-progress/src/collect/progress.rs:93) truncates the next render, but on terminals that reflow during resize, an already displayed line can wrap when narrowed. Rendering and [clearing at line 58](/home/risan/code/context-knowledge/.claude/worktrees/collect-scope-progress/src/collect/progress.rs:58) erase only the current row, leaving earlier wrapped rows above the summary or error. This misses R6’s single-line/clearing guarantee.
   
   **Fix:** Track the previous rendered extent and erase its wrapped rows after a shrink, including when clearing without another render. Add a wide-to-narrow terminal-screen assertion; the fixed-width PTY test cannot detect this.

Read the full requested diff and checked R1–R8, AC1–AC10, and the Must-not-change constraints. No additional scope/privacy, stdout, upload-state, report-delivery, or ioctl memory-safety issue found. Tests and checks were not rerun; the 1166-pass result comes from the reports.

VERDICT: fix first