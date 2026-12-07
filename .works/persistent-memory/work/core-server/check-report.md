# Core server, store and agent CLI — check

Status: fixed
Diff: main...ef5b9d59577efe9262af2a42ec269745a03a0d1d
Contract: brief.md d27a1ff6f35e0585d2e6bdbbae50285c9a481efa, plan.md fad1f8ea9e51c532b691ff566be8cae3096d72b6
Suite: `cd <worktree> && timeout 30m unshare -Urpf --mount-proc bash -c 'cargo fmt --check && cargo clippy -j 2 --all-targets -- -D warnings && cargo test -j 2 -- --test-threads=2'` → exit 0; every binary "test result: ok.", 188 passed, 0 failed at ef5b9d5 (rerun by the orchestrator; lib 108, cli_basics 2, cli_edit 10, cli_read 22, cli_write 21, owner 10, server_api 15). The first run at 169e833 was red: cli_edit had 2 failures, because the zombie sleeper is never reaped when cargo is the namespace's pid 1. Fixed in 578af37.
Run: inside `unshare -Urpf --mount-proc` with a temp HOME/XDG at 63cb1dc: `ck device add runcheck --db <tmp>` → token; `ck serve --listen 127.0.0.1:0 --db <tmp>` → `listening on http://127.0.0.1:45743`; `ck add --kind fact --title "Kafka retention policy" …` → `w8e8ndz5fe v1 [unverified] global Kafka retention policy` (stderr: not a git repository; record scoped global); `ck search kafka retention` → 1 line, exit 0; a search with no hit → exit 1; `ck get w8e8ndz5fe --json` → full RecordView with a client source, exit 0; `kill <pid>` → server exit 0; then `ck status` → exit 2 `cannot reach ck server at http://127.0.0.1:45743`.
Verify: 5 rounds, Claude Opus + Codex sol (high, read-only). r1–r3 by qa-verifier (full pass, then re-verifies); r4–r5 by the orchestrator, scoped to the repo-identity fix. r4 found two Unicode cases (İ length growth past 300 bytes, final-sigma folding with and without `.git`), fixed in ef5b9d5. r5: "VERDICT: resolved" — no Blocker, Major or Minor findings.

## Fixed
- 578af37 — editor group-kill tests treat a zombie sleeper as gone. Under the required `bash -c '… && cargo test'`, bash execs cargo as pid 1, and cargo never reaps orphans.
- 1e03965 — the harness kills process groups with `libc::killpg` after a checked `pid_t` conversion, and refuses group ≤ 1.
- 43565a0 — C7 empty sections: `sources: none`, `conflict with: no linked record`.
- d665f04 — `ck link` checks the target ID format before any request (D21).
- 42fe52c — CLI errors print on one line (D22). A failed response-body read now names the server URL (R9).
- 26adeb9 — `server::serve` validates the listen list itself (D14). Admin `--db` still requires an explicit `--config` to exist and parse (C8).
- b107366 — tests only: the S4/S7 ranking tests now exercise the keyword tiers and the repo boost (they had been hitting exact-title matches). The link-replacement and older-version tests are stronger.
- 0e377e9 — `canonical_identity` strips every trailing `.git`, so it is idempotent across client, route and store (R4/AC3).
- 8a9f397 — `run_tty` uses one deadline from spawn. It kills and reaps the pty child's group on every failure path, and the drain is capped at 2 s.
- 63cb1dc — known-host path case folding now runs before `.git` stripping (`X.GIT`).
- ef5b9d5 — that folding is ASCII-only (these hosts allow only ASCII names), so a second pass never grows or changes an identity (Codex r4). The search regression test mirrors the real three-pass write and two-pass search. Re-verified by r5.

## Pushed back
- r1 #1 (Major), the stdin part of the harness deadlines: owner-password payloads are under 100 bytes, below the pipe buffer, and the handle is dropped right after `write_all`. Conceded by Codex (r2). The run_tty part was accepted and fixed in 8a9f397.
- r1 #3 (Minor): the repo unit tests inherit the runner's git config. S2 specifies a temp HOME for setup, Tests forbids `set_var`, and AC3 is covered with isolation through the binary. Conceded by Codex (r3).
- r1 #3, cli_basics without the harness: `--version`/`--bogus` cannot block. Conceded by Codex (r2).
- r1 #4 (Minor), `.git.git` not being idempotent: we argued the add and search paths agree. Codex showed that the store canonicalizes a second time. Conceded by us and fixed (0e377e9, 63cb1dc).

## Open
- Minor — escalation on a plan deviation, not a defect: D11/S1 said "strip one trailing `.git`". Repo identity now strips every trailing `.git`, which idempotence needs. As a consequence, a remote whose real repo name ends in `.git` (for example `X.git.git`) gets the same identity as `X` on that host. This is recorded under `## Changes after build`. The owner should confirm it; it does not block the PR.
