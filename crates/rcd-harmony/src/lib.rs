// RimWorld Conflict Detector - Harmony analysis

pub mod attributes;
pub mod conflict;
pub mod discovery;
pub mod manual;
pub mod priority;

use std::panic;
use std::path::Path;

use dotnetdll::prelude::{ReadOptions, Resolution};
use rayon::prelude::*;
use rcd_core::{
    Conflict, Detector, Diagnostic, DiagnosticSource, LoadOrder, Mod, ModSummary, Severity,
};

use crate::attributes::DiscoveredPatch;
use crate::conflict::detect_harmony_conflicts;
use crate::discovery::discover_assemblies_dirs_structured;

/// Detector that finds Harmony patch conflicts across mods.
///
/// For each mod, discovers assemblies, parses Harmony patch attributes from DLLs,
/// then detects conflicts where multiple mods patch the same method.
pub struct HarmonyDetector;

impl Detector for HarmonyDetector {
    fn name(&self) -> &str {
        "harmony"
    }

    fn analyze(&self, mods: &[Mod], order: Option<&LoadOrder>) -> (Vec<Conflict>, Vec<Diagnostic>) {
        // Parallel parsing of mods — each mod's DLL parsing is independent
        let parsed: Vec<_> = mods
            .par_iter()
            .map(|m| {
                let mod_summary = ModSummary::from(m);
                let mut mod_patches: Vec<DiscoveredPatch> = Vec::new();
                let mut diagnostics: Vec<Diagnostic> = Vec::new();

                let (dlls, discovery_errors) =
                    discover_assemblies_dirs_structured(&m.assemblies_paths);
                for warning in discovery_errors {
                    diagnostics.push(Diagnostic {
                        affected_mod: Some(mod_summary.package_id.clone()),
                        severity: Severity::Warning,
                        message: warning.message,
                        source: DiagnosticSource::DllParsing,
                        analysis_incomplete: true,
                        code: Some(warning.code.into()),
                        params: warning.params,
                    });
                }

                for dll_path in dlls {
                    let (patches, assembly_diagnostics) =
                        analyze_assembly(&dll_path, &mod_summary.package_id);
                    mod_patches.extend(patches);
                    diagnostics.extend(assembly_diagnostics);
                }

                (mod_summary, mod_patches, diagnostics)
            })
            .collect();

        // Build all_patches and diagnostics from parsed results
        let mut all_patches: Vec<(ModSummary, Vec<DiscoveredPatch>)> = Vec::new();
        let mut all_diagnostics: Vec<Diagnostic> = Vec::new();

        for (mod_summary, mod_patches, diags) in parsed {
            if !mod_patches.is_empty() {
                all_patches.push((mod_summary, mod_patches));
            }
            all_diagnostics.extend(diags);
        }

        let conflicts = detect_harmony_conflicts(&all_patches, order);
        (conflicts, all_diagnostics)
    }
}

enum AssemblyFailure {
    Read(std::io::Error),
    Parse(String),
    ParsePanic,
}

fn analyze_assembly(path: &Path, mod_id: &str) -> (Vec<DiscoveredPatch>, Vec<Diagnostic>) {
    let dll_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown.dll")
        .to_string();

    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            return (
                Vec::new(),
                shared_failure_diagnostics(mod_id, path, &AssemblyFailure::Read(error)),
            );
        }
    };

    let parse_result = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        Resolution::parse(&bytes, ReadOptions::default())
    }));

    let resolution = match parse_result {
        Ok(Ok(resolution)) => resolution,
        Ok(Err(error)) => {
            return (
                Vec::new(),
                shared_failure_diagnostics(
                    mod_id,
                    path,
                    &AssemblyFailure::Parse(error.to_string()),
                ),
            );
        }
        Err(_) => {
            return (
                Vec::new(),
                shared_failure_diagnostics(mod_id, path, &AssemblyFailure::ParsePanic),
            );
        }
    };

    let (patches, hints, mut diagnostics) = run_extractors_with_resolution(
        mod_id,
        path,
        &resolution,
        &dll_name,
        crate::attributes::extract_harmony_patches,
        crate::manual::extract_manual_hints,
    );
    diagnostics.extend(
        hints
            .iter()
            .map(|hint| manual_hint_diagnostic(mod_id, hint)),
    );

    (patches, diagnostics)
}

fn run_extractors_with_resolution<AttributeExtractor, ManualExtractor>(
    mod_id: &str,
    path: &Path,
    resolution: &Resolution<'_>,
    dll_name: &str,
    attribute_extractor: AttributeExtractor,
    manual_extractor: ManualExtractor,
) -> (
    Vec<DiscoveredPatch>,
    Vec<crate::manual::ManualPatchHint>,
    Vec<Diagnostic>,
)
where
    AttributeExtractor: FnOnce(&Resolution<'_>, &str) -> Vec<DiscoveredPatch> + panic::UnwindSafe,
    ManualExtractor:
        FnOnce(&Resolution<'_>, &str) -> Vec<crate::manual::ManualPatchHint> + panic::UnwindSafe,
{
    let mut diagnostics = Vec::new();

    let patches = match panic::catch_unwind(panic::AssertUnwindSafe(|| {
        attribute_extractor(resolution, dll_name)
    })) {
        Ok(patches) => patches,
        Err(_) => {
            diagnostics.push(harmony_parse_panic_diagnostic(mod_id, dll_name));
            Vec::new()
        }
    };

    let hints = match panic::catch_unwind(panic::AssertUnwindSafe(|| {
        manual_extractor(resolution, dll_name)
    })) {
        Ok(hints) => hints,
        Err(_) => {
            diagnostics.push(manual_scan_panic_diagnostic(mod_id, path));
            Vec::new()
        }
    };

    (patches, hints, diagnostics)
}

fn shared_failure_diagnostics(
    mod_id: &str,
    path: &Path,
    failure: &AssemblyFailure,
) -> Vec<Diagnostic> {
    let dll_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown.dll")
        .to_string();

    match failure {
        AssemblyFailure::Read(error) => vec![
            harmony_parse_failure_diagnostic(mod_id, &dll_name, format!("I/O error: {error}")),
            manual_read_failure_diagnostic(mod_id, path, error),
        ],
        AssemblyFailure::Parse(error) => vec![harmony_parse_failure_diagnostic(
            mod_id,
            &dll_name,
            format!("DLL parse error: {error}"),
        )],
        AssemblyFailure::ParsePanic => vec![
            harmony_parse_panic_diagnostic(mod_id, &dll_name),
            manual_scan_panic_diagnostic(mod_id, path),
        ],
    }
}

fn harmony_parse_failure_diagnostic(mod_id: &str, dll_name: &str, detail: String) -> Diagnostic {
    Diagnostic {
        affected_mod: Some(mod_id.to_owned()),
        severity: Severity::Warning,
        message: format!("Failed to parse Harmony patches from {dll_name}: {detail}"),
        source: DiagnosticSource::DllParsing,
        analysis_incomplete: true,
        code: Some("harmony_parse_failure".into()),
        params: [
            ("dll".into(), dll_name.to_string()),
            ("detail".into(), detail),
        ]
        .into_iter()
        .collect(),
    }
}

fn harmony_parse_panic_diagnostic(mod_id: &str, dll_name: &str) -> Diagnostic {
    Diagnostic {
        affected_mod: Some(mod_id.to_owned()),
        severity: Severity::Warning,
        message: format!("DLL parser panicked while parsing {dll_name} (dotnetdll crash caught)"),
        source: DiagnosticSource::DllParsing,
        analysis_incomplete: true,
        code: Some("harmony_parse_panic".into()),
        params: [("dll".into(), dll_name.to_string())].into_iter().collect(),
    }
}

fn manual_read_failure_diagnostic(mod_id: &str, path: &Path, error: &std::io::Error) -> Diagnostic {
    let path = path.display().to_string();
    Diagnostic {
        affected_mod: Some(mod_id.to_owned()),
        severity: Severity::Warning,
        message: format!("Failed to read DLL for manual patch detection {path}: {error}"),
        source: DiagnosticSource::DllParsing,
        analysis_incomplete: true,
        code: Some("manual_dll_read_failure".into()),
        params: [("path".into(), path), ("detail".into(), error.to_string())]
            .into_iter()
            .collect(),
    }
}

fn manual_scan_panic_diagnostic(mod_id: &str, path: &Path) -> Diagnostic {
    let path = path.display().to_string();
    Diagnostic {
        affected_mod: Some(mod_id.to_owned()),
        severity: Severity::Warning,
        message: format!(
            "Manual patch detection panicked while scanning {path} (caught; results for this DLL may be incomplete)"
        ),
        source: DiagnosticSource::DllParsing,
        analysis_incomplete: true,
        code: Some("manual_dll_scan_panic".into()),
        params: [("path".into(), path)].into_iter().collect(),
    }
}

fn manual_hint_diagnostic(package_id: &str, hint: &crate::manual::ManualPatchHint) -> Diagnostic {
    Diagnostic {
        affected_mod: Some(package_id.to_owned()),
        severity: Severity::Info,
        message: format!(
            "Possible manual patch hint in {}: {} (best-effort heuristic, may be a false positive)",
            hint.dll_name, hint.possible_method
        ),
        source: DiagnosticSource::DllParsing,
        analysis_incomplete: false,
        code: Some("manual_patch_hint".into()),
        params: [
            ("dll".into(), hint.dll_name.clone()),
            ("method".into(), hint.possible_method.clone()),
        ]
        .into_iter()
        .collect(),
    }
}

#[cfg(test)]
mod tests {
    use crate::attributes::DiscoveredPatch;
    use crate::manual::ManualPatchHint;

    fn fixture_dll_path() -> std::path::PathBuf {
        std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/harmony/dlls/TestPatches.dll"
        ))
    }

    fn patch_projection(
        patch: &DiscoveredPatch,
    ) -> (
        String,
        String,
        Option<Vec<String>>,
        i32,
        Vec<String>,
        Vec<String>,
        bool,
        String,
    ) {
        (
            patch
                .target_type
                .clone()
                .unwrap_or_else(|| "<none>".to_string()),
            patch
                .target_method
                .clone()
                .unwrap_or_else(|| "<none>".to_string()),
            patch.parameter_types.clone(),
            patch.priority,
            patch.before.clone(),
            patch.after.clone(),
            patch.returns_bool,
            format!("{:?}", patch.patch_kind),
        )
    }

    fn manual_projection(hint: &ManualPatchHint) -> (Option<String>, String, String) {
        (
            hint.possible_type.clone(),
            hint.possible_method.clone(),
            hint.dll_name.clone(),
        )
    }

    #[test]
    fn wrapper_patch_full_field_snapshot_is_stable() {
        let patches = crate::attributes::parse_harmony_patches(&fixture_dll_path()).unwrap();
        let projected: Vec<_> = patches.iter().map(patch_projection).collect();

        assert_eq!(
            projected,
            vec![
                (
                    "System.String".to_string(),
                    "IsNullOrEmpty".to_string(),
                    None,
                    600,
                    vec!["other.mod".to_string()],
                    vec!["dependency.mod".to_string()],
                    false,
                    "Prefix".to_string(),
                ),
                (
                    "System.String".to_string(),
                    "Concat".to_string(),
                    None,
                    400,
                    vec![],
                    vec![],
                    true,
                    "Prefix".to_string(),
                ),
                (
                    "System.String".to_string(),
                    "Concat".to_string(),
                    None,
                    400,
                    vec![],
                    vec![],
                    false,
                    "Postfix".to_string(),
                ),
                (
                    "<none>".to_string(),
                    "Add".to_string(),
                    None,
                    400,
                    vec![],
                    vec![],
                    true,
                    "Prefix".to_string(),
                ),
                (
                    "System.String".to_string(),
                    "Format".to_string(),
                    Some(vec![
                        "System.String".to_string(),
                        "System.Object".to_string()
                    ]),
                    400,
                    vec![],
                    vec![],
                    true,
                    "Prefix".to_string(),
                ),
                (
                    "<none>".to_string(),
                    "<none>".to_string(),
                    None,
                    400,
                    vec![],
                    vec![],
                    true,
                    "Prefix".to_string(),
                ),
            ],
        );
    }

    #[test]
    fn wrapper_manual_projection_snapshot_is_stable() {
        let hints = crate::manual::detect_manual_patches(&fixture_dll_path()).unwrap();
        let projected: Vec<_> = hints.iter().map(manual_projection).collect();

        assert_eq!(projected, Vec::<(Option<String>, String, String)>::new());
    }

    fn diagnostic_codes(diags: &[rcd_core::Diagnostic]) -> Vec<&str> {
        diags
            .iter()
            .map(|d| d.code.as_deref().unwrap_or("<none>"))
            .collect()
    }

    #[test]
    fn borrowed_extractors_match_public_wrappers_for_fixture() {
        use dotnetdll::prelude::{ReadOptions, Resolution};

        let dll_path = fixture_dll_path();
        let bytes = std::fs::read(&dll_path).unwrap();
        let resolution = Resolution::parse(&bytes, ReadOptions::default()).unwrap();

        let borrowed_patches =
            crate::attributes::extract_harmony_patches(&resolution, "TestPatches.dll");
        let wrapper_patches = crate::attributes::parse_harmony_patches(&dll_path).unwrap();
        let borrowed_patch_projection: Vec<_> =
            borrowed_patches.iter().map(patch_projection).collect();
        let wrapper_patch_projection: Vec<_> =
            wrapper_patches.iter().map(patch_projection).collect();
        assert_eq!(borrowed_patch_projection, wrapper_patch_projection);

        let borrowed_hints = crate::manual::extract_manual_hints(&resolution, "TestPatches.dll");
        let wrapper_hints = crate::manual::detect_manual_patches(&dll_path).unwrap();
        let borrowed_hint_projection: Vec<_> =
            borrowed_hints.iter().map(manual_projection).collect();
        let wrapper_hint_projection: Vec<_> = wrapper_hints.iter().map(manual_projection).collect();
        assert_eq!(borrowed_hint_projection, wrapper_hint_projection);
    }

    #[test]
    fn shared_failure_mapping_matches_legacy_codes_and_payloads() {
        use std::io;
        use std::path::Path;

        let missing_path = Path::new("/missing/path/missing.dll");
        let read_diags = super::shared_failure_diagnostics(
            "example.mod",
            missing_path,
            &super::AssemblyFailure::Read(io::Error::new(io::ErrorKind::NotFound, "missing dll")),
        );
        assert_eq!(
            diagnostic_codes(&read_diags),
            vec!["harmony_parse_failure", "manual_dll_read_failure"]
        );
        assert_eq!(read_diags[0].source, rcd_core::DiagnosticSource::DllParsing);
        assert_eq!(read_diags[0].severity, rcd_core::Severity::Warning);
        assert!(read_diags[0].analysis_incomplete);
        assert!(read_diags[0].message.contains("I/O error:"));
        assert_eq!(read_diags[0].params["dll"], "missing.dll");
        assert!(read_diags[0].params["detail"].contains("I/O error:"));
        assert_eq!(read_diags[1].source, rcd_core::DiagnosticSource::DllParsing);
        assert_eq!(read_diags[1].severity, rcd_core::Severity::Warning);
        assert!(read_diags[1].analysis_incomplete);
        assert_eq!(
            read_diags[1].params["path"],
            missing_path.display().to_string()
        );
        assert_eq!(read_diags[1].params["detail"], "missing dll");

        let parse_diags = super::shared_failure_diagnostics(
            "example.mod",
            Path::new("/tmp/invalid.dll"),
            &super::AssemblyFailure::Parse("bad metadata".to_string()),
        );
        assert_eq!(
            diagnostic_codes(&parse_diags),
            vec!["harmony_parse_failure"]
        );
        assert_eq!(parse_diags[0].params["dll"], "invalid.dll");
        assert!(parse_diags[0].message.contains("DLL parse error:"));
        assert!(parse_diags[0].params["detail"].contains("DLL parse error:"));

        let panic_diags = super::shared_failure_diagnostics(
            "example.mod",
            Path::new("/tmp/panic.dll"),
            &super::AssemblyFailure::ParsePanic,
        );
        assert_eq!(
            diagnostic_codes(&panic_diags),
            vec!["harmony_parse_panic", "manual_dll_scan_panic"]
        );
        assert_eq!(panic_diags[0].params["dll"], "panic.dll");
        assert_eq!(panic_diags[1].params["path"], "/tmp/panic.dll");
    }

    #[test]
    fn extraction_panics_do_not_suppress_other_pass_outputs() {
        use dotnetdll::prelude::{ReadOptions, Resolution};

        let dll_path = fixture_dll_path();
        let bytes = std::fs::read(&dll_path).unwrap();
        let resolution = Resolution::parse(&bytes, ReadOptions::default()).unwrap();

        let manual_hint = crate::manual::ManualPatchHint {
            possible_type: Some("TestPatches.ManualOnly".to_string()),
            possible_method: "ManualOnlyMethod".to_string(),
            dll_name: "TestPatches.dll".to_string(),
        };

        let (patches_attr_panics, hints_attr_panics, diags_attr_panics) =
            super::run_extractors_with_resolution(
                "example.mod",
                &dll_path,
                &resolution,
                "TestPatches.dll",
                |_resolution, _dll_name| -> Vec<crate::attributes::DiscoveredPatch> {
                    panic!("attribute panic")
                },
                |_resolution, _dll_name| vec![manual_hint.clone()],
            );
        assert!(patches_attr_panics.is_empty());
        let projected_hints_attr_panics: Vec<_> =
            hints_attr_panics.iter().map(manual_projection).collect();
        assert_eq!(
            projected_hints_attr_panics,
            vec![manual_projection(&manual_hint)]
        );
        assert_eq!(
            diagnostic_codes(&diags_attr_panics),
            vec!["harmony_parse_panic"]
        );

        let patch = crate::attributes::DiscoveredPatch {
            target_type: Some("System.String".to_string()),
            target_method: Some("Concat".to_string()),
            parameter_types: None,
            patch_kind: rcd_core::conflict::HarmonyPatchKind::Prefix,
            priority: 400,
            before: vec![],
            after: vec![],
            returns_bool: true,
            dll_name: "TestPatches.dll".to_string(),
        };

        let (patches_manual_panics, hints_manual_panics, diags_manual_panics) =
            super::run_extractors_with_resolution(
                "example.mod",
                &dll_path,
                &resolution,
                "TestPatches.dll",
                |_resolution, _dll_name| vec![patch.clone()],
                |_resolution, _dll_name| -> Vec<crate::manual::ManualPatchHint> {
                    panic!("manual panic")
                },
            );
        let projected_patches_manual_panics: Vec<_> =
            patches_manual_panics.iter().map(patch_projection).collect();
        assert_eq!(
            projected_patches_manual_panics,
            vec![patch_projection(&patch)]
        );
        assert!(hints_manual_panics.is_empty());
        assert_eq!(
            diagnostic_codes(&diags_manual_panics),
            vec!["manual_dll_scan_panic"]
        );
    }

    #[test]
    fn analyze_assembly_read_and_parse_failures_match_legacy_behavior() {
        use tempfile::tempdir;

        let missing = tempdir().unwrap().path().join("missing.dll");
        let (missing_patches, missing_diags) = super::analyze_assembly(&missing, "example.mod");
        assert!(missing_patches.is_empty());
        assert_eq!(
            diagnostic_codes(&missing_diags),
            vec!["harmony_parse_failure", "manual_dll_read_failure"]
        );

        let dir = tempdir().unwrap();
        let invalid_path = dir.path().join("invalid.dll");
        std::fs::write(&invalid_path, b"not a dll").unwrap();
        let (invalid_patches, invalid_diags) =
            super::analyze_assembly(&invalid_path, "example.mod");
        assert!(invalid_patches.is_empty());
        assert_eq!(
            diagnostic_codes(&invalid_diags),
            vec!["harmony_parse_failure"]
        );
    }

    #[test]
    fn missing_manual_dll_produces_incomplete_warning() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.dll");
        let error = std::fs::read(&path).unwrap_err();

        let diagnostics = super::shared_failure_diagnostics(
            "example.mod",
            &path,
            &super::AssemblyFailure::Read(error),
        );
        assert_eq!(diagnostics.len(), 2);
        let manual = &diagnostics[1];
        assert_eq!(manual.code.as_deref(), Some("manual_dll_read_failure"));
        assert_eq!(manual.params["path"], path.display().to_string());
        assert!(!manual.params["detail"].is_empty());
        assert_eq!(manual.severity, rcd_core::Severity::Warning);
        assert!(manual.analysis_incomplete);
        assert!(manual.message.contains(&path.display().to_string()));
    }

    #[cfg(unix)]
    #[test]
    fn skipped_assembly_symlink_is_an_incomplete_diagnostic() {
        use rcd_core::Detector;
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("About")).unwrap();
        std::fs::write(
            root.path().join("About/About.xml"),
            "<ModMetaData><packageId>test.symlink</packageId></ModMetaData>",
        )
        .unwrap();
        std::fs::create_dir(root.path().join("Assemblies")).unwrap();
        symlink("missing.dll", root.path().join("Assemblies/skipped.dll")).unwrap();
        let mut m = rcd_core::about_xml::parse_about_xml(root.path()).unwrap();
        m.assemblies_paths = vec![root.path().join("Assemblies")];
        let (_, diags) = crate::HarmonyDetector.analyze(&[m], None);
        let warning = diags
            .iter()
            .find(|d| d.message.contains("skipped.dll"))
            .unwrap();
        assert_eq!(warning.code.as_deref(), Some("content_symlink_skipped"));
        assert!(warning.params["path"].contains("skipped.dll"));
        assert!(
            diags
                .iter()
                .any(|d| d.analysis_incomplete && d.message.contains("skipped.dll")),
            "{diags:?}"
        );
    }

    #[test]
    fn failed_dll_analysis_is_incomplete() {
        use rcd_core::Detector;
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("About")).unwrap();
        std::fs::write(
            root.path().join("About/About.xml"),
            "<ModMetaData><packageId>test.broken</packageId></ModMetaData>",
        )
        .unwrap();
        std::fs::create_dir(root.path().join("Assemblies")).unwrap();
        std::fs::write(root.path().join("Assemblies/broken.dll"), b"not a dll").unwrap();
        let mut m = rcd_core::about_xml::parse_about_xml(root.path()).unwrap();
        m.assemblies_paths = vec![root.path().join("Assemblies")];
        let (_, diags) = crate::HarmonyDetector.analyze(&[m], None);
        assert!(
            diags
                .iter()
                .any(|d| d.analysis_incomplete && d.message.contains("Failed to parse Harmony")),
            "{diags:?}"
        );
    }

    #[test]
    fn manual_hint_diagnostic_is_not_incomplete() {
        let hint = crate::manual::ManualPatchHint {
            possible_type: None,
            possible_method: "Kill".into(),
            dll_name: "mod.dll".into(),
        };
        let d = super::manual_hint_diagnostic("test.mod", &hint);
        assert_eq!(d.code.as_deref(), Some("manual_patch_hint"));
        assert_eq!(d.params["dll"], "mod.dll");
        assert_eq!(d.params["method"], "Kill");
        assert_eq!(d.severity, rcd_core::Severity::Info);
        assert!(!d.analysis_incomplete);
    }

    #[test]
    fn analyze_with_no_assemblies_emits_no_diagnostics() {
        use crate::HarmonyDetector;
        use rcd_core::Detector;

        let m = rcd_core::Mod {
            package_id: "test.panic".to_string(),
            name: "Panic Test".to_string(),
            author: None,
            is_base_content: false,
            root_path: std::path::PathBuf::new(),
            supported_versions: vec![],
            dependencies: vec![],
            incompatibilities: vec![],
            load_before: vec![],
            load_after: vec![],
            force_load_before: vec![],
            force_load_after: vec![],
            defs_paths: vec![],
            patches_paths: vec![],
            assemblies_paths: vec![],
        };

        // The panic arm of the manual-scan match is intentionally uncovered
        // in-tree (no crash fixture by design); this test pins the non-panic
        // contract only: no assemblies → no diagnostics.
        let (_conflicts, diagnostics) = HarmonyDetector.analyze(&[m], None);
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn analyze_emits_manual_patch_diagnostics() {
        use crate::HarmonyDetector;
        use rcd_core::{Detector, Severity};

        // Create a minimal mod pointing to the test DLL directory
        let dll_dir = std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/harmony/dlls"
        ));
        let m = rcd_core::Mod {
            package_id: "test.mod".to_string(),
            name: "Test Mod".to_string(),
            author: Some("Test".to_string()),
            is_base_content: false,
            root_path: dll_dir.clone(),
            supported_versions: vec![],
            dependencies: vec![],
            incompatibilities: vec![],
            load_before: vec![],
            load_after: vec![],
            force_load_before: vec![],
            force_load_after: vec![],
            defs_paths: vec![],
            patches_paths: vec![],
            assemblies_paths: vec![dll_dir],
        };

        let detector = HarmonyDetector;
        let (_conflicts, diagnostics) = detector.analyze(&[m], None);

        // The test DLL produces 0 manual hints (confirmed by running
        // detect_manual_patches_does_not_crash_on_valid_dll test).
        // We verify that the analyzer doesn't crash when calling detect_manual_patches,
        // and that any hints that might be emitted have the correct severity.
        let manual_diags: Vec<_> = diagnostics
            .iter()
            .filter(|d| d.message.contains("manual patch hint"))
            .collect();

        // With the test DLL producing 0 hints, there should be 0 manual patch diagnostics
        println!("Manual patch diagnostics found: {}", manual_diags.len());

        // If any are found (shouldn't happen with current test DLL, but future-proof),
        // verify they are Info-level with the expected disclaimer
        for d in &manual_diags {
            assert_eq!(d.severity, Severity::Info);
            assert!(!d.analysis_incomplete);
            assert!(d.message.contains("best-effort"));
        }
    }
}
