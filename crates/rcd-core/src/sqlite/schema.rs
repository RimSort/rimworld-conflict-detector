pub(crate) const SQLITE_SCHEMA_VERSION: u32 = 1;
pub(crate) const REPORT_FORMAT_MARKER: &str = "rcd-report";

pub(crate) const PRAGMAS_SQL: &str =
    "PRAGMA journal_mode = DELETE;\nPRAGMA foreign_keys = ON;\nPRAGMA user_version = 1;";

pub(crate) const CREATE_TABLES_SQL: &str = "CREATE TABLE report (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    format TEXT NOT NULL,
    json_schema_version INTEGER NOT NULL,
    status TEXT NOT NULL,
    analysis_incomplete INTEGER NOT NULL CHECK (analysis_incomplete IN (0, 1)),
    metadata_json TEXT NOT NULL,
    summary_json TEXT NOT NULL
);
CREATE TABLE mods (
    ordinal INTEGER PRIMARY KEY,
    package_id TEXT NOT NULL,
    name TEXT NOT NULL,
    author TEXT,
    is_base_content INTEGER NOT NULL CHECK (is_base_content IN (0, 1))
);
CREATE TABLE findings (
    ordinal INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    severity TEXT NOT NULL,
    target_type TEXT NOT NULL,
    target_name TEXT NOT NULL,
    mechanism TEXT,
    payload_json TEXT NOT NULL
);
CREATE TABLE finding_mods (
    finding_ordinal INTEGER NOT NULL,
    package_id TEXT NOT NULL,
    PRIMARY KEY (finding_ordinal, package_id),
    FOREIGN KEY (finding_ordinal) REFERENCES findings (ordinal)
);
CREATE TABLE diagnostics (
    ordinal INTEGER PRIMARY KEY,
    severity TEXT NOT NULL,
    source TEXT NOT NULL,
    affected_mod TEXT,
    code TEXT,
    analysis_incomplete INTEGER NOT NULL CHECK (analysis_incomplete IN (0, 1)),
    message TEXT NOT NULL,
    payload_json TEXT NOT NULL
);";

pub(crate) const CREATE_INDEXES_SQL: &str =
    "CREATE INDEX findings_severity_ordinal_idx ON findings (severity, ordinal);
CREATE INDEX findings_target_ordinal_idx ON findings (target_type, target_name, ordinal);
CREATE INDEX finding_mods_package_ordinal_idx ON finding_mods (package_id, finding_ordinal);";
