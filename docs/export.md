# Export format

`ck export <dir>` writes the whole record store as Markdown. `ck import <dir>`
rebuilds a `ck` store from it, with the same IDs, versions, statuses, sources,
links, validity windows, archived state and version history. The import needs no
network and no running server.

The directory is a ck-owned export: `ck` rewrites `records/` and `history/` and
deletes stale files there, and touches nothing else. Run it on the server host
against the database file (`--db` or `--config`), as `ck device add` does.

## Layout

```
ck-export.toml                 marks a ck export; format = 1
records/.gitattributes         tells Git to store these files byte for byte
history/.gitattributes
records/global/                current version of each global record
records/repos/<host>/<path>/   current version of each repository-scoped record
history/<id>/0001.md           earlier versions, one file per version
```

A record file is named `<title-slug>-<id>.md` (or `<id>.md` when the title has no
usable characters). The scope is cosmetic for browsing; the front matter is what
import reads. A history path never moves when a record changes title or scope.

Archived records are written like the others, with `status = "archived"`.

## File format

Each file is one full version snapshot: a TOML header between `+++` lines, then
the body. The header keys, in output order:

| Key | Meaning |
|---|---|
| `id` | the record ID |
| `version` | this version's number, starting at 1 |
| `kind`, `title`, `scope` | the record's content |
| `status` | `unverified`, `confirmed`, `outdated`, `conflict` or `archived` |
| `aliases` | search aliases |
| `valid_from`, `valid_until` | the validity window, when set |
| `created_at` | the record's creation time; record files only |
| `updated_at` | when this version was saved |
| `action` | `add`, `edit`, `confirm`, `restore`, `link` or `extract` |
| `device` | the device that saved it, when known |
| `restored_from` | the version a restore copied, when it is a restore |
| `links` | typed links to other record IDs |
| `sources` | the evidence: client, owner, session quotes, repo checks |

The body is everything after the closing `+++` line, with one trailing newline
removed. Import normalizes it the way `ck edit` does, so a hand edit and a stored
record are handled the same way.

Front-matter values that contain a newline (a quote or an owner note) are
serialized as multi-line TOML strings, so the header can itself contain a `+++`
line; the header ends at the first `+++` line whose preceding text parses as
TOML. Unknown keys are refused everywhere rather than dropped.

## What import checks

Before opening or writing the target database, import scans the whole directory
and lists every problem:

- `ck-export.toml` is present and declares `format = 1`.
- Every record file is UTF-8, parses, has a valid ID and `created_at`, and its
  file name ends with its ID.
- No two record files claim the same ID.
- Earlier versions are exactly `1..current - 1`; a gap or a version that is not
  earlier than the current one is listed.
- Every history directory belongs to a record file in the import.
- Link targets name records in the same import; link types pass the store's own
  check, and the stored type is the trimmed one (`ck link` writes the same).
- File names under the import are UTF-8.
- Symbolic links are not imported.

Any problem means nothing is written. With `--replace`, the old store stays
recoverable until the import transaction commits: a failure rolls back to it.

Search indexes, aliases, links and (later) vectors are rebuilt from the imported
records; they are derived data and are never exported. A replace also resets
unfinished extraction work whose cached judgments were made against the replaced
record versions, so the worker judges the imported content again.
