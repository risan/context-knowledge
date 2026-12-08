No findings in the fix diff.

- S7: All four discovery tests now assert exactly `[1, 2]`, rejecting an end-only `[2]` callback.
- S8: All nine PTY scripts now invoke `"$CK"`. The Rust escaping correctly supplies shell quotes while preserving arguments and redirections.

No regressions identified by static inspection. Tests were not run, as requested.

Verdict: Both prior Minor findings are addressed; the fixes pass this scoped re-verification.