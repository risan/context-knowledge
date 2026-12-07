# Scout: context-knowledge — core-server facts

Checked 2026-12-07 on the development machine (WSL2 x86_64) for `plan.md`.
Extends `.works/persistent-memory/scout-context-knowledge.md`; repo still has no code.

## Toolchain
- `rustc 1.100.1`, `cargo 1.100.1`, `clippy 0.1.100`, `rustfmt 1.11.0` installed.
- `git 2.43.0` and `sh` present (tests use both).
- `cargo` 1.100 warns on unused dependencies (`cargo::unused_dependencies`), so a Step adds a crate only when it first uses it.

## Crate versions (crates.io index via `cargo info`, 2026-12-07)
| Crate | Latest | Notes |
|---|---|---|
| rusqlite | 0.43.0 | needs feature `bundled`; pulls libsqlite3-sys 0.40.0 whose `build.rs` passes `-DSQLITE_ENABLE_FTS5` for bundled builds |
| axum | 0.8.9 | path params use `{id}` syntax |
| tokio | 1.54.1 | no default features |
| clap | 4.6.10 | `derive` |
| serde / serde_json | 1.0.229 / 1.0.157 | |
| ureq | 3.6.0 | default features are `rustls` (aws-lc-rs) + `gzip`; `default-features = false, features = ["json"]` gives plain HTTP + JSON |
| jiff | 1.1.0 | feature `serde`; `Date::to_zoned_datetime(TimeZone::UTC)`, `Timestamp::to_zoned_datetime(tz)`, `Timestamp::round(Unit::Second)` returns `Result`, `civil::Time::midnight()` |
| toml | 1.2.3 | `toml::from_str`, `toml::to_string` |
| getrandom | 0.4.4 | `getrandom::fill(&mut [u8])` |
| sha2 | 0.11.3 | `Sha256::digest(bytes)`; iterate bytes for hex (`{:02x}`) |
| tempfile | 3.27.0 | dev-dependency |

## Probes (scratch projects, compiled and run, then discarded)
- A probe with exactly the dependency set in `plan.md` C2 compiled on 1.100.1 and ran:
  - bundled SQLite is `3.54.1`; `CREATE VIRTUAL TABLE ... USING fts5(title, aliases, body, tokenize = 'porter unicode61 remove_diacritics 2')` works; `"deploy"` matches "deploys"/"deploying", `"cafe"` matches "café"; `snippet(records_fts, 2, '', '', '…', 16)` returns body text; `bm25(records_fts, 10.0, 8.0, 1.0)` orders results; `STRICT` tables work.
  - `pragma_update_and_check(None, "journal_mode", "WAL", ...)` returns `wal`.
  - With a second connection holding `BEGIN EXCLUSIVE` on a WAL database: `transaction_with_behavior(TransactionBehavior::Immediate)` fails after the busy timeout with `ErrorCode::DatabaseBusy` ("database is locked"); plain reads still succeed.
  - A garbage file opened as a database fails on the first pragma with `ErrorCode::NotADatabase` ("file is not a database").
  - axum 0.8.9 router with `middleware::from_fn_with_state` auth, `Json`, `Query` (bool params parse from `true`), `Path`; `axum::serve(listener, app).with_graceful_shutdown(fut)` spawned via `IntoFuture` on two listeners, stopped through a `tokio::sync::watch` channel.
  - ureq 3.6: `Agent::config_builder().timeout_connect(..).timeout_global(..).http_status_as_error(false).build().into()`; `.header`, `.query`, `.call()`, `.send_json(..)`, `response.status()`, `response.body_mut().read_json::<T>()`, `.read_to_string()`. A closed local port fails fast with `Error::Io(ConnectionRefused)`.
  - A server bound to `127.0.0.1:P` refuses connections to `127.0.0.2:P` (proves "not all interfaces" in a test).
  - `toml::to_string` of a struct skips `None` fields and writes `Vec<String>` inline; `#[serde(deny_unknown_fields)]` rejects a misspelled key with a message naming it.
- `git -C <dir> remote -v` prints `name\turl (fetch|push)` lines, applies `url.<base>.insteadOf`, works from a subdirectory, exits 0 with no output in a repo without remotes, and exits 128 outside a repo.

## Owner password probes (2026-12-07, after brief Q3)
- `argon2` 0.6.0 (default features `alloc`, `getrandom`, `password-hash`; pulls `password-hash` 0.6.1 and `blake2` 0.11.0): `Argon2::default().hash_password(bytes)` (trait `argon2::PasswordHasher`, salt generated internally) → PHC string `$argon2id$v=19$m=19456,t=2,p=1$…`; `Argon2::default().verify_password(bytes, phc_str)` (trait `PasswordVerifier<str>`) → `Ok` for the right password, `Err` for a wrong one and for a non-PHC string ("invalid encoding"). One verification: 0.36 s in a debug build, 0.02 s with `[profile.dev.package.argon2]` and `[profile.dev.package.blake2]` at `opt-level = 3`.
- `rpassword` 7.5.5: `prompt_password(prompt)` opens `/dev/tty` for both the prompt and the input (`DEFAULT_INPUT_PATH`/`DEFAULT_OUTPUT_PATH`), switches off `ECHO`/`ICANON`/`ISIG`, ends on `\r` or `\n`, maps Ctrl-C to `Interrupted`; it never reads stdin. A child started in a new session (`pre_exec` with `libc::setsid()`; `CommandExt::setsid` is still unstable on 1.100) fails with `No such device or address (os error 6)` even with the password piped on stdin.
- `portable-pty` 0.9.0: `native_pty_system().openpty(PtySize { rows, cols, pixel_width, pixel_height })`, `CommandBuilder::new` / `arg` / `env` / `env_remove` / `env_clear` / `cwd`, `pair.slave.spawn_command(builder)` (does `setsid` + `TIOCSCTTY`, so the pty is the controlling terminal), `pair.master.try_clone_reader()`, `take_writer()`, child `try_wait`/`kill`/`wait`. A probe saw the `owner password: ` prompt on the master, wrote `s3cret\r`, and the child printed the password and exited 0.
- `libc` latest 0.2 is 0.2.191.
- After the prompt appeared on the pty master, `libc::tcgetattr(master.as_raw_fd())` reported `ECHO` cleared on the first 10 ms poll; tests type only after that (rpassword prints the prompt before switching echo off).
