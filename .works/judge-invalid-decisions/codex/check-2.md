No new findings. Both Minor findings are closed.

- `src/store/jobs.rs:4463`: duplicate S handles anywhere in the batch fail the uniqueness assertion. The check at line 4471 also rejects a handle borrowed from another finding. Existing assertions remain intact.
- `src/store/jobs.rs:5089`: exact equality now catches losing either the exclusion or nonempty offer. Valid acceptance and fallback still assert retarget removal; fallback retains decision and snapshot checks. Finding 0’s invalid answer keeps the job pending so those assertions inspect persisted progress.

The diff changes only these tests under `#[cfg(test)]` and two `.works/` documents. No production code changed or assertions were weakened. Read-only review; tests were not run.

Verdict: PASS — both fixes close the reported coverage gaps.