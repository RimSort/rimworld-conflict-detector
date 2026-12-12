use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn rcd() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rcd"))
}

fn write_about(mod_dir: &Path, xml: &str) {
    let about = mod_dir.join("About");
    fs::create_dir_all(&about).unwrap();
    fs::write(about.join("About.xml"), xml).unwrap();
}

fn fixtures_mod_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("tests/fixtures/mods")
        .join(name)
}

fn run_scan_sqlite(output_path: &Path, mod_paths: &[&Path]) -> Output {
    let mut command = rcd();
    command
        .args(["scan", "--format", "sqlite", "--output"])
        .arg(output_path)
        .arg("--mods");
    for path in mod_paths {
        command.arg(path);
    }
    command.output().unwrap()
}

fn parse_manifest(output: &Output) -> Value {
    serde_json::from_slice::<Value>(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout must be JSON ({error}); stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn open_readonly(path: &Path) -> Connection {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

fn assert_completed_report(path: &Path) {
    let db = open_readonly(path);
    let status: String = db
        .query_row("SELECT status FROM report WHERE id = 1", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(status, "complete");
    let version: u32 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 1);
}

#[test]
fn sqlite_scan_outputs_manifest_and_queryable_report() {
    let output_dir = tempfile::tempdir().unwrap();
    let sqlite_path = {
        #[cfg(unix)]
        {
            let real_dir = output_dir.path().join("real");
            let alias_dir = output_dir.path().join("alias");
            fs::create_dir_all(&real_dir).unwrap();
            std::os::unix::fs::symlink(&real_dir, &alias_dir).unwrap();
            alias_dir.join("scan.sqlite")
        }
        #[cfg(not(unix))]
        {
            output_dir.path().join("scan.sqlite")
        }
    };
    let mod_a = fixtures_mod_path("mod_a");
    let mod_b = fixtures_mod_path("mod_b");

    let out = run_scan_sqlite(&sqlite_path, &[&mod_a, &mod_b]);
    assert_eq!(out.status.code(), Some(1));

    let manifest = parse_manifest(&out);
    assert_eq!(manifest["format"], "sqlite");
    assert_eq!(manifest["sqlite_schema_version"], 1);
    assert_eq!(manifest["json_schema_version"], 3);
    assert_eq!(
        manifest["path"],
        std::path::absolute(&sqlite_path).unwrap().to_str().unwrap()
    );
    assert!(manifest["summary"]["total_mods"].as_u64().unwrap() >= 2);

    assert!(sqlite_path.is_file());
    assert_completed_report(&sqlite_path);
}

#[test]
fn sqlite_requires_output_and_rejects_output_with_other_formats() {
    let mod_a = fixtures_mod_path("mod_a");
    let mod_b = fixtures_mod_path("mod_b");
    let output_dir = tempfile::tempdir().unwrap();
    let sqlite_path = output_dir.path().join("report.sqlite");

    let missing_output = rcd()
        .args([
            "scan",
            "--format",
            "sqlite",
            "--mods",
            mod_a.to_str().unwrap(),
            mod_b.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(missing_output.status.code(), Some(2));
    assert!(!sqlite_path.exists());
    assert!(!String::from_utf8_lossy(&missing_output.stderr).contains("panicked"));

    for format in ["json", "human"] {
        let out = rcd()
            .args(["scan", "--format", format, "--output"])
            .arg(&sqlite_path)
            .args(["--mods", mod_a.to_str().unwrap(), mod_b.to_str().unwrap()])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "format={format}");
        assert!(
            !sqlite_path.exists(),
            "format={format} unexpectedly wrote file"
        );
    }
}

#[test]
fn sqlite_list_mods_rejects_before_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let output_path = dir.path().join("list.sqlite");
    let missing = dir.path().join("does-not-exist");

    let no_output = rcd()
        .args(["list-mods", "--format", "sqlite", "--dir"])
        .arg(&missing)
        .output()
        .unwrap();
    assert_eq!(no_output.status.code(), Some(2));
    let no_output_stderr = String::from_utf8_lossy(&no_output.stderr);
    assert!(no_output_stderr.to_lowercase().contains("sqlite"));
    assert!(
        !no_output_stderr.contains("does not exist"),
        "list-mods should reject SQLite before path resolution: {no_output_stderr}"
    );
    assert!(!no_output_stderr.contains("panicked"));
    assert!(!output_path.exists());

    let with_output = rcd()
        .args(["list-mods", "--format", "sqlite", "--dir"])
        .arg(&missing)
        .args(["--output"])
        .arg(&output_path)
        .output()
        .unwrap();

    assert_eq!(with_output.status.code(), Some(2));
    let with_output_stderr = String::from_utf8_lossy(&with_output.stderr);
    assert!(with_output_stderr.to_lowercase().contains("output"));
    assert!(
        !with_output_stderr.contains("does not exist"),
        "list-mods should reject --output before path resolution: {with_output_stderr}"
    );
    assert!(!with_output_stderr.contains("panicked"));
    assert!(!output_path.exists());
}

#[test]
fn sqlite_scan_exit_codes_0_1_2_3_and_total_failure_still_exports() {
    let root = tempfile::tempdir().unwrap();

    let clean_a = root.path().join("CleanA");
    let clean_b = root.path().join("CleanB");
    write_about(
        &clean_a,
        "<ModMetaData><packageId>clean.a</packageId><name>CleanA</name></ModMetaData>",
    );
    write_about(
        &clean_b,
        "<ModMetaData><packageId>clean.b</packageId><name>CleanB</name></ModMetaData>",
    );
    fs::create_dir_all(clean_a.join("Defs")).unwrap();
    fs::create_dir_all(clean_b.join("Defs")).unwrap();
    fs::write(
        clean_a.join("Defs/one.xml"),
        "<Defs><ThingDef><defName>A</defName><label>a</label></ThingDef></Defs>",
    )
    .unwrap();
    fs::write(
        clean_b.join("Defs/two.xml"),
        "<Defs><ThingDef><defName>B</defName><label>b</label></ThingDef></Defs>",
    )
    .unwrap();

    let conflict_a = root.path().join("ConflictA");
    let conflict_b = root.path().join("ConflictB");
    write_about(
        &conflict_a,
        "<ModMetaData><packageId>conflict.a</packageId><name>ConflictA</name></ModMetaData>",
    );
    write_about(
        &conflict_b,
        "<ModMetaData><packageId>conflict.b</packageId><name>ConflictB</name></ModMetaData>",
    );
    fs::create_dir_all(conflict_a.join("Defs")).unwrap();
    fs::create_dir_all(conflict_b.join("Defs")).unwrap();
    fs::write(
        conflict_a.join("Defs/shared.xml"),
        "<Defs><ThingDef><defName>Shared</defName><label>A</label></ThingDef></Defs>",
    )
    .unwrap();
    fs::write(
        conflict_b.join("Defs/shared.xml"),
        "<Defs><ThingDef><defName>Shared</defName><label>B</label></ThingDef></Defs>",
    )
    .unwrap();

    let broken = root.path().join("Broken");
    write_about(&broken, "<ModMetaData><packageId>");

    let scenario_dir = tempfile::tempdir().unwrap();
    let exit0_path = scenario_dir.path().join("exit0.sqlite");
    let exit1_path = scenario_dir.path().join("exit1.sqlite");
    let exit2_path = scenario_dir.path().join("exit2.sqlite");
    let exit3_path = scenario_dir.path().join("exit3.sqlite");

    let exit0 = run_scan_sqlite(&exit0_path, &[&clean_a, &clean_b]);
    assert_eq!(exit0.status.code(), Some(0));
    assert_completed_report(&exit0_path);

    let exit1 = run_scan_sqlite(&exit1_path, &[&conflict_a, &conflict_b]);
    assert_eq!(exit1.status.code(), Some(1));
    assert_completed_report(&exit1_path);

    let exit2 = run_scan_sqlite(&exit2_path, &[&broken, &broken]);
    assert_eq!(exit2.status.code(), Some(2));
    let exit2_manifest = parse_manifest(&exit2);
    assert_eq!(exit2_manifest["format"], "sqlite");
    assert_completed_report(&exit2_path);

    let exit3 = run_scan_sqlite(&exit3_path, &[&broken, &clean_a]);
    assert_eq!(exit3.status.code(), Some(3));
    assert_completed_report(&exit3_path);
}
