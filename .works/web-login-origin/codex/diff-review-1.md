No Blocker or Major findings. The fix is sound; one Minor evidence gap remains.

1. **Diagnosis: correct.** For ordinary HTML form POSTs, Fetch’s Origin-header rules make `no-referrer` serialize the origin as `null`. With `same-origin`, a same-origin submission retains its real origin. This explains the rejection in [origin_allowed](/home/risan/code/context-knowledge/.claude/worktrees/web-login-origin/src/web/auth.rs:42) and supports the header change.

2. **Privacy: preserved.** `same-origin` suppresses `Referer` on cross-origin requests, including external link navigation. It permits referrers within the same origin. Record text is currently HTML-escaped rather than rendered as clickable Markdown, so it cannot inject a policy override; see [lines_table](/home/risan/code/context-knowledge/.claude/worktrees/web-login-origin/src/web/view.rs:334).

3. **Other flows: no remaining application-specific risk found.** The [outer security middleware](/home/risan/code/context-knowledge/.claude/worktrees/web-login-origin/src/web/mod.rs:208) covers login, logout, record forms, redirects, and error responses. Failed login and edit-validation responses therefore give their retry forms the corrected policy. A same-origin **303 after POST becomes a GET**; it neither replays the POST nor makes the resulting document’s origin opaque. Cross-origin redirect chains or sandboxed documents can still produce opaque origins, but those are absent from these flows and should remain rejected.

4. **Tests: sufficient for the stated ACs by inspection.**
   - AC1: the updated header assertion covers login, authenticated HTML, an error, and a redirect.
   - AC2: the existing [unit test](/home/risan/code/context-knowledge/.claude/worktrees/web-login-origin/src/web/auth.rs:307) already covers matching, missing, foreign, and `null` Origin. Integration coverage also checks foreign-origin rejection and matching-origin acceptance.
   - AC3: the shared header assertions retain CSP, frame protection, `nosniff`, and `no-store`; the production diff changes only Referrer-Policy.

**Minor — browser reproduction evidence is incomplete.** The [brief’s reproduction](/home/risan/code/context-knowledge/.claude/worktrees/web-login-origin/.works/web-login-origin/brief.md:16) manually supplies Origin through curl, demonstrating server behavior rather than browser header generation. The [HTTP test client](/home/risan/code/context-knowledge/.claude/worktrees/web-login-origin/tests/common/web.rs:34) likewise supplies Origin explicitly and disables redirects. Suggested follow-up: record a Chromium/Firefox browser check covering login, a failed-form retry, and submission after a 303. This is non-blocking for the narrow header fix.

Browser behavior was assessed from protocol semantics; no tests, browser checks, network commands, or writes were performed.

VERDICT: ship