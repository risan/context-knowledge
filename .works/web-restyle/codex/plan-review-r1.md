Verified against `b821974`. Two findings need fixing; neither changes the brief’s settled product behavior.

1. **Major · material:behavior — The failed correction will lose Retry during capture.**

   **Plan:** S1, `seed_demo` item 5; S8 capture procedure.

   **Evidence:** [`fail_step`](/home/risan/code/context-knowledge/src/store/jobs.rs:1494) schedules automatic retry; the first backoff is 60 seconds ([jobs.rs:214](/home/risan/code/context-knowledge/src/store/jobs.rs:214)). The server runs its ticker regardless of whether providers exist ([server/mod.rs:324](/home/risan/code/context-knowledge/src/server/mod.rs:324)), and that ticker changes eligible failed jobs to pending ([jobs.rs:1280](/home/risan/code/context-knowledge/src/store/jobs.rs:1280)). Retry renders only while failed ([view.rs:424](/home/risan/code/context-knowledge/src/web/view.rs:424)).

   The immediate fixture test can pass, while screenshots taken minutes later omit the required populated failure and Retry state.

   **Fix:** Seed a durable failure through six claim/fail cycles, advancing logical time through the backoffs until automatic retries are exhausted. Assert `state == Failed` and `retry_at == None`, plus persistence after a later `job_tick`. Keep production retry behavior unchanged.

2. **Major · material:behavior — Separately reseeding does not preserve the same screenshot fixture.**

   **Plan:** S1 fixture construction; S8 steps 1–2.

   **Evidence:** Store creation generates random IDs ([records.rs:324](/home/risan/code/context-knowledge/src/store/records.rs:324)); create and version writes take the current clock internally ([records.rs:420](/home/risan/code/context-knowledge/src/store/records.rs:420), [records.rs:444](/home/risan/code/context-knowledge/src/store/records.rs:444)). Browse orders by `updated_at DESC, id` ([web.rs:130](/home/risan/code/context-knowledge/src/store/web.rs:130)), while the clock rounds to whole seconds ([model.rs:241](/home/risan/code/context-knowledge/src/model.rs:241)).

   Consequently, fresh before/after seeds can change row order and which 50 records appear on page one. Disabling embeddings does not remove this variation. That weakens visual comparison and misses AC5’s explicit same-fixture requirement.

   **Fix:** Seed once, close all database handles, and preserve an offline database snapshot and its URL manifest. Serve separate copies of that snapshot for before and after captures. Retain the separate exactly-50-row weight probe.

The layout split, caller coverage, sibling GET forms, hidden-field preservation, and whitespace rules are otherwise well grounded in the current source. No files changed; no tests, services, or network calls ran.

**Verdict: Not safe to implement as-is; fix the durable failure fixture and shared screenshot snapshot first.**