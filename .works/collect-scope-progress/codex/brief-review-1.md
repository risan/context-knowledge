Reviewed against checkout `45f28e1`. No skills, writes, tests, builds, or network commands were used.

1. **Major — R3 does not identify whose repository controls inclusion.**  
   [brief.md:25](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:25) names the chain root’s cwd, then says “its identity,” which could mean the root or current session. Today both include checks use the root; uploaded repo attribution uses the current session. Evidence: [scope.rs:136](/home/risan/code/context-knowledge/src/collect/scope.rs:136), [collect/mod.rs:638](/home/risan/code/context-knowledge/src/collect/mod.rs:638).  
   **Fix:** Say explicitly: “All include alternatives evaluate the chain root’s cwd and identity. Exclusions evaluate the current session and every ancestor. Upload attribution remains per session.” Add cases where only the child matches, only the root matches, and only an intermediate ancestor matches. Qualify AC6’s “acme sessions only” accordingly.

2. **Major — Canonicalizing an owner prefix as a complete repo identity can match the wrong owner.**  
   R1 requires exactly that normalization at [brief.md:23](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:23). However, [repo.rs:34](/home/risan/code/context-knowledge/src/repo.rs:34) repeatedly strips trailing `.git`. Thus `git.example.com/Team.git/*` becomes prefix `git.example.com/Team`, while a repository beneath that owner canonicalizes to `git.example.com/Team.git/Repo`.  
   **Fix:** Specify that owner prefixes preserve `.git` in owner segments while applying the existing host casing, host-specific path casing, and empty-segment normalization. Keep complete repository identity normalization unchanged. Add this example to AC1/AC2.

3. **Major — Accepting identities conflicts with the retained rejection tests.**  
   [brief.md:61](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:61) exempts only `github.com/acme/widgets`. But [config.rs:842](/home/risan/code/context-knowledge/src/config.rs:842) also rejects `relative/path`, and [repo.rs:13](/home/risan/code/context-knowledge/src/repo.rs:13) accepts it as a canonical identity: it requires neither a dotted host nor three components.  
   **Fix:** Define exact include identities using the existing identity grammar and explicitly move `relative/path` to an accepted identity case too. If retaining that rejection is intentional, the brief must instead specify the additional include-only validation rule; a builder should not invent one.

4. **Major — Upload progress counts lack defined semantics.**  
   [brief.md:31](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:31) leaves “sessions done” ambiguous. Candidates exclude unchanged sessions, but can still produce no upload, be refused, or abort partway through. Existing `uploaded_sessions` counts only sessions with newly accepted turns. Evidence: [collect/mod.rs:631](/home/risan/code/context-knowledge/src/collect/mod.rs:631), [collect/mod.rs:760](/home/risan/code/context-knowledge/src/collect/mod.rs:760), [collect/mod.rs:820](/home/risan/code/context-knowledge/src/collect/mod.rs:820).  
   **Fix:** Define `M` as the final candidate count, `N` as candidates whose processing has finished—including refused and zero-upload candidates—and turns as the sum of server-accepted turns. State the zero-candidate and aborted-run display behavior. Preserve the existing summary counters separately.

5. **Major — The throttle can suppress phases required by AC7.**  
   R6 caps updates at roughly ten per second, while [brief.md:43](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:43) requires both scanning and uploading to appear. The sequential flow has no minimum phase duration: [collect/mod.rs:520](/home/risan/code/context-knowledge/src/collect/mod.rs:520), [collect/mod.rs:681](/home/risan/code/context-knowledge/src/collect/mod.rs:681). A small fixture can cross both phases inside one throttle interval.  
   **Fix:** Say: “Phase-entry renders and final clearing are immediate; repeated count updates within a phase are throttled.” Also define whether scanning’s count is per harness or cumulative, and whether it includes unknown-format sessions. Require a fast-run case without timing sleeps.

6. **Major — AC7 cannot establish stderr-only TTY behavior with the existing helper.**  
   The dependency exists, but [tests/common/mod.rs:704](/home/risan/code/context-knowledge/tests/common/mod.rs:704) spawns the command on a PTY and returns one combined output stream. That cannot distinguish stderr progress from stdout progress, or catch an implementation checking stdin/stdout instead of stderr. See [brief.md:33](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:33).  
   **Fix:** Add acceptance cases for stderr attached to a PTY with stdout captured separately, and the reverse arrangement. Assert progress visibility follows stderr alone and captured stdout remains unchanged. Clarify that piping stdout alone does not suppress progress. Extend coverage to dry-run, an actual include walk, and clearing before an error; AC7 currently covers only successful history collection.

7. **Minor — R4’s “skipped first” contradicts unresolved-parent precedence.**  
   [brief.md:26](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:26) says own-job checks happen first. Actually, ancestor resolution fails before any scope decision: [collect/mod.rs:563](/home/risan/code/context-knowledge/src/collect/mod.rs:563). Missing parents, parentless children, and cycles therefore count as `UnresolvedParent`, even if the cwd would otherwise be excluded.  
   **Fix:** Begin R4 with “After successful ancestor resolution…” and add unresolved-parent precedence to Must not change, including unknown-format parents remaining available for chain resolution.

8. **Minor — AC5’s suggested evidence does not prove that no walk ran.**  
   Calling the current walker with no path roots already returns immediately without a limit error: [scope.rs:264](/home/risan/code/context-knowledge/src/collect/scope.rs:264). Consequently, identity-only runs can pass the proposed outcome checks while still invoking the walker. The current lazy, once-per-run behavior is at [collect/mod.rs:583](/home/risan/code/context-knowledge/src/collect/mod.rs:583).  
   **Fix:** Require an observable zero-invocation assertion, including identity-only misses. Add a mixed path/exact/pattern include criterion proving their OR relationship, outside-root worktree inclusion, and preservation of the existing lazy walk, limit, and error handling.

9. **Minor — R5 needs explicit protection and acceptance coverage for identity fallback.**  
   [brief.md:27](/home/risan/code/context-knowledge/.works/collect-scope-progress/brief.md:27) references today’s behavior, but AC6 could pass using only ordinary Git repositories. Today Git detection wins over `repo_hint`; hints remain per header rather than entering the cwd cache; missing-cwd ancestor detection is restricted by include path roots. Evidence: [scope.rs:192](/home/risan/code/context-knowledge/src/collect/scope.rs:192), [scope.rs:213](/home/risan/code/context-knowledge/src/collect/scope.rs:213), [scope.rs:217](/home/risan/code/context-knowledge/src/collect/scope.rs:217).  
   **Fix:** Add these rules to Must not change. Add pattern inclusion/exclusion cases using a Codex hint without a detectable repo, conflicting Git/hint identities, and different hints sharing one cwd. Explicitly preserve missing-cwd behavior when there are no include path roots.

VERDICT: revise

