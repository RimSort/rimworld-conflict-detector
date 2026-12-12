mod schema;

use crate::diagnostic::DiagnosticSource;
use crate::report::{JsonReport, ReportSummary};
use rusqlite::{Connection, params};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

const ARTIFACT_FORMAT: &str = "sqlite";

#[derive(Debug, Clone, Serialize)]
pub struct SqliteReportArtifact {
    pub format: &'static str,
    pub sqlite_schema_version: u32,
    pub json_schema_version: u32,
    pub path: PathBuf,
    pub summary: ReportSummary,
}

#[derive(Debug, thiserror::Error)]
pub enum SqliteReportError {
    #[error("invalid output path: {0}")]
    InvalidOutput(String),
    #[error("destination already exists: {path}")]
    ExistingDestination { path: PathBuf },
    #[error("I/O error while {context}: {source}")]
    Io {
        context: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("SQLite error while {context}: {source}")]
    Sqlite {
        context: &'static str,
        #[source]
        source: rusqlite::Error,
    },
    #[error("JSON serialization error while {context}: {source}")]
    Json {
        context: &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error("integer conversion failed for {field}: {value}")]
    IntegerRange { field: &'static str, value: u128 },
}

/// Validates a requested SQLite output path before export.
///
/// Contract:
/// - `output_path` must not be empty.
/// - The absolute path must be representable as UTF-8.
/// - The parent directory must already exist and be a directory.
/// - The final destination must not already exist.
///
/// This check is advisory for races: publication performs a second no-clobber
/// check and still fails if another writer creates the destination later.
pub fn validate_output_path(output_path: &Path) -> Result<PathBuf, SqliteReportError> {
    if output_path.as_os_str().is_empty() {
        return Err(SqliteReportError::InvalidOutput(
            "output path must not be empty".to_owned(),
        ));
    }

    let absolute = std::path::absolute(output_path).map_err(|source| SqliteReportError::Io {
        context: "resolving absolute output path",
        source,
    })?;

    if !absolute.is_absolute() {
        return Err(SqliteReportError::InvalidOutput(format!(
            "resolved path is not absolute: {}",
            absolute.display()
        )));
    }

    if absolute.file_name().is_none() {
        return Err(SqliteReportError::InvalidOutput(format!(
            "{} is not a file path",
            absolute.display()
        )));
    }

    if absolute.to_str().is_none() {
        return Err(SqliteReportError::InvalidOutput(
            "output path must be valid UTF-8".to_owned(),
        ));
    }

    let parent = absolute.parent().ok_or_else(|| {
        SqliteReportError::InvalidOutput("output path must have a parent directory".to_owned())
    })?;

    if !parent.exists() {
        return Err(SqliteReportError::InvalidOutput(format!(
            "parent directory does not exist: {}",
            parent.display()
        )));
    }

    if !parent.is_dir() {
        return Err(SqliteReportError::InvalidOutput(format!(
            "parent path is not a directory: {}",
            parent.display()
        )));
    }

    ensure_destination_absent(&absolute)?;
    Ok(absolute)
}

/// Exports a completed [`JsonReport`] to a versioned SQLite artifact.
///
/// Lifecycle:
/// 1. Validate path constraints with [`validate_output_path`].
/// 2. Write to a same-directory staging file.
/// 3. Commit schema/data/indexes and close the SQLite connection.
/// 4. Publish with no-clobber semantics.
///
/// If publication succeeds, callers receive a compact artifact manifest.
/// If publication fails, no partial destination is published.
pub fn write_report(
    report: &JsonReport,
    output_path: &Path,
) -> Result<SqliteReportArtifact, SqliteReportError> {
    let output_path = validate_output_path(output_path)?;
    write_report_with_connection(report, &output_path, |path| Connection::open(path))
}

pub(crate) fn write_report_with_connection(
    report: &JsonReport,
    output_path: &Path,
    open: impl FnOnce(&Path) -> rusqlite::Result<Connection>,
) -> Result<SqliteReportArtifact, SqliteReportError> {
    let output_path = validate_output_path(output_path)?;
    let parent = output_path.parent().ok_or_else(|| {
        SqliteReportError::InvalidOutput("output path must have a parent directory".to_owned())
    })?;

    let staging =
        tempfile::NamedTempFile::new_in(parent).map_err(|source| SqliteReportError::Io {
            context: "creating staging file",
            source,
        })?;
    let staging_path = staging.path().to_path_buf();

    let mut connection = open(&staging_path).map_err(|source| SqliteReportError::Sqlite {
        context: "opening staging database",
        source,
    })?;

    write_report_to_connection(report, &mut connection)?;

    connection
        .close()
        .map_err(|(_, source)| SqliteReportError::Sqlite {
            context: "closing staging database",
            source,
        })?;

    match staging.persist_noclobber(&output_path) {
        Ok(_) => Ok(SqliteReportArtifact {
            format: ARTIFACT_FORMAT,
            sqlite_schema_version: schema::SQLITE_SCHEMA_VERSION,
            json_schema_version: report.schema_version(),
            path: output_path,
            summary: report.summary().clone(),
        }),
        Err(persist_error) => {
            let destination = output_path.clone();
            let source = persist_error.error;
            drop(persist_error.file);
            if source.kind() == io::ErrorKind::AlreadyExists {
                Err(SqliteReportError::ExistingDestination { path: destination })
            } else {
                Err(SqliteReportError::Io {
                    context: "publishing completed report",
                    source,
                })
            }
        }
    }
}

fn ensure_destination_absent(destination: &Path) -> Result<(), SqliteReportError> {
    match fs::symlink_metadata(destination) {
        Ok(_) => Err(SqliteReportError::ExistingDestination {
            path: destination.to_path_buf(),
        }),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(SqliteReportError::Io {
            context: "checking destination path",
            source,
        }),
    }
}

fn write_report_to_connection(
    report: &JsonReport,
    connection: &mut Connection,
) -> Result<(), SqliteReportError> {
    connection
        .execute_batch(schema::PRAGMAS_SQL)
        .map_err(|source| SqliteReportError::Sqlite {
            context: "configuring SQLite pragmas",
            source,
        })?;

    let tx = connection
        .transaction()
        .map_err(|source| SqliteReportError::Sqlite {
            context: "starting export transaction",
            source,
        })?;

    tx.execute_batch(schema::CREATE_TABLES_SQL)
        .map_err(|source| SqliteReportError::Sqlite {
            context: "creating SQLite schema",
            source,
        })?;

    {
        let mut insert_mod = tx
            .prepare(
                "INSERT INTO mods (ordinal, package_id, name, author, is_base_content)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .map_err(|source| SqliteReportError::Sqlite {
                context: "preparing mods insert",
                source,
            })?;

        for (ordinal, mod_summary) in report.metadata().mods_scanned.iter().enumerate() {
            insert_mod
                .execute(params![
                    to_sql_i64("mods.ordinal", ordinal)?,
                    mod_summary.package_id,
                    mod_summary.name,
                    mod_summary.author,
                    if mod_summary.is_base_content {
                        1_i64
                    } else {
                        0_i64
                    },
                ])
                .map_err(|source| SqliteReportError::Sqlite {
                    context: "inserting mod metadata",
                    source,
                })?;
        }
    }

    {
        let mut insert_finding = tx
            .prepare(
                "INSERT INTO findings (
                    ordinal,
                    kind,
                    severity,
                    target_type,
                    target_name,
                    mechanism,
                    payload_json
                 ) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .map_err(|source| SqliteReportError::Sqlite {
                context: "preparing findings insert",
                source,
            })?;

        let mut insert_finding_mod = tx
            .prepare(
                "INSERT OR IGNORE INTO finding_mods (finding_ordinal, package_id)
                 VALUES (?, ?)",
            )
            .map_err(|source| SqliteReportError::Sqlite {
                context: "preparing finding_mods insert",
                source,
            })?;

        for (ordinal, row) in report.rows().enumerate() {
            let ordinal = to_sql_i64("findings.ordinal", ordinal)?;
            let payload_json =
                serde_json::to_string(&row).map_err(|source| SqliteReportError::Json {
                    context: "serializing finding payload",
                    source,
                })?;
            let (target_type, target_name) = row.target();
            insert_finding
                .execute(params![
                    ordinal,
                    row.kind(),
                    row.severity().to_string(),
                    target_type,
                    target_name,
                    row.mechanism_key(),
                    payload_json,
                ])
                .map_err(|source| SqliteReportError::Sqlite {
                    context: "inserting finding row",
                    source,
                })?;

            let mut package_ids = BTreeSet::new();
            row.visit_involved_mods(|mod_summary| {
                package_ids.insert(mod_summary.package_id.clone());
            });
            for package_id in package_ids {
                insert_finding_mod
                    .execute(params![ordinal, package_id])
                    .map_err(|source| SqliteReportError::Sqlite {
                        context: "inserting finding membership",
                        source,
                    })?;
            }
        }
    }

    let mut has_incomplete_analysis = false;
    {
        let mut insert_diagnostic = tx
            .prepare(
                "INSERT INTO diagnostics (
                    ordinal,
                    severity,
                    source,
                    affected_mod,
                    code,
                    analysis_incomplete,
                    message,
                    payload_json
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .map_err(|source| SqliteReportError::Sqlite {
                context: "preparing diagnostics insert",
                source,
            })?;

        for (ordinal, diagnostic) in report.diagnostics().iter().enumerate() {
            if diagnostic.analysis_incomplete {
                has_incomplete_analysis = true;
            }
            let payload_json =
                serde_json::to_string(diagnostic).map_err(|source| SqliteReportError::Json {
                    context: "serializing diagnostic payload",
                    source,
                })?;
            insert_diagnostic
                .execute(params![
                    to_sql_i64("diagnostics.ordinal", ordinal)?,
                    diagnostic.severity.to_string(),
                    diagnostic_source_key(&diagnostic.source),
                    diagnostic.affected_mod,
                    diagnostic.code,
                    if diagnostic.analysis_incomplete {
                        1_i64
                    } else {
                        0_i64
                    },
                    diagnostic.message,
                    payload_json,
                ])
                .map_err(|source| SqliteReportError::Sqlite {
                    context: "inserting diagnostic row",
                    source,
                })?;
        }
    }

    tx.execute_batch(schema::CREATE_INDEXES_SQL)
        .map_err(|source| SqliteReportError::Sqlite {
            context: "creating SQLite indexes",
            source,
        })?;

    let metadata_json =
        serde_json::to_string(report.metadata()).map_err(|source| SqliteReportError::Json {
            context: "serializing report metadata",
            source,
        })?;
    let summary_json =
        serde_json::to_string(report.summary()).map_err(|source| SqliteReportError::Json {
            context: "serializing report summary",
            source,
        })?;

    tx.execute(
        "INSERT INTO report (
            id,
            format,
            json_schema_version,
            status,
            analysis_incomplete,
            metadata_json,
            summary_json
         ) VALUES (1, ?, ?, 'complete', ?, ?, ?)",
        params![
            schema::REPORT_FORMAT_MARKER,
            i64::from(report.schema_version()),
            if has_incomplete_analysis {
                1_i64
            } else {
                0_i64
            },
            metadata_json,
            summary_json,
        ],
    )
    .map_err(|source| SqliteReportError::Sqlite {
        context: "inserting report marker",
        source,
    })?;

    tx.commit().map_err(|source| SqliteReportError::Sqlite {
        context: "committing SQLite export",
        source,
    })
}

fn to_sql_i64(field: &'static str, value: usize) -> Result<i64, SqliteReportError> {
    i64::try_from(value).map_err(|_| SqliteReportError::IntegerRange {
        field,
        value: value as u128,
    })
}

fn diagnostic_source_key(source: &DiagnosticSource) -> &'static str {
    match source {
        DiagnosticSource::XmlParsing => "xml_parsing",
        DiagnosticSource::DllParsing => "dll_parsing",
        DiagnosticSource::MetadataResolution => "metadata_resolution",
        DiagnosticSource::FolderResolution => "folder_resolution",
        DiagnosticSource::ModsConfig => "mods_config",
    }
}
