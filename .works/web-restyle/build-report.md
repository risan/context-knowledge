# Build report — dense, easy-to-navigate web pages

Status: complete

Contract: `.works/web-restyle/brief.md`
Plan: `.works/web-restyle/plan.md`

## S1 — Fixture, demo seeder and page-weight probe [AC5, AC6, support]

Files:
- `tests/web_demo.rs` (new): `demo_fixture_reaches_every_page_state`, the
  `#[ignore]` `seed_web_demo` and `records_page_weight` tests.

Tests added:
- `demo_fixture_reaches_every_page_state` — seeds the full synthetic fixture and
  asserts Next paging, search, the failed correction's Retry after a 30-day
  tick, four History version links, the indented body line, both link
  directions, the conflict panel, the diff, the edit page, the run index, the
  run report (revert form, blocked "changed since the run" change, diff link)
  and the 400 error page.
- `seed_web_demo` (`#[ignore]`) — writes the isolated demo directory.
- `records_page_weight` (`#[ignore]`) — prints the 50-row `/records` body size.

Page weight before (`N`): **17,896 bytes**.
`git diff --quiet b821974 HEAD -- src/web` → `web-at-baseline` (S1 changed no
`src/` file). Branch base commit: `b821974`.

Deviations from the plan:
- `Demo` also carries `target` and `back_link` (the two related-record ids). The
  plan's marker check needs those ids, and the plan's field list did not expose
  them; the other fields are as specified.

## S2 — Stylesheet and self-contained pages [AC2, R1, R6, R7]

Files:
- `src/web/view.rs`: `STYLE` replaced with the plan's stylesheet verbatim
  (5,810 UTF-8 bytes).
- `src/web/view.rs` tests: `stylesheet_is_small_and_self_contained` (new),
  `stylesheet_keeps_whitespace_focus_and_narrow_layout` (new).
- `tests/web.rs`: `every_page_is_self_contained` (new).

`STYLE.len()`: **5,810 bytes**.

Deviations: none.

## S3 — Top bar, sections and breadcrumbs [AC3, R2]

Files:
- `src/web/view.rs`: `Section` enum, `top_bar`, `crumbs`, `document`,
  `layout(title, session, section, notice, body)`, `plain_layout`; crumbs added
  to `record_body`, `diff_body`, `edit_body`, `consolidation_report`; the two
  "Back to the record" paragraphs removed.
- Callers updated to the new layout: `src/web/records.rs`, `src/web/actions.rs`,
  `src/web/consolidation.rs`, `src/web/auth.rs`, `src/web/mod.rs`.
- `tests/web.rs`: `content_pages_mark_their_section_in_the_top_bar`,
  `detail_pages_link_back_to_their_list`,
  `login_and_error_pages_have_no_top_bar` (new).

Deviations:
- `login_and_error_pages_have_no_top_bar` checks `aria-current=` (the markup
  attribute) rather than the bare text `aria-current`: the mandated stylesheet
  contains the selector `[aria-current]` inline on every page, so the literal
  string appears even on login/error. The intent — no marked section — is kept.
- The diff/edit crumb assertion checks the full breadcrumb (Records / link to
  the record / diff or edit) that the markup contract specifies.

## S4 — Records list toolbar and table [AC4, R3]

Files:
- `src/web/view.rs`: `list_page` per the markup contract; new `count_text`.
- `tests/web.rs`: new helpers `between` and `escaped`; tests
  `records_toolbar_holds_the_two_sibling_get_forms`,
  `list_rows_link_titles_and_keep_the_full_text_in_title`,
  `list_shows_how_many_rows_and_which_page` (new).

Existing tests changed: none.

Deviations: none.

## S5 — Record detail layout [R4]

Files:
- `src/web/view.rs`: `record_body` rebuilt as a two-column `.detail` (main column
  first, `aside` second), `correction_form` now holds the Body panel (check /
  line-number / text columns, then title checkbox, note and Mark inaccurate),
  `related_rows` wraps linked ids in `code`, and empty links directions show
  `p class="muted"` "None.".
- `tests/web.rs`: `record_page_groups_details_actions_and_marks_lines_in_the_body`
  and `body_whitespace_survives_in_record_conflict_and_diff_views` (new).

Existing tests changed: none. The existing restore, confirm, stale-action,
escaping, link-direction, history and correction-form tests still pass
unchanged.

Deviations: none.

## S6 — Diff, edit, consolidation, login and error pages [R5]

Files:
- `src/web/view.rs`: `diff_body` and `change_list` wrap their sections in
  panels; `edit_body` uses a `.fields` form with the body textarea at 16 rows
  and a `.submit` row; `consolidation_list` wraps Schedules and Runs in panels
  and marks the Runs table `list`; `consolidation_report` puts the whole-run
  revert in the Changes head, wraps changes/gaps/checks/conflicts/notes in
  panels, and marks check ids and repos `code`; `login_form` and `error_body`
  use panels.
- `tests/web.rs`: `other_pages_use_panels` (new).

Existing tests changed: none. `web_run_page_shows_unfinished_sweeps` and
`a_run_with_only_open_checks_offers_the_whole_run_revert` still pass unchanged.

Deviations: none.

## S7 — Gate and page weight after [AC1, AC2, AC6]

Page weight:
- before (`N`, S1, baseline `b821974`): **17,896 bytes**
- after (`M`, branch): **27,517 bytes**
- `M / N` = **1.5377** — pass (`M ≤ N × 1.75`, limit 31,318 bytes)
- `STYLE.len()`: **5,810 bytes** (limit 8,192)

Gate:
- `cargo fmt --check`: pass
- `cargo clippy -j 2 --all-targets -- -D warnings`: pass
- `cargo test -j 2 -- --test-threads=2`: **1,146 passed, 0 failed, 6 ignored**
  (805 lib, 51 web, 1 web_demo plus 2 ignored in web_demo, and the remaining
  CLI/integration targets).

Existing tests and helpers changed: **none**. `tests/common/web.rs` and every
pre-existing test are untouched; the new helpers `between` and `escaped` are
additions to `tests/web.rs`.

Deviations: the S7 uncommitted tree also contains `cargo fmt` reflow and three
`clippy::useless_format` fixes in the tests added by this build (no existing
test was changed).

## S8 — Screenshots and browser checklist (orchestrator)
Snapshot seeded once with the S1 code (`b983d12` after rebase onto `06d2154`), served as two copies: before binary on 7979, branch binary on 7980; headless Chromium (Playwright 1.63) at 1440×900, one browser context per server; port 7878 never used. Every authenticated capture checked for its expected `h1` (no redirect to `/login`).

Check-phase fix found here: in the list and search tables, auto layout gave almost all width to Scope and cut titles to a few letters ("Release ..."), the risk the plan named for D6. `td[title]` now has `width: 40%` next to `max-width: 0`; pinned in `stylesheet_keeps_whitespace_focus_and_narrow_layout`. Recaptured after the fix.

Checklist (after captures):
- Sticky table header: pass (`th` computed `position: sticky`; scrolled capture shows the header pinned).
- Row hover: pass (hover capture shows the row tint).
- Real ellipsis with `title` tooltip: pass (computed `text-overflow: ellipsis`, `scrollWidth > clientWidth` on the first three cut cells; titles readable after the width fix).
- Tab focus visible: pass (focus capture shows the 2px blue outline on the toolbar controls).
- Body, conflict and diff whitespace: pass (indented steps, the 4-space line, blank numbered lines 4 and 7, the 400- and 192-character lines wrap fully, no clipping).
- Record page checkboxes in their own narrow column, body reads as numbered text: pass.
- 1024×900: the record aside sits below the main column: pass.
- R1 tolerances (computed): body and `td` 13px; `td` padding 4px 8px; top bar 40px; `main` 1440px (full width); ids and scopes in the monospace stack; badges radius 2px, panels 3px.
- Console: one `console.error` per server, the error page's own 400 response (same before and after); no `pageerror`.
