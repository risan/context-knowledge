Checked against checkout `b821974`. The scope design is solid: it preserves ancestor resolution, exclusion precedence, root-based inclusion, per-session attribution, and lazy walking. Upload progress also leaves checkpointing and report delivery in their existing positions.

1. **Major — material:behavior — D5, S6 rendering, S8 terminal tests.**  
   **Code:** [tests/common/mod.rs:687](/home/risan/code/context-knowledge/tests/common/mod.rs:687), [Cargo.toml:24](/home/risan/code/context-knowledge/Cargo.toml:24).  
   “Under ~50 characters” does not prevent wrapping. The proposed walk message is 43 characters and wraps in a 40-column pane. Subsequent `\r` and `ESC[K` affect only the current row, leaving previous progress text behind and breaking the single-line/clear requirements. All proposed PTY tests use the helper’s fixed 80-column terminal, so they miss this.  
   **Fix:** revise D5 to fit renders within the actual stderr terminal width, reserving the final column to avoid autowrap. Existing `libc` can query the width without another dependency. Add deterministic narrow-width rendering tests and a configurable-width PTY case.

2. **Minor — material:behavior — S8, `CollectHome::ck_tty` construction.**  
   **Code:** [tests/common/mod.rs:616](/home/risan/code/context-knowledge/tests/common/mod.rs:616), [tests/common/mod.rs:678](/home/risan/code/context-knowledge/tests/common/mod.rs:678).  
   The specified `run_tty(..., &env, ...)` call does not type-check when `env` comes from `test_env`: that returns `Vec<(String, String)>`, while `run_tty` accepts `&[(&str, &str)]`.  
   **Fix:** specify building the owned environment first, then collecting borrowed `(key.as_str(), value.as_str())` pairs for the call.

3. **Minor — nonmaterial — S9, progress documentation.**  
   **Code:** [README.md:337](/home/risan/code/context-knowledge/README.md:337), [src/cli/collect_commands.rs:58](/home/risan/code/context-knowledge/src/cli/collect_commands.rs:58).  
   “Pipes and files get no progress output” is ambiguous and suggests redirecting stdout disables progress, contrary to R6 and AC8a.  
   **Fix:** state explicitly: progress appears whenever **stderr** is a terminal, including when stdout is redirected; redirecting stderr disables it.

Read-only review only; no tests run or files changed. These are plan fixes within the settled brief; no product escalation is needed.

**Verdict: not safe to implement as-is; fix narrow-terminal rendering and its coverage, correct the S8 environment conversion, and clarify S9.**