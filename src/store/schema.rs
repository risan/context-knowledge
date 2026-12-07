pub const MIGRATIONS: &[&str] = &[MIGRATION_1, MIGRATION_2];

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
