Verified against the current checkout, `06d2154`. No push-backs remain to re-argue; the earlier fixes are reflected in the amended plan.

1. **NEW — Major — `material:behavior`: Calls uploaded after the count pass can remain uncounted indefinitely.**

   **Plan:** D4–D5; S8 `run`; S9 candidate selection.  
   **Code:** [src/collect/mod.rs:661](/home/risan/code/context-knowledge/src/collect/mod.rs:661), [src/collect/mod.rs:730](/home/risan/code/context-knowledge/src/collect/mod.rs:730), [src/collect/mod.rs:846](/home/risan/code/context-knowledge/src/collect/mod.rs:846).

   The count pass and upload loop read the live source independently. In a multi-chunk session, a call touching repository B can arrive after counting finishes but before a later upload read. The upload loop consumes that call, advances its checkpoint, and marks the earlier repository list delivered.

   On the next run, the source end equals the **upload** position, and `touched_current` returns true because delivery succeeded under the same rules. Neither candidate-selection condition notices that the **count** position is behind. B remains absent until another source or exclusion change triggers collection, violating R3.

   **Fix:** Candidate selection must also compare the saved count position with `found.end`, independently of delivery and upload position. A lagging count checkpoint must trigger counting and any required metadata delivery.

   Add a deterministic regression: append B during the first intercepted upload of a multi-chunk source; let subsequent upload reads consume it; verify the next collect counts B, delivers the refreshed list without resending turns, matches one-run ranking, and sends nothing on the following unchanged run.

The server union and timestamp design, shared snapshot-based parsing, and scope-specific dedupe changes look sound. No product-behavior escalation is needed for this finding. No files were modified and no tests were run.

**Verdict: Not safe to implement as-is; fix the count-checkpoint candidate-selection race and add its regression first.**

