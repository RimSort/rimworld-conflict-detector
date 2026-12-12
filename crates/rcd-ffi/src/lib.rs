// RimWorld Conflict Detector - FFI surface

use serde::Deserialize;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

/// `phase` points to a string valid only during this synchronous callback invocation.
pub type ProgressCallback = extern "C" fn(current: u32, total: u32, phase: *const c_char);

#[derive(Debug, Deserialize)]
struct RcdConfig {
    #[serde(default)]
    mod_paths: Vec<std::path::PathBuf>,
    #[serde(default, deserialize_with = "deserialize_game_version")]
    game_version: Option<String>,
    #[serde(default)]
    ordered: bool,
    #[serde(flatten)]
    extras: BTreeMap<String, serde_json::Value>,
}

fn deserialize_game_version<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    String::deserialize(deserializer).map(Some)
}

/// Analyze mods for conflicts.
///
/// Takes a JSON config string specifying mod paths and options.
/// Returns a JSON report string. Always returns valid JSON.
/// The caller must free the returned string with `rcd_free`.
///
/// # Safety
///
/// `config_json` must be a valid, null-terminated C string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rcd_analyze(
    config_json: *const c_char,
    progress: Option<ProgressCallback>,
) -> *mut c_char {
    let result = std::panic::catch_unwind(|| {
        let config = match parse_config(config_json) {
            Ok(config) => config,
            Err(ptr) => return ptr,
        };

        match analyze_config(config, progress, 2) {
            Ok(report) => report_json(&report),
            Err(error) => value_json(error),
        }
    });

    match result {
        Ok(ptr) => ptr,
        Err(_) => error_json("Internal error: panic during analysis"),
    }
}

/// Analyze mods for conflicts and export a completed SQLite report.
///
/// Takes a JSON config string and output path string.
/// Returns a compact artifact manifest JSON on success and an error envelope on failure.
/// The caller must free the returned string with `rcd_free`.
///
/// # Safety
///
/// `config_json` and `output_path` must be valid, null-terminated C strings or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rcd_analyze_to_sqlite(
    config_json: *const c_char,
    output_path: *const c_char,
    progress: Option<ProgressCallback>,
) -> *mut c_char {
    let result = std::panic::catch_unwind(|| {
        let config = match parse_config(config_json) {
            Ok(config) => config,
            Err(ptr) => return ptr,
        };
        let output_path = match parse_output_path(output_path) {
            Ok(path) => path,
            Err(ptr) => return ptr,
        };

        let validated_output = match rcd_core::sqlite::validate_output_path(&output_path) {
            Ok(path) => path,
            Err(error) => return error_json(&error.to_string()),
        };

        let report = match analyze_config(config, progress, 3) {
            Ok(report) => report,
            Err(error) => return value_json(error),
        };

        emit_progress(progress, 2, 3, "sqlite");
        let artifact = match rcd_core::sqlite::write_report(&report, &validated_output) {
            Ok(artifact) => artifact,
            Err(error) => return error_json(&error.to_string()),
        };
        emit_progress(progress, 3, 3, "sqlite");

        match serde_json::to_string(&artifact) {
            Ok(json) => into_c_string(json).unwrap_or_else(|e| {
                error_json(&format!("SQLite manifest contains null byte: {e}"))
            }),
            Err(e) => error_json(&format!("Failed to serialize SQLite manifest: {e}")),
        }
    });

    match result {
        Ok(ptr) => ptr,
        Err(_) => error_json("Internal error: panic during analysis"),
    }
}

fn analyze_config(
    config: RcdConfig,
    progress: Option<ProgressCallback>,
    progress_total: u32,
) -> Result<rcd_core::report::JsonReport, serde_json::Value> {
    let game_version = config.game_version.as_deref();
    let ordered = config.ordered;

    // Parse all metadata first so every supplied mod is active when conditions resolve.
    let mut mods = Vec::new();
    let mut pre_diagnostics: Vec<rcd_core::Diagnostic> = Vec::new();
    if !config.extras.is_empty() {
        let keys = config.extras.keys().cloned().collect::<Vec<_>>().join(", ");
        pre_diagnostics.push(rcd_core::Diagnostic {
            affected_mod: None,
            severity: rcd_core::Severity::Warning,
            message: format!("Unknown config fields ignored: {keys}"),
            source: rcd_core::DiagnosticSource::MetadataResolution,
            analysis_incomplete: true,
            code: Some("unknown_config_fields".into()),
            params: [("fields".into(), keys)].into_iter().collect(),
        });
    }
    if let Some(version) = game_version.filter(|v| !v.is_empty())
        && rcd_core::load_folders::normalize_game_version(version).is_none()
    {
        pre_diagnostics.push(rcd_core::Diagnostic {
            affected_mod: None,
            severity: rcd_core::Severity::Warning,
            message: format!(
                "Invalid game version {version:?}; falling back to default folder selection"
            ),
            source: rcd_core::DiagnosticSource::FolderResolution,
            analysis_incomplete: true,
            code: Some("invalid_game_version".into()),
            params: [
                ("version".into(), version.to_owned()),
                ("version_debug".into(), format!("{version:?}")),
            ]
            .into_iter()
            .collect(),
        });
    }
    let mut package_paths: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
    let mut duplicate = None;
    for path in &config.mod_paths {
        match rcd_core::about_xml::parse_about_xml(path) {
            Ok(m) => {
                if let Some(first) = package_paths.get(&m.package_id) {
                    if duplicate.is_none() {
                        duplicate = Some(format!(
                            "Duplicate package ID {}: {} and {}",
                            m.package_id,
                            std::path::Path::display(first),
                            path.display()
                        ));
                    }
                } else {
                    package_paths.insert(m.package_id.clone(), path.clone());
                }
                mods.push(m);
            }
            Err(e) => pre_diagnostics.push(rcd_core::diagnostic::about_parse_failure(
                path,
                &e,
                rcd_core::Severity::Error,
                rcd_core::DiagnosticSource::MetadataResolution,
            )),
        }
    }
    if let Some(error) = duplicate {
        return Err(serde_json::json!({"error": error, "diagnostics": pre_diagnostics}));
    }

    rcd_core::content_files::mark_base_content(&mut mods);
    let active_mods = mods
        .iter()
        .map(rcd_core::ModSummary::from)
        .collect::<Vec<_>>();
    for m in &mut mods {
        pre_diagnostics.extend(rcd_core::folder::resolve_mod_folders_with_active(
            m,
            game_version,
            &active_mods,
        ));
    }

    let load_order = if ordered {
        Some(rcd_core::LoadOrder::new(
            mods.iter().map(|m| m.package_id.clone()).collect(),
        ))
    } else {
        None
    };

    let progress_fn: Option<rcd_core::ProgressFn> = progress.map(|cb| {
        let wrapper: rcd_core::ProgressFn = Box::new(move |current, _total, phase| {
            let phase_cstr = CString::new(phase).unwrap_or_else(|_| {
                CString::new("unknown").expect("fallback progress phase has no interior NUL")
            });
            cb(current, progress_total, phase_cstr.as_ptr());
        });
        wrapper
    });

    let mut engine = rcd_core::Engine::new();
    engine.add_detector(Box::new(rcd_xml::XmlDetector));
    engine.add_detector(Box::new(rcd_harmony::HarmonyDetector));

    let metadata = rcd_core::report::ReportMetadata {
        timestamp: chrono::Utc::now().to_rfc3339(),
        game_version: game_version.map(String::from),
        order_aware: load_order.is_some(),
        mods_scanned: mods.iter().map(rcd_core::ModSummary::from).collect(),
    };

    Ok(engine.analyze_json(
        &mods,
        load_order.as_ref(),
        metadata,
        pre_diagnostics,
        progress_fn.as_ref(),
    ))
}

fn parse_config(config_json: *const c_char) -> Result<RcdConfig, *mut c_char> {
    let config_str = parse_c_string(
        config_json,
        "config_json is null",
        "Invalid UTF-8 in config",
    )?;
    serde_json::from_str(&config_str).map_err(|e| error_json(&format!("Invalid config JSON: {e}")))
}

fn parse_output_path(output_path: *const c_char) -> Result<std::path::PathBuf, *mut c_char> {
    let output = parse_c_string(
        output_path,
        "output_path is null",
        "Invalid UTF-8 in output path",
    )?;
    Ok(std::path::PathBuf::from(output))
}

fn parse_c_string(
    input: *const c_char,
    null_error: &str,
    utf8_context: &str,
) -> Result<String, *mut c_char> {
    if input.is_null() {
        return Err(error_json(null_error));
    }
    unsafe { CStr::from_ptr(input) }
        .to_str()
        .map(str::to_owned)
        .map_err(|e| error_json(&format!("{utf8_context}: {e}")))
}

fn report_json(report: &rcd_core::report::JsonReport) -> *mut c_char {
    match serde_json::to_string(report) {
        Ok(json) => into_c_string(json)
            .unwrap_or_else(|e| error_json(&format!("Report contains null byte: {e}"))),
        Err(e) => error_json(&format!("Failed to serialize report: {e}")),
    }
}

fn value_json(value: serde_json::Value) -> *mut c_char {
    match serde_json::to_string(&value) {
        Ok(json) => into_c_string(json)
            .unwrap_or_else(|e| error_json(&format!("Error response contains null byte: {e}"))),
        Err(e) => error_json(&format!("Failed to serialize error response: {e}")),
    }
}

fn into_c_string(json: String) -> Result<*mut c_char, std::ffi::NulError> {
    CString::new(json).map(CString::into_raw)
}

fn emit_progress(progress: Option<ProgressCallback>, current: u32, total: u32, phase: &str) {
    if let Some(callback) = progress {
        let phase_cstr = CString::new(phase).unwrap_or_else(|_| {
            CString::new("unknown").expect("fallback progress phase has no interior NUL")
        });
        callback(current, total, phase_cstr.as_ptr());
    }
}

/// Free a string previously returned by `rcd_analyze` or `rcd_analyze_to_sqlite`.
///
/// # Safety
///
/// `ptr` must be a pointer previously returned by `rcd_analyze` or
/// `rcd_analyze_to_sqlite`, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rcd_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(unsafe { CString::from_raw(ptr) });
    }
}

fn error_json(msg: &str) -> *mut c_char {
    let json = serde_json::json!({"error": msg}).to_string();
    CString::new(json)
        .unwrap_or_else(|_| CString::new(r#"{"error":"unknown"}"#).unwrap())
        .into_raw()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::ffi::{CStr, CString};
    use std::path::Path;
    use std::sync::{Arc, Barrier};
    use std::thread;

    #[test]
    fn duplicate_parsed_package_ids_are_rejected() {
        let root = TempDir::new();
        let first = make_mod(&root.path().join("first"), "Example.Mod", "One", None);
        let second = make_mod(&root.path().join("second"), "example.mod", "Two", None);
        let reply = analyze_raw(
            serde_json::json!({"mod_paths": [&first, &second], "ordered": true}),
            None,
        );
        let expected = serde_json::json!({
            "diagnostics": [],
            "error": format!("Duplicate package ID example.mod: {} and {}", first.display(), second.display()),
        });
        assert_eq!(reply, expected.to_string());
    }

    #[test]
    fn duplicate_and_unreadable_metadata_preserve_paths_and_diagnostics() {
        let root = TempDir::new();
        let first = make_mod(&root.path().join("a"), "Example.Mod", "One", None);
        let second = make_mod(&root.path().join("b"), "example.mod", "Two", None);
        let missing = root.path().join("missing");
        let reply = analyze_json(serde_json::json!({"mod_paths": [&first, &second, &missing]}));
        let error = reply["error"].as_str().unwrap();
        assert!(error.contains(&first.display().to_string()));
        assert!(error.contains(&second.display().to_string()));
        let diagnostics = reply["diagnostics"].as_array().unwrap();
        assert!(diagnostics.iter().any(|d| {
            d["analysis_incomplete"] == true
                && d["message"]
                    .as_str()
                    .unwrap()
                    .contains(&missing.display().to_string())
        }));
    }

    #[test]
    fn invalid_game_version_warns_and_preserves_context() {
        let root = TempDir::new();
        let selected = make_mod(
            root.path(),
            "selected.mod",
            "Selected",
            Some(
                "<loadFolders><v1.5><li>Version</li></v1.5><default><li>Fallback</li></default></loadFolders>",
            ),
        );
        let comparison = make_mod(root.path(), "comparison.mod", "Comparison", None);
        for (path, contents) in [
            (
                selected.join("Fallback/Defs"),
                "<Defs><ThingDef><defName>FallbackThing</defName><label>fallback</label></ThingDef></Defs>",
            ),
            (
                selected.join("Version/Defs"),
                "<Defs><ThingDef><defName>VersionThing</defName><label>version</label></ThingDef></Defs>",
            ),
            (
                comparison.join("Defs"),
                "<Defs><ThingDef><defName>FallbackThing</defName><label>comparison</label></ThingDef><ThingDef><defName>VersionThing</defName><label>comparison</label></ThingDef></Defs>",
            ),
        ] {
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("defs.xml"), contents).unwrap();
        }

        for (version, expected_target, should_warn) in [
            (None, "FallbackThing", false),
            (Some(""), "FallbackThing", false),
            (Some("not-a-version"), "FallbackThing", true),
            (Some("   "), "FallbackThing", true),
            (Some("1.5"), "VersionThing", false),
        ] {
            let mut config = serde_json::json!({"mod_paths": [&selected, &comparison]});
            if let Some(version) = version {
                config["game_version"] = version.into();
            }
            let report = analyze_json(config);
            assert_eq!(report["metadata"]["game_version"].as_str(), version);
            let conflicts = report["conflicts"].as_array().unwrap();
            assert_eq!(conflicts.len(), 1, "{version:?}: {report}");
            assert_eq!(
                conflicts[0]["target"]["def_name"], expected_target,
                "{version:?}: {report}"
            );
            let warnings: Vec<_> = report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|d| {
                    d["message"]
                        .as_str()
                        .unwrap()
                        .starts_with("Invalid game version ")
                })
                .collect();
            assert_eq!(
                warnings.len(),
                usize::from(should_warn),
                "{version:?}: {report}"
            );
            if should_warn {
                assert_eq!(warnings[0]["code"], "invalid_game_version");
                assert_eq!(warnings[0]["params"]["version"], version.unwrap());
                assert_eq!(warnings[0]["severity"], "warning");
                assert_eq!(warnings[0]["analysis_incomplete"], true);
                assert!(
                    warnings[0]["message"]
                        .as_str()
                        .unwrap()
                        .contains(version.unwrap())
                );
            }
        }
    }

    #[test]
    fn null_config_returns_error() {
        let result = unsafe { rcd_analyze(std::ptr::null(), None) };
        assert!(!result.is_null());
        let result_str = unsafe { CStr::from_ptr(result).to_str().unwrap().to_owned() };
        unsafe { rcd_free(result) };
        assert_eq!(result_str, r#"{"error":"config_json is null"}"#);
    }

    #[test]
    fn invalid_json_returns_error() {
        let config = CString::new("not json").unwrap();
        let result = unsafe { rcd_analyze(config.as_ptr(), None) };
        assert!(!result.is_null());
        let result_str = unsafe { CStr::from_ptr(result).to_str().unwrap().to_owned() };
        unsafe { rcd_free(result) };
        assert_eq!(
            result_str,
            r#"{"error":"Invalid config JSON: expected ident at line 1 column 2"}"#
        );
    }

    #[test]
    fn invalid_utf8_returns_exact_error() {
        let config = CString::new([0xff]).unwrap();
        let ptr = unsafe { rcd_analyze(config.as_ptr(), None) };
        assert!(!ptr.is_null());
        let reply = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
        unsafe { rcd_free(ptr) };
        assert_eq!(
            reply,
            r#"{"error":"Invalid UTF-8 in config: invalid utf-8 sequence of 1 bytes from index 0"}"#
        );
    }

    #[test]
    fn empty_config_returns_valid_report() {
        let config = CString::new(r#"{"mod_paths": []}"#).unwrap();
        let result = unsafe { rcd_analyze(config.as_ptr(), None) };
        assert!(!result.is_null());
        let result_str = unsafe { CStr::from_ptr(result).to_str().unwrap().to_owned() };
        unsafe { rcd_free(result) };

        // Should parse as valid JSON
        let parsed: serde_json::Value = serde_json::from_str(&result_str).unwrap();
        assert_eq!(parsed["schema_version"], 3);
        assert_eq!(parsed["metadata"]["mods_scanned"], serde_json::json!([]));
        assert_eq!(parsed["conflicts"], serde_json::json!([]));
        assert_eq!(parsed["diagnostics"], serde_json::json!([]));
        assert_eq!(
            parsed["summary"],
            serde_json::json!({
                "total_mods": 0, "mods_with_conflicts": 0, "conflicts_by_severity": {"error": 0, "warning": 0, "info": 0}
            })
        );
    }

    #[test]
    fn report_has_valid_timestamp() {
        let config = CString::new(r#"{"mod_paths": []}"#).unwrap();
        let result = unsafe { rcd_analyze(config.as_ptr(), None) };
        assert!(!result.is_null());
        let result_str = unsafe { CStr::from_ptr(result).to_str().unwrap().to_owned() };
        unsafe { rcd_free(result) };

        let parsed: serde_json::Value = serde_json::from_str(&result_str).unwrap();
        let ts = parsed["metadata"]["timestamp"].as_str().unwrap();
        assert!(!ts.is_empty(), "timestamp should not be empty");
        chrono::DateTime::parse_from_rfc3339(ts).expect("timestamp should be valid RFC 3339");
    }

    #[test]
    fn ffi_overlap_fixture_pins_json_bytes() {
        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/mods");
        let json = analyze_raw(
            serde_json::json!({
                "mod_paths": [fixture.join("mod_c"), fixture.join("mod_d")],
                "ordered": true,
                "game_version": "1.5",
            }),
            None,
        );
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        let timestamp = parsed["metadata"]["timestamp"].as_str().unwrap();
        chrono::DateTime::parse_from_rfc3339(timestamp).unwrap();
        assert_eq!(
            json.replacen(timestamp, "fixed", 1),
            concat!(
                r#"{"schema_version":3,"metadata":{"timestamp":"fixed","game_version":"1.5","order_aware":true,"mods_scanned":["#,
                r#"{"package_id":"test.mod.c","name":"Test Mod C","author":null,"is_base_content":false},"#,
                r#"{"package_id":"test.mod.d","name":"Test Mod D","author":null,"is_base_content":false}]},"#,
                r#""conflicts":[{"type":"def","target":{"def_type":"ThingDef","def_name":"Steel"},"mods":["#,
                r#"{"package_id":"test.mod.c","name":"Test Mod C","author":null,"is_base_content":false},"#,
                r#"{"package_id":"test.mod.d","name":"Test Mod D","author":null,"is_base_content":false}],"#,
                r#""mechanism":{"x_path_overlap":{"xpath_a":"Defs/ThingDef[defName=\"Steel\"]/statBases/MaxHitPoints","xpath_b":"Defs/ThingDef[defName=\"Steel\"]/statBases/MaxHitPoints","wildcard":false}},"#,
                r#""winner":"test.mod.d","condition":"requires mod: Test Mod C","severity":"warning"},"#,
                r#"{"type":"def","target":{"def_type":"ThingDef","def_name":"Steel"},"mods":["#,
                r#"{"package_id":"test.mod.c","name":"Test Mod C","author":null,"is_base_content":false},"#,
                r#"{"package_id":"test.mod.d","name":"Test Mod D","author":null,"is_base_content":false}],"#,
                r#""mechanism":{"x_path_overlap":{"xpath_a":"Defs/ThingDef[defName=\"Steel\"]/statBases","xpath_b":"Defs/ThingDef[defName=\"Steel\"]/statBases/MaxHitPoints","wildcard":false}},"#,
                r#""winner":"test.mod.d","condition":"requires mod: Test Mod C","severity":"warning"}],"#,
                r#""diagnostics":[],"summary":{"total_mods":2,"mods_with_conflicts":2,"conflicts_by_severity":{"error":0,"warning":2,"info":0}}}"#,
            )
        );
    }

    #[test]
    fn sqlite_success_manifest_matches_json_rows_and_progress_contract() {
        use std::cell::RefCell;

        thread_local! {
            static PROGRESS: RefCell<Vec<(u32, u32, String)>> = const { RefCell::new(Vec::new()) };
        }

        extern "C" fn record(current: u32, total: u32, phase: *const c_char) {
            let phase = unsafe { CStr::from_ptr(phase) }
                .to_string_lossy()
                .into_owned();
            PROGRESS.with_borrow_mut(|events| events.push((current, total, phase)));
        }

        let fixture =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/mods");
        let temp = TempDir::new();
        let output = temp.path().join("report.sqlite");
        let config = serde_json::json!({
            "mod_paths": [fixture.join("mod_c"), fixture.join("mod_d")],
            "ordered": true,
            "game_version": "1.5",
            "extra": true
        });

        let canonical = analyze_json(config.clone());
        let manifest = analyze_sqlite_raw(config, &output, Some(record));

        assert_eq!(
            PROGRESS.with_borrow_mut(std::mem::take),
            vec![
                (0, 3, String::from("xml")),
                (1, 3, String::from("harmony")),
                (2, 3, String::from("sqlite")),
                (3, 3, String::from("sqlite")),
            ]
        );
        assert_eq!(manifest["format"], "sqlite");
        assert_eq!(manifest["sqlite_schema_version"], 1);
        assert_eq!(manifest["json_schema_version"], 3);
        assert!(manifest.get("conflicts").is_none());
        assert!(manifest.get("diagnostics").is_none());

        let absolute_output = std::path::absolute(&output).unwrap();
        assert_eq!(manifest["path"], absolute_output.display().to_string());
        assert_eq!(manifest["summary"], canonical["summary"]);

        let connection = Connection::open(&output).unwrap();

        let (format, json_schema, status, analysis_incomplete, metadata_json, summary_json): (
            String,
            i64,
            String,
            i64,
            String,
            String,
        ) = connection
            .query_row(
                "SELECT format, json_schema_version, status, analysis_incomplete, metadata_json, summary_json FROM report WHERE id = 1",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .unwrap();

        assert_eq!(format, "rcd-report");
        assert_eq!(json_schema, 3);
        assert_eq!(status, "complete");
        assert_eq!(analysis_incomplete, 1);

        let mut metadata = serde_json::from_str::<serde_json::Value>(&metadata_json).unwrap();
        let mut expected_metadata = canonical["metadata"].clone();
        metadata["timestamp"] = serde_json::Value::String("fixed".into());
        expected_metadata["timestamp"] = serde_json::Value::String("fixed".into());
        assert_eq!(metadata, expected_metadata);

        let summary = serde_json::from_str::<serde_json::Value>(&summary_json).unwrap();
        assert_eq!(summary, canonical["summary"]);

        let mut finding_stmt = connection
            .prepare("SELECT payload_json FROM findings ORDER BY ordinal")
            .unwrap();
        let finding_rows = finding_stmt
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let findings = finding_rows
            .into_iter()
            .map(|payload| serde_json::from_str::<serde_json::Value>(&payload).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            findings,
            canonical["conflicts"].as_array().unwrap().to_vec()
        );

        let mut diagnostic_stmt = connection
            .prepare("SELECT payload_json FROM diagnostics ORDER BY ordinal")
            .unwrap();
        let diagnostic_rows = diagnostic_stmt
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let diagnostics = diagnostic_rows
            .into_iter()
            .map(|payload| serde_json::from_str::<serde_json::Value>(&payload).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            diagnostics,
            canonical["diagnostics"].as_array().unwrap().to_vec()
        );
    }

    #[test]
    fn sqlite_duplicate_and_unreadable_metadata_preserve_all_diagnostics() {
        let root = TempDir::new();
        let first = make_mod(&root.path().join("first"), "Example.Mod", "One", None);
        let second = make_mod(&root.path().join("second"), "example.mod", "Two", None);
        let missing_one = root.path().join("missing-one");
        let missing_two = root.path().join("missing-two");
        let missing_three = root.path().join("missing-three");
        let output = root.path().join("should-not-exist.sqlite");
        let config = serde_json::json!({
            "mod_paths": [&missing_one, &first, &missing_two, &second, &missing_three]
        });

        let legacy = analyze_json(config.clone());
        let sqlite = analyze_sqlite_raw(config, &output, None);
        let expected_error = format!(
            "Duplicate package ID example.mod: {} and {}",
            first.display(),
            second.display()
        );
        assert_eq!(legacy["error"], expected_error);
        assert_eq!(sqlite["error"], expected_error);

        let expected_diagnostics = serde_json::json!([
            expected_about_parse_diagnostic(&missing_one),
            expected_about_parse_diagnostic(&missing_two),
            expected_about_parse_diagnostic(&missing_three),
        ]);

        assert_eq!(legacy["diagnostics"], expected_diagnostics);
        assert_eq!(sqlite["diagnostics"], expected_diagnostics);
        assert!(!output.exists());
    }

    #[test]
    fn sqlite_invalid_and_null_inputs_return_json_errors() {
        let temp = TempDir::new();
        let output = temp.path().join("null-test.sqlite");
        let output_c = CString::new(output.display().to_string()).unwrap();
        let config = CString::new(r#"{"mod_paths":[]}"#).unwrap();

        let null_config =
            unsafe { rcd_analyze_to_sqlite(std::ptr::null(), output_c.as_ptr(), None) };
        let null_config = take_json_response(null_config);
        assert_eq!(null_config["error"], "config_json is null");

        let null_output = unsafe { rcd_analyze_to_sqlite(config.as_ptr(), std::ptr::null(), None) };
        let null_output = take_json_response(null_output);
        assert_eq!(null_output["error"], "output_path is null");

        let invalid_utf8 = CString::new([0xff]).unwrap();
        let invalid_config =
            unsafe { rcd_analyze_to_sqlite(invalid_utf8.as_ptr(), output_c.as_ptr(), None) };
        let invalid_config = take_json_response(invalid_config);
        assert!(
            invalid_config["error"]
                .as_str()
                .unwrap()
                .starts_with("Invalid UTF-8 in config:")
        );

        let invalid_output =
            unsafe { rcd_analyze_to_sqlite(config.as_ptr(), invalid_utf8.as_ptr(), None) };
        let invalid_output = take_json_response(invalid_output);
        assert!(
            invalid_output["error"]
                .as_str()
                .unwrap()
                .starts_with("Invalid UTF-8 in output path:")
        );

        let malformed = CString::new("not json").unwrap();
        let malformed_response =
            unsafe { rcd_analyze_to_sqlite(malformed.as_ptr(), output_c.as_ptr(), None) };
        let malformed_response = take_json_response(malformed_response);
        assert!(
            malformed_response["error"]
                .as_str()
                .unwrap()
                .starts_with("Invalid config JSON:")
        );
    }

    #[test]
    fn sqlite_output_failures_do_not_emit_completion_progress() {
        use std::cell::RefCell;

        thread_local! {
            static PROGRESS: RefCell<Vec<(u32, u32, String)>> = const { RefCell::new(Vec::new()) };
        }

        extern "C" fn record(current: u32, total: u32, phase: *const c_char) {
            let phase = unsafe { CStr::from_ptr(phase) }
                .to_string_lossy()
                .into_owned();
            PROGRESS.with_borrow_mut(|events| events.push((current, total, phase)));
        }

        let temp = TempDir::new();
        let output = temp.path().join("existing.sqlite");
        let sentinel = b"do-not-overwrite";
        std::fs::write(&output, sentinel).unwrap();

        let response =
            analyze_sqlite_raw(serde_json::json!({"mod_paths": []}), &output, Some(record));
        assert!(
            response["error"]
                .as_str()
                .unwrap()
                .contains("destination already exists")
        );
        assert!(
            PROGRESS
                .with_borrow_mut(std::mem::take)
                .into_iter()
                .all(|(current, total, phase)| !(current == 3 && total == 3 && phase == "sqlite"))
        );
        assert_eq!(std::fs::read(&output).unwrap(), sentinel);
    }

    #[test]
    fn sqlite_callback_stage_two_destination_race_preserves_sentinel_and_stops_before_completion() {
        use std::cell::RefCell;

        thread_local! {
            static PROGRESS: RefCell<Vec<(u32, u32, String)>> = const { RefCell::new(Vec::new()) };
            static CALLBACK_IO_ERRORS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
            static CALLBACK_OUTPUT_PATH: RefCell<Option<std::path::PathBuf>> = const { RefCell::new(None) };
        }

        extern "C" fn create_destination_at_sqlite_stage(
            current: u32,
            total: u32,
            phase: *const c_char,
        ) {
            let phase = unsafe { CStr::from_ptr(phase) }
                .to_string_lossy()
                .into_owned();
            PROGRESS.with_borrow_mut(|events| events.push((current, total, phase.clone())));

            if current == 2 && total == 3 && phase == "sqlite" {
                CALLBACK_OUTPUT_PATH.with_borrow(|path| {
                    if let Some(path) = path.as_ref()
                        && let Err(error) = std::fs::write(path, b"callback-sentinel")
                    {
                        CALLBACK_IO_ERRORS.with_borrow_mut(|errors| errors.push(error.to_string()));
                    }
                });
            }
        }

        let temp = TempDir::new();
        let output = temp.path().join("created-during-callback.sqlite");
        CALLBACK_OUTPUT_PATH.with_borrow_mut(|slot| *slot = Some(output.clone()));

        let response = analyze_sqlite_raw(
            serde_json::json!({"mod_paths": []}),
            &output,
            Some(create_destination_at_sqlite_stage),
        );

        assert!(
            CALLBACK_IO_ERRORS.with_borrow(|errors| errors.is_empty()),
            "callback file writes must succeed"
        );
        let events = PROGRESS.with_borrow_mut(std::mem::take);
        assert_eq!(
            events,
            vec![
                (0, 3, String::from("xml")),
                (1, 3, String::from("harmony")),
                (2, 3, String::from("sqlite")),
            ]
        );
        assert!(
            response["error"]
                .as_str()
                .unwrap()
                .contains("destination already exists")
        );
        assert_eq!(std::fs::read(&output).unwrap(), b"callback-sentinel");

        CALLBACK_OUTPUT_PATH.with_borrow_mut(|slot| *slot = None);
    }

    #[test]
    fn sqlite_distinct_outputs_can_run_concurrently() {
        let temp = TempDir::new();
        let first_output = temp.path().join("first.sqlite");
        let second_output = temp.path().join("second.sqlite");
        let first_config = serde_json::json!({"mod_paths": []});
        let second_config = serde_json::json!({"mod_paths": []});

        let first = thread::spawn(move || analyze_sqlite_raw(first_config, &first_output, None));
        let second = thread::spawn(move || analyze_sqlite_raw(second_config, &second_output, None));

        let first = first.join().unwrap();
        let second = second.join().unwrap();

        assert_eq!(first["format"], "sqlite");
        assert_eq!(second["format"], "sqlite");
    }

    #[test]
    fn sqlite_same_target_contention_allows_at_most_one_publication() {
        let temp = TempDir::new();
        let output = temp.path().join("shared.sqlite");
        let barrier = Arc::new(Barrier::new(3));
        let path_a = output.clone();
        let path_b = output.clone();
        let gate_a = barrier.clone();
        let gate_b = barrier.clone();

        let first = thread::spawn(move || {
            gate_a.wait();
            analyze_sqlite_raw(serde_json::json!({"mod_paths": []}), &path_a, None)
        });
        let second = thread::spawn(move || {
            gate_b.wait();
            analyze_sqlite_raw(serde_json::json!({"mod_paths": []}), &path_b, None)
        });

        barrier.wait();
        let first = first.join().unwrap();
        let second = second.join().unwrap();

        let successes =
            usize::from(first.get("error").is_none()) + usize::from(second.get("error").is_none());
        assert!(successes <= 1, "responses: {first:?} {second:?}");
        if output.exists() {
            Connection::open(&output).unwrap();
        }
    }

    #[test]
    fn ffi_diagnostics_preserve_resolution_detector_and_order_precedence() {
        use std::cell::RefCell;
        thread_local! {
            static PROGRESS: RefCell<Vec<(u32, u32, String)>> = const { RefCell::new(Vec::new()) };
        }
        extern "C" fn record(current: u32, total: u32, phase: *const c_char) {
            let phase = unsafe { CStr::from_ptr(phase) }
                .to_string_lossy()
                .into_owned();
            PROGRESS.with_borrow_mut(|events| events.push((current, total, phase)));
        }
        let root = TempDir::new();
        let a = make_mod(root.path(), "a", "A", None);
        let b = make_mod(root.path(), "b", "B", None);
        std::fs::write(a.join("About/About.xml"), "<ModMetaData><packageId>a</packageId><forceLoadAfter><li>b</li></forceLoadAfter></ModMetaData>").unwrap();
        std::fs::create_dir(a.join("Defs")).unwrap();
        std::fs::write(
            a.join("Defs/unnamed.xml"),
            "<Defs><ThingDef><label>Unnamed</label></ThingDef></Defs>",
        )
        .unwrap();
        std::fs::create_dir(b.join("Assemblies")).unwrap();
        std::fs::write(b.join("Assemblies/broken.dll"), "not a DLL").unwrap();
        let raw = analyze_raw(
            serde_json::json!({"mod_paths": [a, b, root.path().join("missing")], "ordered": true, "extra": true}),
            Some(record),
        );
        let report: rcd_core::Report = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            PROGRESS.with_borrow_mut(std::mem::take),
            [(0, 2, "xml".into()), (1, 2, "harmony".into())]
        );
        assert_eq!(
            report
                .diagnostics
                .iter()
                .map(|d| d.code.as_deref().unwrap())
                .collect::<Vec<_>>(),
            [
                "unknown_config_fields",
                "about_parse_failure",
                "xml_unnamed_defs_skipped",
                "harmony_parse_failure",
                "force_load_after_violation",
            ]
        );
        assert!(report.has_error_diagnostics());
        assert!(!report.has_errors());
    }

    #[test]
    fn json_engine_preserves_mixed_rows_and_duplicates_in_both_orders() {
        use rcd_core::{Conflict, DefConflictMechanism, Engine, LoadOrder, ModSummary};
        let root = TempDir::new();
        let a = make_mod(root.path(), "a", "A", None);
        let b = make_mod(root.path(), "b", "B", None);
        let op = |xpath: &str| {
            format!(
                r#"<Operation Class="PatchOperationReplace"><xpath>{xpath}</xpath></Operation>"#
            )
        };
        let conditional = |xpath: &str, name: &str| {
            format!(
                r#"<Operation Class="PatchOperationFindMod"><mods><li>{name}</li></mods><match Class="PatchOperationReplace"><xpath>{xpath}</xpath></match></Operation>"#
            )
        };
        let wild = "Defs/ThingDef/statBases";
        let pawn = "Defs/PawnKindDef[defName='Wolf']/label";
        for (path, ops, label) in [
            (
                &a,
                vec![
                    conditional(wild, "A first"),
                    op(pawn),
                    conditional(wild, "A second"),
                    conditional(wild, "A first"),
                    op("Defs/ThingDef[defName='Steel']/label"),
                ],
                "A",
            ),
            (
                &b,
                vec![
                    conditional("Defs/ThingDef[defName='Steel']/statBases", "B first"),
                    op(pawn),
                    op("Defs/ThingDef[defName='Steel']/description"),
                ],
                "B",
            ),
        ] {
            std::fs::create_dir(path.join("Patches")).unwrap();
            std::fs::write(
                path.join("Patches/ops.xml"),
                format!("<Patch>{}</Patch>", ops.concat()),
            )
            .unwrap();
            std::fs::create_dir(path.join("Defs")).unwrap();
            std::fs::write(path.join("Defs/steel.xml"), format!("<Defs><ThingDef><defName>Steel</defName><label>{label}</label></ThingDef></Defs>")).unwrap();
            std::fs::create_dir(path.join("Assemblies")).unwrap();
            std::fs::copy(
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../tests/fixtures/harmony/dlls/TestPatches.dll"
                ),
                path.join("Assemblies/TestPatches.dll"),
            )
            .unwrap();
        }
        let mut mods = [a, b].map(|path| {
            let mut m = rcd_core::about_xml::parse_about_xml(&path).unwrap();
            m.defs_paths = vec![path.join("Defs")];
            m.patches_paths = vec![path.join("Patches")];
            m.assemblies_paths = vec![path.join("Assemblies")];
            m
        });
        let mut engine = Engine::new();
        engine.add_detector(Box::new(rcd_xml::XmlDetector));
        engine.add_detector(Box::new(rcd_harmony::HarmonyDetector));
        for (winner, condition, middle_condition) in [
            ("b", "requires mod: A first", "requires mod: A second"),
            ("a", "requires mod: B first", "requires mod: B first"),
        ] {
            let order = LoadOrder::new(mods.iter().map(|m| m.package_id.clone()).collect());
            let metadata = rcd_core::report::ReportMetadata {
                timestamp: "2000-01-01T00:00:00Z".into(),
                game_version: Some("1.5".into()),
                order_aware: true,
                mods_scanned: mods.iter().map(ModSummary::from).collect(),
            };
            let owned = engine.analyze(&mods, Some(&order), metadata.clone(), None);
            let json = engine.analyze_json(&mods, Some(&order), metadata, vec![], None);
            assert_eq!(
                serde_json::to_vec(&json).unwrap(),
                serde_json::to_vec(&owned).unwrap()
            );
            assert_eq!(
                serde_json::to_vec_pretty(&json).unwrap(),
                serde_json::to_vec_pretty(&owned).unwrap()
            );
            assert!(json.has_errors());
            assert!(!json.has_error_diagnostics());
            assert_eq!(json.metadata().mods_scanned.len(), 2);
            assert!(json.diagnostics().is_empty());

            let (xml, harmony) = owned.conflicts.split_at(9);
            let methods: Vec<_> = harmony
                .iter()
                .map(|c| match c {
                    Conflict::Harmony(c) => c.target.method_name.as_str(),
                    Conflict::Def(_) => panic!("all XML rows must precede Harmony"),
                })
                .collect();
            assert_eq!(methods, ["Concat", "Format", "IsNullOrEmpty"]);
            let defs: Vec<_> = xml
                .iter()
                .map(|row| match row {
                    Conflict::Def(def) => def,
                    Conflict::Harmony(_) => panic!("Harmony must follow all XML rows"),
                })
                .collect();
            assert!(matches!(
                defs[0].mechanism,
                DefConflictMechanism::DirectReplacement { .. }
            ));
            assert_eq!(defs[1].target.def_type, "PawnKindDef");
            assert!(matches!(
                defs[1].mechanism,
                DefConflictMechanism::XPathOverlap {
                    wildcard: false,
                    ..
                }
            ));
            for (row, cond) in defs[2..5]
                .iter()
                .zip([condition, middle_condition, condition])
            {
                assert_eq!(row.target.def_name, "Steel");
                assert!(matches!(
                    row.mechanism,
                    DefConflictMechanism::XPathOverlap { wildcard: true, .. }
                ));
                assert_eq!(row.winner.as_deref(), Some(winner));
                assert_eq!(row.condition.as_deref(), Some(cond));
                assert_eq!(row.mods[1].package_id, winner);
            }
            assert!(defs[5..8].iter().all(|def| matches!(
                def.mechanism,
                DefConflictMechanism::XPathOnReplacedDef { .. }
            )));
            assert!(matches!(
                defs[8].mechanism,
                DefConflictMechanism::XPathSameDefNonOverlap { .. }
            ));
            assert_eq!(
                serde_json::to_value(owned.summary).unwrap(),
                serde_json::json!({
                    "total_mods": 2, "mods_with_conflicts": 2, "conflicts_by_severity": {"error":6, "warning":1, "info":5}
                })
            );
            mods.reverse();
        }
    }

    fn analyze_json(value: serde_json::Value) -> serde_json::Value {
        serde_json::from_str(&analyze_raw(value, None)).unwrap()
    }

    fn analyze_raw(value: serde_json::Value, progress: Option<ProgressCallback>) -> String {
        let config = CString::new(value.to_string()).unwrap();
        let ptr = unsafe { rcd_analyze(config.as_ptr(), progress) };
        assert!(!ptr.is_null());
        let json = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
        unsafe { rcd_free(ptr) };
        json
    }

    fn analyze_sqlite_raw(
        value: serde_json::Value,
        path: &Path,
        progress: Option<ProgressCallback>,
    ) -> serde_json::Value {
        let config = CString::new(value.to_string()).unwrap();
        let output = CString::new(path.display().to_string()).unwrap();
        let ptr = unsafe { rcd_analyze_to_sqlite(config.as_ptr(), output.as_ptr(), progress) };
        take_json_response(ptr)
    }

    fn take_json_response(ptr: *mut c_char) -> serde_json::Value {
        assert!(!ptr.is_null());
        let response = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
        unsafe { rcd_free(ptr) };
        serde_json::from_str(&response).unwrap()
    }

    fn expected_about_parse_diagnostic(path: &Path) -> serde_json::Value {
        let detail = rcd_core::about_xml::parse_about_xml(path)
            .expect_err("path is intentionally missing")
            .to_string();
        serde_json::json!({
            "affected_mod": serde_json::Value::Null,
            "severity": "error",
            "message": format!("Failed to parse mod at {}: {}", path.display(), detail),
            "source": "metadata_resolution",
            "analysis_incomplete": true,
            "code": "about_parse_failure",
            "params": {
                "path": path.display().to_string(),
                "detail": detail,
            },
        })
    }

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "rcd-ffi-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_mod(
        root: &std::path::Path,
        id: &str,
        name: &str,
        folders: Option<&str>,
    ) -> std::path::PathBuf {
        let path = root.join(id);
        std::fs::create_dir_all(path.join("About")).unwrap();
        std::fs::write(
            path.join("About/About.xml"),
            format!("<ModMetaData><packageId>{id}</packageId><name>{name}</name></ModMetaData>"),
        )
        .unwrap();
        if let Some(folders) = folders {
            std::fs::write(path.join("LoadFolders.xml"), folders).unwrap();
        }
        path
    }

    #[test]
    fn ffi_serializes_conflict_severity_and_diagnostic_impact() {
        let root = TempDir::new();
        let first = make_mod(root.path(), "a", "A", None);
        let second = make_mod(root.path(), "b", "B", None);
        for (path, label) in [(&first, "A"), (&second, "B")] {
            std::fs::create_dir_all(path.join("Defs")).unwrap();
            std::fs::write(path.join("Defs/shared.xml"), format!("<Defs><ThingDef><defName>Steel</defName><label>{label}</label></ThingDef><SongDef><label>unnamed</label></SongDef></Defs>")).unwrap();
        }
        let report = analyze_json(serde_json::json!({"mod_paths": [first, second]}));
        assert_eq!(report["schema_version"], 3);
        assert!(
            report["conflicts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["type"] == "def" && c["severity"] == "error")
        );
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["severity"] == "info" && d["analysis_incomplete"] == true)
        );
    }

    #[test]
    fn omitted_and_valid_config_fields_keep_expected_defaults() {
        let omitted = analyze_json(serde_json::json!({}));
        assert_eq!(omitted["metadata"]["game_version"], serde_json::Value::Null);
        assert_eq!(omitted["metadata"]["order_aware"], false);

        let valid = analyze_json(serde_json::json!({
            "mod_paths": [], "game_version": "1.7.4976 rev44", "ordered": true
        }));
        assert_eq!(valid["metadata"]["game_version"], "1.7.4976 rev44");
        assert_eq!(valid["metadata"]["order_aware"], true);
    }

    #[test]
    fn invalid_known_field_types_return_json_errors() {
        for config in [
            serde_json::json!({"mod_paths": "bad"}),
            serde_json::json!({"mod_paths": ["valid", 7]}),
            serde_json::json!({"game_version": 17}),
            serde_json::json!({"game_version": null}),
            serde_json::json!({"ordered": "yes"}),
        ] {
            assert!(analyze_json(config).get("error").is_some());
        }
    }

    #[test]
    fn unknown_config_keys_warn_without_leaking_values_or_stopping_scan() {
        let root = TempDir::new();
        let path = make_mod(root.path(), "example.mod", "Example", None);
        let report = analyze_json(serde_json::json!({
            "mod_paths": [path], "mystery_z": "secret-value", "mystery_a": true
        }));
        assert_eq!(
            report["metadata"]["mods_scanned"].as_array().unwrap().len(),
            1
        );
        let diagnostics = report["diagnostics"].as_array().unwrap();
        let warning = diagnostics
            .iter()
            .find(|d| d["source"] == "metadata_resolution")
            .unwrap();
        assert_eq!(warning["severity"], "warning");
        assert!(
            warning["message"]
                .as_str()
                .unwrap()
                .find("mystery_a")
                .unwrap()
                < warning["message"]
                    .as_str()
                    .unwrap()
                    .find("mystery_z")
                    .unwrap()
        );
        assert!(
            !warning["message"]
                .as_str()
                .unwrap()
                .contains("secret-value")
        );
    }

    #[test]
    fn all_supplied_mods_are_active_for_loadfolders_conditions() {
        let root = TempDir::new();
        let condition = make_mod(
            root.path(),
            "conditional.mod",
            "Conditional",
            Some(
                "<loadFolders><v1.5><li IfModActive=\"active.mod\">Selected</li></v1.5></loadFolders>",
            ),
        );
        let active = make_mod(root.path(), "active.mod", "Active", None);
        std::fs::create_dir_all(condition.join("Selected/Defs")).unwrap();
        std::fs::write(condition.join("Selected/Defs/broken.xml"), "<broken").unwrap();
        std::fs::create_dir_all(condition.join("Defs")).unwrap();
        let report = analyze_json(serde_json::json!({
            "mod_paths": [condition, active], "game_version": "1.5.4104 rev1"
        }));
        assert!(
            report["diagnostics"].as_array().unwrap().iter().any(|d| {
                d["source"] == "xml_parsing" && d["affected_mod"] == "conditional.mod"
            }),
            "selected conditional path should be scanned: {report}"
        );
    }

    #[test]
    fn ffi_reports_folder_resolution_diagnostics() {
        let root = TempDir::new();
        let path = make_mod(
            root.path(),
            "broken.mod",
            "Broken",
            Some("<loadFolders><v1.5><li>Broken"),
        );
        let report = analyze_json(serde_json::json!({
            "mod_paths": [path], "game_version": "1.5.4104 rev1"
        }));
        assert!(report["diagnostics"].as_array().unwrap().iter().any(|d| {
            d["source"] == "folder_resolution"
                && d["severity"] == "warning"
                && d["affected_mod"] == "broken.mod"
        }));
    }

    #[test]
    fn ffi_marks_ludeon_mods_as_base_content() {
        let root = TempDir::new();
        let path = make_mod(root.path(), "ludeon.rimworld", "Core", None);
        let report = analyze_json(serde_json::json!({"mod_paths": [path]}));
        assert_eq!(
            report["metadata"]["mods_scanned"][0]["is_base_content"],
            true
        );
    }

    #[test]
    fn rcd_analyze_reports_unparseable_mod_paths() {
        let config = serde_json::json!({
            "mod_paths": ["/nonexistent/mod/dir"],
            "game_version": "1.5",
            "ordered": false
        });
        let config_c = CString::new(config.to_string()).unwrap();

        let ptr = unsafe { rcd_analyze(config_c.as_ptr(), None) };
        assert!(!ptr.is_null());

        let json = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
        unsafe { rcd_free(ptr) };

        let report: serde_json::Value = serde_json::from_str(&json).unwrap();
        let diagnostics = report["diagnostics"]
            .as_array()
            .expect("report must have diagnostics");
        assert!(
            diagnostics.iter().any(|d| d["severity"] == "error"
                && d["analysis_incomplete"] == true
                && d["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("Failed to parse mod"))),
            "parse failure must be visible to C# consumers: {}",
            json
        );
    }
}
