pub const MIGRATIONS: &[&str] = &[
    MIGRATION_1,
    MIGRATION_2,
    MIGRATION_3,
    MIGRATION_4,
    MIGRATION_5,
    MIGRATION_6,
    MIGRATION_7,
    MIGRATION_8,
];

const MIGRATION_1: &str = r#"
CREATE TABLE records (
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    version INTEGER NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    title_norm TEXT NOT NULL,
    scope TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('unverified', 'confirmed', 'outdated', 'conflict', 'archived')),
    valid_from TEXT,
    valid_until TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;
CREATE INDEX records_title_norm ON records (title_norm);
CREATE INDEX records_scope ON records (scope);

CREATE TABLE record_versions (
    record_id TEXT NOT NULL REFERENCES records (id),
    version INTEGER NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    aliases TEXT NOT NULL,
    scope TEXT NOT NULL,
    status TEXT NOT NULL,
    valid_from TEXT,
    valid_until TEXT,
    sources TEXT NOT NULL,
    links TEXT NOT NULL,
    created_at TEXT NOT NULL,
    device TEXT,
    action TEXT NOT NULL,
    restored_from INTEGER,
    PRIMARY KEY (record_id, version)
) STRICT;

CREATE TABLE record_aliases (
    record_id TEXT NOT NULL REFERENCES records (id),
    alias_norm TEXT NOT NULL,
    PRIMARY KEY (record_id, alias_norm)
) STRICT;
CREATE INDEX record_aliases_norm ON record_aliases (alias_norm);

CREATE TABLE links (
    from_id TEXT NOT NULL REFERENCES records (id),
    link_type TEXT NOT NULL,
    to_id TEXT NOT NULL REFERENCES records (id),
    PRIMARY KEY (from_id, link_type, to_id)
) STRICT;
CREATE INDEX links_to ON links (to_id);

CREATE TABLE devices (
    seq INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    revoked_at TEXT
) STRICT;
CREATE UNIQUE INDEX devices_active_name ON devices (name) WHERE revoked_at IS NULL;

CREATE TABLE owner (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    password_hash TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;

CREATE VIRTUAL TABLE records_fts USING fts5 (
    title, aliases, body,
    tokenize = 'porter unicode61 remove_diacritics 2'
);
"#;

const MIGRATION_2: &str = r#"
CREATE TABLE sessions (
    seq INTEGER PRIMARY KEY,
    harness TEXT NOT NULL CHECK (harness IN ('claude', 'codex', 'omp', 'opencode')),
    native_id TEXT NOT NULL,
    parent_native_id TEXT,
    device TEXT NOT NULL,
    cwd TEXT NOT NULL,
    repo TEXT,
    started_at TEXT NOT NULL,
    turn_count INTEGER NOT NULL,
    extracted_turns INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (harness, native_id)
) STRICT;
CREATE INDEX sessions_updated ON sessions (updated_at);

CREATE TABLE session_turns (
    session_seq INTEGER NOT NULL REFERENCES sessions (seq),
    seq INTEGER NOT NULL,
    author TEXT NOT NULL CHECK (author IN ('user', 'assistant', 'tool')),
    at TEXT,
    text TEXT NOT NULL,
    uploaded_at TEXT NOT NULL,
    PRIMARY KEY (session_seq, seq)
) STRICT;

CREATE TABLE collect_runs (
    device TEXT PRIMARY KEY,
    report TEXT NOT NULL,
    received_at TEXT NOT NULL
) STRICT;
"#;

const MIGRATION_3: &str = r#"
CREATE TABLE jobs (
    id INTEGER PRIMARY KEY,
    job_type TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'running', 'done', 'failed')),
    session_seq INTEGER REFERENCES sessions (seq),
    from_turn INTEGER,
    to_turn INTEGER,
    order_at TEXT NOT NULL,
    step TEXT NOT NULL,
    progress TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    failures INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    retry_at TEXT,
    lease TEXT,
    lease_expires_at TEXT,
    worker TEXT,
    provider TEXT,
    stats TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    finished_at TEXT,
    turns_purged_at TEXT
) STRICT;
CREATE INDEX jobs_claim ON jobs (state, order_at, id);
CREATE UNIQUE INDEX jobs_open_extraction ON jobs (session_seq)
    WHERE job_type = 'extraction' AND state <> 'done';
CREATE INDEX jobs_retention ON jobs (finished_at)
    WHERE job_type = 'extraction' AND state = 'done' AND turns_purged_at IS NULL;

CREATE TABLE session_summaries (
    session_seq INTEGER PRIMARY KEY REFERENCES sessions (seq),
    summary TEXT NOT NULL,
    through_turn INTEGER NOT NULL,
    record_ids TEXT NOT NULL,
    job_id INTEGER NOT NULL REFERENCES jobs (id),
    updated_at TEXT NOT NULL
) STRICT;
"#;

const MIGRATION_4: &str = r#"
CREATE TABLE record_vectors (
    record_id TEXT PRIMARY KEY REFERENCES records (id) ON DELETE CASCADE,
    model TEXT NOT NULL,
    dims INTEGER NOT NULL,
    scale REAL NOT NULL,
    vector BLOB NOT NULL,
    embedded_at TEXT NOT NULL
) STRICT;

CREATE TABLE embed_queue (
    record_id TEXT PRIMARY KEY
) STRICT, WITHOUT ROWID;

CREATE TRIGGER records_embed_insert AFTER INSERT ON records
BEGIN INSERT INTO embed_queue (record_id) SELECT NEW.id
      WHERE NOT EXISTS (SELECT 1 FROM embed_queue WHERE record_id = NEW.id); END;
CREATE TRIGGER records_embed_update AFTER UPDATE ON records
BEGIN INSERT INTO embed_queue (record_id) SELECT NEW.id
      WHERE NOT EXISTS (SELECT 1 FROM embed_queue WHERE record_id = NEW.id); END;
CREATE TRIGGER records_embed_delete AFTER DELETE ON records
BEGIN INSERT INTO embed_queue (record_id) SELECT OLD.id
      WHERE NOT EXISTS (SELECT 1 FROM embed_queue WHERE record_id = OLD.id); END;

INSERT OR IGNORE INTO embed_queue (record_id) SELECT id FROM records;

CREATE TABLE record_usage (
    record_id TEXT PRIMARY KEY REFERENCES records (id) ON DELETE CASCADE,
    search_hits INTEGER NOT NULL DEFAULT 0,
    gets INTEGER NOT NULL DEFAULT 0,
    related_hits INTEGER NOT NULL DEFAULT 0,
    first_used_at TEXT NOT NULL,
    last_used_at TEXT NOT NULL
) STRICT;

CREATE TABLE zero_result_queries (
    seq INTEGER PRIMARY KEY,
    query TEXT NOT NULL,
    repo TEXT,
    all_repos INTEGER NOT NULL,
    history INTEGER NOT NULL,
    device TEXT NOT NULL,
    at TEXT NOT NULL
) STRICT;

CREATE TABLE usage_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    generation INTEGER NOT NULL
) STRICT;
INSERT INTO usage_state (id, generation) VALUES (1, 0);

CREATE TABLE job_failure_events (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    count INTEGER NOT NULL
) STRICT;
INSERT INTO job_failure_events (id, count) VALUES (1, 0);
"#;

const MIGRATION_5: &str = r#"
CREATE TABLE web_sessions (
    token_hash TEXT PRIMARY KEY,
    owner_digest TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
) STRICT;
CREATE INDEX web_sessions_expires ON web_sessions (expires_at);
ALTER TABLE jobs ADD COLUMN record_id TEXT;
CREATE INDEX jobs_record ON jobs (record_id, id) WHERE record_id IS NOT NULL;
"#;

const MIGRATION_6: &str = r#"
CREATE TABLE consolidation_runs (
    job_id INTEGER PRIMARY KEY REFERENCES jobs (id),
    trigger TEXT NOT NULL CHECK (trigger IN ('schedule', 'manual')),
    queries_from INTEGER,
    queries_to INTEGER,
    report TEXT,
    created_at TEXT NOT NULL,
    applied_at TEXT
) STRICT;
CREATE TABLE consolidation_inputs (
    extraction_job INTEGER PRIMARY KEY,
    run_job INTEGER NOT NULL
) STRICT;
CREATE TABLE consolidation_changes (
    run_job INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    record_id TEXT NOT NULL,
    from_version INTEGER,
    from_fingerprint TEXT,
    to_version INTEGER NOT NULL,
    to_fingerprint TEXT NOT NULL,
    check_job INTEGER,
    operations TEXT NOT NULL,
    created_at TEXT NOT NULL,
    reverted_at TEXT,
    reverted_version INTEGER,
    reverted_by TEXT,
    PRIMARY KEY (run_job, seq)
) STRICT;
CREATE INDEX consolidation_changes_record ON consolidation_changes (record_id, reverted_at);
CREATE TABLE consolidation_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    usage_generation INTEGER NOT NULL,
    usage_since TEXT NOT NULL,
    expire_after TEXT NOT NULL DEFAULT '',
    settle_after TEXT NOT NULL DEFAULT '',
    unused_after TEXT NOT NULL DEFAULT '',
    superseded_after TEXT NOT NULL DEFAULT ''
) STRICT;
INSERT INTO consolidation_state (id, usage_generation, usage_since)
    SELECT 1, generation, strftime('%Y-%m-%dT%H:%M:%SZ', 'now') FROM usage_state WHERE id = 1;
CREATE TABLE schedules (
    name TEXT PRIMARY KEY CHECK (name IN ('consolidation', 'export')),
    next_at TEXT,
    last_run INTEGER,
    last_started_at TEXT,
    last_finished_at TEXT,
    last_result TEXT,
    last_message TEXT
) STRICT;
CREATE UNIQUE INDEX jobs_open_consolidation ON jobs (job_type)
    WHERE job_type = 'consolidation' AND state <> 'done';
CREATE UNIQUE INDEX jobs_open_repo_check ON jobs (record_id)
    WHERE job_type = 'repo_check' AND state <> 'done';
"#;

const MIGRATION_7: &str = r#"
CREATE TABLE session_repos (
    session_seq INTEGER NOT NULL REFERENCES sessions (seq),
    repo TEXT NOT NULL,
    ord INTEGER NOT NULL,
    PRIMARY KEY (session_seq, repo)
) STRICT;
"#;

// Adds agy to the harnesses a session may come from. SQLite cannot change a
// CHECK in place, so the table is rebuilt (run with foreign keys off).
const MIGRATION_8: &str = r#"
CREATE TABLE sessions_new (
    seq INTEGER PRIMARY KEY,
    harness TEXT NOT NULL CHECK (harness IN ('claude', 'codex', 'omp', 'opencode', 'agy')),
    native_id TEXT NOT NULL,
    parent_native_id TEXT,
    device TEXT NOT NULL,
    cwd TEXT NOT NULL,
    repo TEXT,
    started_at TEXT NOT NULL,
    turn_count INTEGER NOT NULL,
    extracted_turns INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (harness, native_id)
) STRICT;
INSERT INTO sessions_new (seq, harness, native_id, parent_native_id, device, cwd, repo,
    started_at, turn_count, extracted_turns, created_at, updated_at)
SELECT seq, harness, native_id, parent_native_id, device, cwd, repo,
    started_at, turn_count, extracted_turns, created_at, updated_at
FROM sessions;
DROP TABLE sessions;
ALTER TABLE sessions_new RENAME TO sessions;
CREATE INDEX sessions_updated ON sessions (updated_at);
"#;
