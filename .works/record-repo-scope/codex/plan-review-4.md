Verified against `main @ 06d2154`. No push-backs remain to adjudicate, and I found no new Blocker or Major issues.

1. **NEW — Minor — material:behavior — S2 `input_candidates`, propagated through S4.**  
   The shared helper joins both `command` and `cmd` arrays for every harness. R1 permits joining specifically **Codex `command` arrays**. Applying it universally can invent a relative-path reference: Claude input `{"cmd":["cd","../b"]}` becomes a command naming repo b, although neither string independently contributes that path under R1.

   This concerns the structured inputs at [claude.rs:403](/home/risan/code/context-knowledge/src/collect/claude.rs:403), [omp.rs:461](/home/risan/code/context-knowledge/src/collect/omp.rs:461), and the Codex arguments boundary at [codex.rs:385](/home/risan/code/context-knowledge/src/collect/codex.rs:385).

   **Fix:** restrict array joining to Codex’s `command` field, using an explicit parsing mode or Codex-specific wrapper. Recurse through other arrays under the ordinary value rules. Add a paired test showing the Codex array contributes `../b` while the non-Codex array does not. This aligns implementation with R1; no product escalation is needed.

The separate count checkpoint, acceptance-based delivery state, transactional union, offered-list snapshot, and per-scope candidate filtering are otherwise sound. No files changed; no tests or network calls ran.

**Verdict: correct S2’s array handling before implementation; no broader redesign is needed.**

