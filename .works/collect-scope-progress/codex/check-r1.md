No Blocker or Major found. Two Minor findings remain:

1. **Minor — discovery tests allow progress to regress to an end-only count.**  
   **Plan:** S7 / D8; R6 requires counts during discovery.  
   **Locations:** `src/collect/claude.rs:678`, `src/collect/codex.rs:732`, `src/collect/omp.rs:749`, `src/collect/opencode.rs:875`.  
   Each two-session fixture accepts `counts == [2]`: monotonicity passes vacuously and the final count matches. Moving callbacks to the end of discovery would therefore pass all four tests while removing incremental scanning progress. The current callbacks are correctly placed; the tests insufficiently protect them.  
   **Fix:** Assert the complete sequence `[1, 2]` in each fixture, and strengthen S7’s test specification accordingly.

2. **Minor — PTY scripts omit the executable quoting explicitly required by S8.**  
   **Location:** `tests/collect.rs:1876`, repeated throughout the new PTY cases.  
   Scripts invoke `$CK` unquoted. A checkout or Cargo target directory containing spaces causes shell word splitting, so these tests fail before exercising collection. This is an unjustified deviation from the planned `"$CK"` invocation.  
   **Fix:** Quote the executable in every script, for example `r#""$CK" collect --history >out </dev/null"#`.

The documented adjustments—collapsed conditional, stronger dry-run equality assertion, and `RefCell` test plumbing—are justified. I found no additional production scope creep or missing operational step: this change introduces no deployment ordering, backfill, schema, or rollback requirement.

Review was read-only. I did not rerun tests or independently verify the build report’s gate results.

**Verdict: The implementation delivers the planned production behavior; resolve the two Minor test issues before final sign-off.**