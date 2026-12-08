# Web login refused as "request from another site" in Chrome/Edge

Status: ready
Type: bug
Route: quick-change — one response header value plus its test; the cause is reproduced
Next: build

## Request
Owner, 2026-12-09, logging in at http://localhost:7878 from Windows Chrome/Edge (WSL server): "Got this message: request from another site refused".

## Goal
The owner can log in and submit every web form from a normal browser, while cross-site form posts stay refused.

## Target
- `src/web/mod.rs:159-160` sets `Referrer-Policy: no-referrer` on every web response. With that policy, Chromium sends `Origin: null` on same-site form posts. `src/web/auth.rs::origin_allowed` refuses `null` (no `://`), so `/login` and every session form post answer 403 "request from another site refused".
- Reproduction: `curl -X POST -H 'Origin: null' -H 'Content-Type: application/x-www-form-urlencoded' --data password=x http://localhost:7878/login` → 403 "request from another site refused"; same with `Origin: http://localhost:7878` → reaches the password check.

## Acceptance criteria
- AC1 Web responses carry `Referrer-Policy: same-origin` (the browser sends its real Origin on same-origin posts and still sends no referrer to other sites); `tests/web.rs:239` asserts the new value.
- AC2 Regression: the origin check still refuses `Origin: null` and a foreign origin, and accepts a matching origin or a missing Origin (existing tests keep passing; add a case for `null` if none exists).
- AC3 The other security headers (CSP incl. `form-action 'self'`, `X-Frame-Options`, `nosniff`, `no-store`) are unchanged.
