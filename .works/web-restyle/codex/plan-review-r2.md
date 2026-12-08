Two **NEW Major** findings remain. The earlier retry-exhaustion and shared-snapshot changes are sound in principle; there were no push-backs to revisit.

1. **NEW — Major — `material:behavior`: historical-clock seeding races the running server.**

   **Plan:** S1, `demo_fixture_reaches_every_page_state` and `seed_demo` item 5 ([plan.md:185](/home/risan/code/context-knowledge/.works/web-restyle/plan.md:185), [plan.md:232](/home/risan/code/context-knowledge/.works/web-restyle/plan.md:232)).

   The test starts `TestServer` before seeding. Its ticker runs even without providers ([server/mod.rs:324](/home/risan/code/context-knowledge/src/server/mod.rs:324)). Each historical `claim_step` creates a lease expiring at the supplied past timestamp plus the timeout ([corrections.rs:220](/home/risan/code/context-knowledge/src/store/corrections.rs:220)). If the real-time ticker runs between claim and failure, it releases that already-expired lease ([jobs.rs:1270](/home/risan/code/context-knowledge/src/store/jobs.rs:1270)); `fail_step` then rejects it through `check_lease` ([jobs.rs:1505](/home/risan/code/context-knowledge/src/store/jobs.rs:1505)). This introduces an intermittent S1/full-suite failure.

   **Fix:** Explicitly stop the test server before `seed_demo`, seed and drop database handles, then restart before logging in and asserting. Existing `TestServer::stop` and `restart` support this ([common/mod.rs:253](/home/risan/code/context-knowledge/tests/common/mod.rs:253), [common/mod.rs:299](/home/risan/code/context-knowledge/tests/common/mod.rs:299)).

2. **NEW — Major — `material:behavior`: the two capture servers need separate browser cookie storage.**

   **Plan:** S8 items 3–4 ([plan.md:330](/home/risan/code/context-knowledge/.works/web-restyle/plan.md:330)).

   Both servers use `127.0.0.1`, with different ports. Cookies are not isolated by port: both logins set the same `ck_session` cookie with `Path=/` ([auth.rs:255](/home/risan/code/context-knowledge/src/web/auth.rs:255)). In one browser context, logging into the second server overwrites the first server’s cookie. That token exists only in the second database, so subsequent authenticated requests to the first server redirect to login ([auth.rs:134](/home/risan/code/context-knowledge/src/web/auth.rs:134)). Following the capture procedure literally therefore breaks authenticated before/after navigation.

   **Fix:** Specify two isolated browser contexts/profiles with independent cookie stores. Alternatively, capture each server completely in sequence, clearing cookies and logging in before each capture set. Assert the expected authenticated page before saving each screenshot.

The layout split, form preservation, escaping contracts and whitespace rules otherwise align with the current checkout. Review was read-only; no tests or servers were run and no files changed.

**Verdict: Not safe to implement as-is; fix the S1 ticker race and specify browser-session isolation in S8 first.**