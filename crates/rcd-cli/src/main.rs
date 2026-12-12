mod args;
mod output;
mod resolve;

use std::io::{self, BufWriter, IsTerminal, Write};

use args::{Cli, Commands, MinSeverity, OutputFormat};
use clap::Parser;
use rcd_core::report::{JsonReport, ReportMetadata};
use rcd_core::{Engine, Severity};

fn main() {
    let cli = Cli::parse();
    let format = cli.format;
    let severity = cli.severity;
    let group_by = cli.group_by;
    let output = cli.output;

    let use_color = match cli.color {
        args::ColorMode::Auto => std::io::stdout().is_terminal(),
        args::ColorMode::Always => true,
        args::ColorMode::Never => false,
    };

    let exit_code = match cli.command {
        Commands::Scan {
            input,
            ordered,
            game_version,
            rimworld_path,
        } => run_scan(
            &format,
            &severity,
            &group_by,
            input,
            ordered,
            game_version,
            rimworld_path,
            use_color,
            output,
        ),
        Commands::ListMods {
            input,
            game_version,
            rimworld_path,
        } => run_list_mods(
            &format,
            input,
            game_version,
            rimworld_path,
            use_color,
            output,
        ),
    };

    std::process::exit(exit_code);
}

/// Shared helper to resolve mods based on input mode.
fn resolve_mods(
    input: args::ScanInput,
    ordered: bool,
    game_version: Option<&str>,
    rimworld_path: Option<&std::path::Path>,
) -> resolve::ResolvedMods {
    if let Some(dir) = input.dir {
        resolve::resolve_from_dir(&dir, game_version)
    } else if let Some(mod_paths) = input.mods {
        resolve::resolve_from_mod_paths(&mod_paths, game_version, ordered)
    } else if let Some(config_path) = input.config {
        let rw_path = rimworld_path.unwrap_or_else(|| {
            eprintln!("Error: --rimworld-path is required with --config");
            std::process::exit(2);
        });
        resolve::resolve_from_config(&config_path, rw_path, game_version)
    } else {
        eprintln!("Error: no input mode specified");
        std::process::exit(2);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_scan(
    format: &OutputFormat,
    severity_filter: &MinSeverity,
    group_by: &args::GroupBy,
    input: args::ScanInput,
    ordered: bool,
    game_version: Option<String>,
    rimworld_path: Option<std::path::PathBuf>,
    use_color: bool,
    output_path: Option<std::path::PathBuf>,
) -> i32 {
    let sqlite_output_path = match validate_scan_output_args(format, output_path) {
        Ok(path) => path,
        Err(message) => {
            eprintln!("Error: {message}");
            return 2;
        }
    };

    if let (OutputFormat::Sqlite, Some(path)) = (format, sqlite_output_path.as_ref())
        && let Err(error) = rcd_core::sqlite::validate_output_path(path)
    {
        eprintln!("Error: {error}");
        return 2;
    }

    // Resolve mods based on input mode
    let resolved = resolve_mods(
        input,
        ordered,
        game_version.as_deref(),
        rimworld_path.as_deref(),
    );

    // Set up detection engine
    let mut engine = Engine::new();
    engine.add_detector(Box::new(rcd_xml::XmlDetector));
    engine.add_detector(Box::new(rcd_harmony::HarmonyDetector));

    let metadata = ReportMetadata {
        timestamp: chrono::Utc::now().to_rfc3339(),
        game_version,
        order_aware: resolved.load_order.is_some(),
        mods_scanned: resolved
            .mods
            .iter()
            .map(rcd_core::ModSummary::from)
            .collect(),
    };

    let min_severity = match severity_filter {
        MinSeverity::Error => Severity::Error,
        MinSeverity::Warning => Severity::Warning,
        MinSeverity::Info => Severity::Info,
    };

    match format {
        OutputFormat::Json => {
            let report = engine.analyze_json(
                &resolved.mods,
                resolved.load_order.as_ref(),
                metadata,
                resolved.diagnostics,
                None,
            );
            write_json_report(BufWriter::new(io::stdout().lock()), &report)
                .expect("failed to write JSON report to stdout");
            exit_code_for_parts(
                report.metadata().mods_scanned.is_empty(),
                !report.diagnostics().is_empty(),
                report.has_errors(),
                report.has_error_diagnostics(),
            )
        }
        OutputFormat::Human => {
            let mut report =
                engine.analyze(&resolved.mods, resolved.load_order.as_ref(), metadata, None);
            report.diagnostics.splice(0..0, resolved.diagnostics);
            print!(
                "{}",
                output::format_human(&report, min_severity, group_by, use_color)
            );
            exit_code_for(&report)
        }
        OutputFormat::Sqlite => {
            let output_path = sqlite_output_path
                .as_deref()
                .expect("SQLite output path validated before scan");
            let report = engine.analyze_json(
                &resolved.mods,
                resolved.load_order.as_ref(),
                metadata,
                resolved.diagnostics,
                None,
            );
            let mut stdout = BufWriter::new(io::stdout().lock());
            if let Err(error) = publish_and_emit_sqlite(&report, output_path, &mut stdout) {
                eprintln!("Error: {error}");
                return 2;
            }
            exit_code_for_parts(
                report.metadata().mods_scanned.is_empty(),
                !report.diagnostics().is_empty(),
                report.has_errors(),
                report.has_error_diagnostics(),
            )
        }
    }
}

fn validate_scan_output_args(
    format: &OutputFormat,
    output_path: Option<std::path::PathBuf>,
) -> Result<Option<std::path::PathBuf>, String> {
    match format {
        OutputFormat::Sqlite => output_path
            .map(Some)
            .ok_or_else(|| "--output is required when --format sqlite is selected".to_owned()),
        OutputFormat::Json | OutputFormat::Human => {
            if output_path.is_some() {
                Err("--output is only supported for scan --format sqlite".to_owned())
            } else {
                Ok(None)
            }
        }
    }
}

fn publish_and_emit_sqlite(
    report: &JsonReport,
    output_path: &std::path::Path,
    stdout: &mut impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let artifact = rcd_core::sqlite::write_report(report, output_path)?;
    serde_json::to_writer(&mut *stdout, &artifact)?;
    writeln!(stdout)?;
    stdout.flush()?;
    Ok(())
}

fn write_json_report(mut writer: impl Write, report: &JsonReport) -> io::Result<()> {
    serde_json::to_writer_pretty(&mut writer, report)?;
    writeln!(writer)?;
    writer.flush()
}

/// Exit-code ladder, isolated for automated coverage: 2 (total resolution
/// failure: no mods scanned AND diagnostics exist) beats 1 (conflict Errors)
/// beats 3 (Error-severity diagnostics) beats 0 (clean). An empty scan with
/// NO diagnostics (e.g. --dir on an existing but empty directory) is 0; a
/// nonexistent --dir yields an Error diagnostic and therefore exits 2.
fn exit_code_for(report: &rcd_core::Report) -> i32 {
    exit_code_for_parts(
        report.metadata.mods_scanned.is_empty(),
        !report.diagnostics.is_empty(),
        report.has_errors(),
        report.has_error_diagnostics(),
    )
}

fn exit_code_for_parts(
    no_mods: bool,
    has_diagnostics: bool,
    has_conflict_errors: bool,
    has_error_diagnostics: bool,
) -> i32 {
    if no_mods && has_diagnostics {
        2 // total resolution failure — machine-readable diagnostics already on stdout
    } else if has_conflict_errors {
        1
    } else if has_error_diagnostics {
        3
    } else {
        0
    }
}

fn run_list_mods(
    format: &OutputFormat,
    input: args::ScanInput,
    game_version: Option<String>,
    rimworld_path: Option<std::path::PathBuf>,
    use_color: bool,
    output_path: Option<std::path::PathBuf>,
) -> i32 {
    if output_path.is_some() {
        eprintln!("Error: --output is only supported for 'scan --format sqlite'");
        return 2;
    }

    if matches!(format, OutputFormat::Sqlite) {
        eprintln!("Error: SQLite format is only supported for the 'scan' command");
        return 2;
    }

    // Resolve mods - list-mods doesn't use ordered parameter
    let resolved = resolve_mods(
        input,
        false,
        game_version.as_deref(),
        rimworld_path.as_deref(),
    );

    if matches!(format, OutputFormat::Json) {
        println!(
            "{}",
            output::format_mods_list(&resolved.mods, &resolved.diagnostics, format, use_color)
        );
        return if resolved.mods.is_empty() { 2 } else { 0 };
    }

    // Human output surfaces discovery diagnostics (e.g. unparseable
    // About.xml) on stderr, including when none were found.
    for d in &resolved.diagnostics {
        eprintln!("[{}] {}", d.severity, d.message);
    }

    if resolved.mods.is_empty() {
        eprintln!("No mods found.");
        return 2;
    }

    println!(
        "{}",
        output::format_mods_list(&resolved.mods, &resolved.diagnostics, format, use_color)
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcd_core::{
        DefConflict, DefConflictMechanism, DefTarget, Diagnostic, DiagnosticSource, ModSummary,
        Report,
    };

    fn summary(id: &str) -> ModSummary {
        ModSummary {
            package_id: id.into(),
            name: id.into(),
            author: None,
            is_base_content: false,
        }
    }

    fn diag(sev: Severity) -> Diagnostic {
        Diagnostic {
            affected_mod: None,
            severity: sev,
            message: "m".into(),
            source: DiagnosticSource::MetadataResolution,
            analysis_incomplete: false,
            code: None,
            params: Default::default(),
        }
    }

    fn meta(mods: Vec<ModSummary>) -> ReportMetadata {
        ReportMetadata {
            timestamp: "t".into(),
            game_version: None,
            order_aware: false,
            mods_scanned: mods,
        }
    }

    fn error_conflict() -> rcd_core::Conflict {
        rcd_core::Conflict::Def(DefConflict {
            target: DefTarget {
                def_type: "ThingDef".into(),
                def_name: "A".into(),
            },
            mods: vec![summary("mod.a"), summary("mod.b")],
            mechanism: DefConflictMechanism::DirectReplacement {
                divergent_fields: vec!["label".into()],
            },
            winner: None,
            condition: None,
        })
    }

    #[test]
    fn compact_json_writer_preserves_pretty_report_and_newline() {
        let engine = Engine::new();
        let report =
            engine.analyze_json(&[], None, meta(vec![]), vec![diag(Severity::Error)], None);
        let owned = Report::build(meta(vec![]), vec![], vec![diag(Severity::Error)]);
        let mut bytes = Vec::new();
        write_json_report(&mut bytes, &report).unwrap();
        assert_eq!(
            bytes,
            format!("{}\n", serde_json::to_string_pretty(&owned).unwrap()).as_bytes()
        );
    }

    #[test]
    fn exit_ladder_all_four_arms() {
        let clean = Report::build(
            meta(vec![summary("mod.a")]),
            vec![],
            vec![diag(Severity::Warning)],
        );
        assert_eq!(exit_code_for(&clean), 0);

        let conflict = Report::build(meta(vec![summary("mod.a")]), vec![error_conflict()], vec![]);
        assert_eq!(exit_code_for(&conflict), 1);

        let total = Report::build(meta(vec![]), vec![], vec![diag(Severity::Warning)]);
        assert_eq!(exit_code_for(&total), 2);

        let err_diag = Report::build(
            meta(vec![summary("mod.a")]),
            vec![],
            vec![diag(Severity::Error)],
        );
        assert_eq!(exit_code_for(&err_diag), 3);
    }

    #[test]
    fn exit_ladder_precedence() {
        // 2 beats 1: empty mods + conflict Errors (conflicts on zero scanned
        // mods is unreachable in practice, but the ladder must not depend on
        // that assumption).
        let two_beats_one = Report::build(
            meta(vec![]),
            vec![error_conflict()],
            vec![diag(Severity::Error)],
        );
        assert_eq!(exit_code_for(&two_beats_one), 2);

        // 1 beats 3: conflict Errors AND Error diagnostics → conflict wins.
        let one_beats_three = Report::build(
            meta(vec![summary("mod.a")]),
            vec![error_conflict()],
            vec![diag(Severity::Error)],
        );
        assert_eq!(exit_code_for(&one_beats_three), 1);

        // Empty scan with NO diagnostics (existing but empty --dir) is
        // clean, not a "total failure"; a nonexistent --dir has diagnostics
        // and is covered by resolve_from_dir_reports_nonexistent_directory_as_error.
        let empty_clean = Report::build(meta(vec![]), vec![], vec![]);
        assert_eq!(exit_code_for(&empty_clean), 0);
    }

    enum FailOn {
        Write,
        Flush,
    }

    struct FailingWriter {
        fail_on: FailOn,
        writes: Vec<u8>,
        failure_observed: bool,
    }

    impl FailingWriter {
        fn new(fail_on: FailOn) -> Self {
            Self {
                fail_on,
                writes: Vec::new(),
                failure_observed: false,
            }
        }
    }

    impl std::io::Write for FailingWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if matches!(self.fail_on, FailOn::Write) {
                self.failure_observed = true;
                return Err(io::Error::other("injected write failure"));
            }
            self.writes.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            if matches!(self.fail_on, FailOn::Flush) {
                self.failure_observed = true;
                return Err(io::Error::other("injected flush failure"));
            }
            Ok(())
        }
    }

    fn fixture_mod_path(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("tests/fixtures/mods")
            .join(name)
    }

    fn fixture_report() -> JsonReport {
        let mods = vec![fixture_mod_path("mod_a"), fixture_mod_path("mod_b")];
        let resolved = resolve::resolve_from_mod_paths(&mods, Some("1.5"), true);

        let mut engine = Engine::new();
        engine.add_detector(Box::new(rcd_xml::XmlDetector));
        engine.add_detector(Box::new(rcd_harmony::HarmonyDetector));

        let metadata = ReportMetadata {
            timestamp: "fixed".to_owned(),
            game_version: Some("1.5".to_owned()),
            order_aware: resolved.load_order.is_some(),
            mods_scanned: resolved
                .mods
                .iter()
                .map(rcd_core::ModSummary::from)
                .collect(),
        };

        engine.analyze_json(
            &resolved.mods,
            resolved.load_order.as_ref(),
            metadata,
            resolved.diagnostics,
            None,
        )
    }

    fn payloads(db: &rusqlite::Connection, table: &str) -> Vec<serde_json::Value> {
        assert!(matches!(table, "findings" | "diagnostics"));
        let mut statement = db
            .prepare(&format!(
                "SELECT payload_json FROM {table} ORDER BY ordinal ASC"
            ))
            .unwrap();
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|json| serde_json::from_str::<serde_json::Value>(&json.unwrap()).unwrap())
            .collect()
    }

    #[test]
    fn sqlite_manifest_failure_preserves_published_report() {
        let report = fixture_report();
        let expected = serde_json::to_value(&report).unwrap();

        for fail_on in [FailOn::Write, FailOn::Flush] {
            let dir = tempfile::tempdir().unwrap();
            let destination = dir.path().join("report.sqlite");
            let mut stdout = FailingWriter::new(fail_on);

            assert!(publish_and_emit_sqlite(&report, &destination, &mut stdout).is_err());
            assert!(stdout.failure_observed);
            assert!(destination.is_file());

            let db = rusqlite::Connection::open_with_flags(
                &destination,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            assert_eq!(
                db.query_row("SELECT status FROM report", [], |row| row
                    .get::<_, String>(0))
                    .unwrap(),
                "complete"
            );
            assert_eq!(
                db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                    .unwrap(),
                1
            );

            let metadata_json: String = db
                .query_row("SELECT metadata_json FROM report", [], |row| row.get(0))
                .unwrap();
            let summary_json: String = db
                .query_row("SELECT summary_json FROM report", [], |row| row.get(0))
                .unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&metadata_json).unwrap(),
                expected["metadata"]
            );
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&summary_json).unwrap(),
                expected["summary"]
            );
            assert_eq!(
                payloads(&db, "findings"),
                expected["conflicts"].as_array().unwrap().clone()
            );
            assert_eq!(
                payloads(&db, "diagnostics"),
                expected["diagnostics"].as_array().unwrap().clone()
            );

            let findings_count: i64 = db
                .query_row("SELECT COUNT(*) FROM findings", [], |row| row.get(0))
                .unwrap();
            let diagnostics_count: i64 = db
                .query_row("SELECT COUNT(*) FROM diagnostics", [], |row| row.get(0))
                .unwrap();
            assert_eq!(
                findings_count as usize,
                expected["conflicts"].as_array().unwrap().len()
            );
            assert_eq!(
                diagnostics_count as usize,
                expected["diagnostics"].as_array().unwrap().len()
            );
        }
    }
}
