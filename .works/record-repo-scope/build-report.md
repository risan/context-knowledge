# Build report — file each extracted record under the repository it is about

Branch `feat/record-repo-scope`, built from `main @ 06d2154` per the plan.
Contract: `brief.md`; build order: `plan.md`.

## Dependency re-check (before S1)

Checked on the base (`main @ 06d2154`) as the plan asks: all names the plan
relies on from the merged collect-scope-progress change are present.
`crate::repo::matches_owner(identity, prefix)` (`src/repo.rs:71`),
`ScopeRules { exclude_owners, include_repos, include_owners, .. }` with the
identity exclusion inside `ScopeRules::decide` (`src/collect/scope.rs:135-142`),
`CollectConfig { include_repos, include_owners, exclude_owners, .. }`,
`collect::run(options, paths, config, client, now, progress)` (`src/collect/mod.rs:521`),
`upload_line`, and `discover_harness(.., on_session)`. No rename was needed.

R10 (rollout) was not executed: no server, config or database outside this
worktree was touched.

## Steps

- **S1** `src/extract/prompt.rs`: added `disabled_prompt_is_byte_for_byte_today`
  pinning the disabled context and prompt bytes. No production change.
- **S2** `src/collect/touched.rs` (new), `src/collect/mod.rs` (`pub mod touched;`):
  the path-candidate grammar (JSON values, command lexer, Codex command array,
  encoded arguments, apply_patch headers), `resolve` and `lexical`. Tests: the
  nine grammar tests named in the plan.
- **S3** `src/collect/touched.rs`, `src/api.rs` (`MAX_TOUCHED_REPOS = 20`):
  `Touched`/`TouchedRepo`, `add_call` (one reference per repo per call) and
  `ranked` (own first, then refs desc, first appearance, cap 20). Tests:
  `ranking_puts_own_repo_first_then_refs_then_first_seen`,
  `one_reference_per_repo_per_call`,
  `ranking_skips_excluded_and_caps_at_twenty`, `add_call_reports_change`.
- **S4** `src/collect/{claude,codex,omp,opencode}.rs`, `src/collect/mod.rs`:
  `ToolCall`, `SourceRecord.calls`; each reader attaches candidates at the
  harness envelope only (never results/text). Tests: the per-harness call tests
  named in the plan, including the result/text negatives.
- **S5** `src/collect/scope.rs`: `excludes_identity`, `exclusion_key`, and
  `RepoFinder` (exclusions first, git discovery, cached toplevels/identities).
  Tests: `repo_finder_maps_paths_to_repo_identities`,
  `excludes_identity_matches_repos_and_owner_patterns`,
  `exclusion_key_changes_with_any_exclusion`.
- **S6** `src/collect/state.rs`: `STATE_MIGRATION_2` (`touched`, `touched_repos`),
  `touched`, `touched_current`, `save_touched`. Tests: `touched_round_trips`,
  `version_1_state_file_gains_touched_and_keeps_data`.
- **S7** `src/api.rs` (`SessionUpload.touched_repos`), `src/collect/mod.rs`
  (constructor sets it empty until S8), `src/store/schema.rs` (`MIGRATION_7`),
  `src/store/sessions.rs` (`append_upload`, `merge_touched`, `touched_repos`),
  `src/server/routes.rs` (limit/canonicalise), `src/store/portable.rs`
  (`session_repos` kept). Tests: four store tests and the four
  `tests/session_api.rs` tests named in the plan.
- **S8** `tests/common/proxy.rs` (new `RecordingProxy`), `tests/common/mod.rs`,
  `tests/common/sessions.rs` (`GIT_CEILING_DIRECTORIES`), `src/collect/mod.rs`
  (`clean_records` third value, `count_source`, counting before upload, delivery
  marking, touched list in every upload). Tests:
  `calls_count_only_when_cleaning_left_them_unchanged` plus
  `touched_repos_per_harness`, `touched_repos_respect_exclusions_and_privacy`,
  `touched_list_is_bounded_and_ranked`,
  `ranking_counts_the_whole_source_before_the_first_upload`.
- **S9** `src/collect/mod.rs` (candidate arm for undelivered/lagging touched
  state, D5 metadata-only upload even for an empty list, `forget_touched` test
  helper). Tests: `backfill_delivers_touched_repos_without_resending_turns`,
  `backfill_retries_after_a_server_error`,
  `backfill_skips_deleted_and_excluded_sessions`,
  `backfill_of_a_session_the_server_lost_reuploads_it`,
  `backfill_then_append_ranks_like_one_run`,
  `path_exclusion_added_after_a_failed_upload_is_never_sent`,
  `call_appended_during_upload_is_counted_next_run`,
  `exclusion_added_after_delivery_stops_future_lists`.
- **S10** `src/extract/prompt.rs` (`repos`, `KnownTitle`, `EXTRACT_REPO_RULES`,
  `extract_system`, scoped titles, `covered_turns`, `offered_prefix`),
  `src/extract/mod.rs` (`Progress.offered`), `src/store/jobs.rs`
  (`JobSession.touched`, `offered()`, scoped `claim_titles`, offered-prefix
  claim path). Tests: the four prompt tests and the four jobs tests named in the
  plan.
- **S11** `src/extract/output.rs` (`RawFinding.repo`, `default_scope`,
  `parse_extract_offered`, `parse_extract` ignores `repo`), `src/store/jobs.rs`
  (`parse_step` used by extract and passages). Tests: `repo_choice_table`,
  `default_scope_rule`, `parse_extract_ignores_repo`,
  `submission_uses_the_offered_list_of_its_step`,
  `disabled_session_honors_explicit_global`.
- **S12** `src/store/jobs.rs` (per-finding `candidate_records`, scoped retarget
  offers, `decide`/`build_judge_items` lose the scope argument),
  `src/store/similar.rs` (`job_candidates` keeps same-scope findings only),
  `src/store/portable.rs` (`decide` call; deleted `session_scope`). Tests:
  `findings_match_only_records_of_their_scope`, `judge_candidates_stay_in_scope`,
  `same_title_in_three_scopes_makes_three_records`,
  `job_candidates_stay_in_the_finding_scope`.
- **S13** `tests/extraction.rs`: `multi_repo_session_files_records_under_their_repos`,
  `backfilled_repos_reach_a_job_queued_before_the_backfill`,
  `backfilled_repos_reach_the_first_extraction`. No production change.
- **S14** `README.md` privacy paragraph, `docs/json.md` `touched_repos` example,
  clippy fixes (`src/collect/touched.rs`, `src/store/jobs.rs`,
  `src/store/portable.rs`) and formatting. (The docs edits landed in commit
  `bfda942` because they were staged with S13; `e621c33` holds the clippy
  fixes.)

## Existing tests changed

- `src/store/consolidation/tests.rs::previous_schema_upgrades_with_consolidation_tables`:
  migration slice changed from `MIGRATIONS[..len-1]` to `MIGRATIONS[..5]`. With
  `MIGRATION_7` added, `len-1` also ran `MIGRATION_6` before the test inserted
  generation 3, so the consolidation copy was never exercised. The test targets
  the upgrade into `MIGRATION_6`, so it now starts at the schema before it.
- `src/extract/prompt.rs::oversized_context_is_trimmed_to_the_bound` and
  `extract_prompt_carries_previous_summary_and_titles`: titles became
  `KnownTitle` (types only; assertions unchanged in meaning).
- `src/extract/prompt.rs::disabled_prompt_is_byte_for_byte_today` (new pin):
  `ExtractContext.already_extracted` became `KnownTitle`s and `repos: None`;
  the prompt string literal is unchanged.
- `src/store/jobs.rs` prompt test literals gained `repos: None`; existing
  `decide`/`build_judge_items` test calls dropped the removed scope argument.
- `tests/common/sessions.rs::CollectHome::command`: sets
  `GIT_CEILING_DIRECTORIES` (D13), affecting every collect fixture.
- `src/store/portable.rs::every_table_is_classified`: `session_repos` added to
  the kept tables.

## Deviations from the plan

- **S9 prompt assertion deferred.** `backfill_then_append_ranks_like_one_run`
  asserts the final lists (equal, contain repo B) but not the extraction
  prompt's `session.repos`; that field ships in S10, so it is asserted by the
  S10 prompt/jobs tests and the S13 end-to-end tests instead.
- **S10 first budget load.** The claim builds the first budget context from the
  full offered list rather than `repos = Some(vec![])`. The system text length is
  the same for every `k`; the full list only makes the first budget smaller
  (safe), and `offered_prefix` then shortens to the fitting prefix.
- **S12 coverage.** `final_check_ignores_new_records_of_other_scopes` is not a
  separate test: same-scope candidate filtering is pinned by
  `findings_match_only_records_of_their_scope` and
  `job_candidates_stay_in_the_finding_scope`. `scoped_titles_come_from_earlier_parts_and_completed_jobs`
  exercises `claim_titles` directly (finding scopes and stored-record scopes)
  rather than a two-part job.
- **S9 failure-shape assertions.** A server 500 aborts the run after the first
  session body, so `backfill_retries_after_a_server_error` expects five bodies
  after the retry (not ten in total), and
  `path_exclusion_added_after_a_failed_upload_is_never_sent` asserts only the
  retry bodies (the failed attempt legitimately carried the pre-exclusion list).
- **S8 per-harness assertion** compares the stored identity set plus "own repo
  first", as the plan words it, rather than a full ordered list.

## Final gate

- `CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_INCREMENTAL=0 cargo test -j 2 -- --test-threads=2`:
  **1236 passed, 0 failed, 4 ignored**.
- `CARGO_INCREMENTAL=0 cargo clippy --all-targets -j 2 -- -D warnings`: clean
  (exit 0).
- `cargo fmt --check`: clean.
