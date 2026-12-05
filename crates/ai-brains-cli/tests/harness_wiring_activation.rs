//! T245 PART A — hermetic `all-ready` list token + vault-free harness CLI (AC1/AC10/AC11/AC14).

#![allow(clippy::disallowed_methods)]
#![allow(non_snake_case)]

mod common;

use rstest::rstest;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

/// Absolute-home command used only by the intentional whitespace-home refusal
/// cases. Supported-path filesystem cases use [`common::RelativeHarnessHome`].
fn hermetic_harness_cmd(home: &Path) -> assert_cmd::Command {
    let mut cmd = common::hermetic_bin_no_key(); // vault-path-free harness
    cmd.env("USERPROFILE", home);
    cmd.env("HOME", home);
    cmd.env("PATH", ""); // T235 F32 PATH scrub
    cmd.env("SystemRoot", r"Z:\Win"); // deterministic supported exe
    cmd
}

/// T374 F11 portable fixture: relative `home`, child cwd beneath `T374 Temp Parent`.
fn harness_cmd(case: &common::RelativeHarnessHome) -> assert_cmd::Command {
    let mut cmd = common::hermetic_bin_no_key();
    case.apply(&mut cmd);
    cmd
}

fn harness_case() -> common::RelativeHarnessHome {
    common::RelativeHarnessHome::new()
}

fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if !root.exists() {
        return out;
    }
    fn rec(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    rec(&p, out);
                } else {
                    out.push(p);
                }
            }
        }
    }
    rec(root, &mut out);
    out.sort();
    out
}

fn combined(output: &std::process::Output) -> String {
    let mut s = String::new();
    s.push_str(&String::from_utf8_lossy(&output.stdout));
    s.push_str(&String::from_utf8_lossy(&output.stderr));
    s
}

/// T253 AC12: `install --harness all-ready --dry-run` plans five ready backends and writes nothing.
#[test]
fn harness_wiring_activation__all_ready_dry_run__zero_writes() {
    let case = harness_case();
    let home = case.home();
    let before = walk_files(home);

    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "all-ready", "--dry-run"])
        .output()
        .expect("all-ready dry-run");

    let text = combined(&out);
    assert_eq!(
        out.status.code(),
        Some(0),
        "all-ready dry-run must exit 0; out={text}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
    assert!(
        stdout.contains("grok")
            && stdout.contains("agy")
            && stdout.contains("opencode")
            && stdout.contains("claude")
            && stdout.contains("codex"),
        "stdout must mention five ready plans; got: {stdout}"
    );
    assert!(
        stdout.contains("[dry-run]"),
        "must print dry-run plans; got: {stdout}"
    );
    assert!(
        stdout.contains("/hooks") && stdout.contains("ai-brains-capture"),
        "Codex dry-run must print /hooks trust next-action; got: {stdout}"
    );
    let after = walk_files(home);
    assert_eq!(
        before, after,
        "dry-run must not write files under temp home"
    );
}

/// AC10: unknown `--harness foo` exits 2.
#[test]
fn harness_wiring_activation__unknown_harness_foo__exit_2() {
    let case = harness_case();
    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "foo", "--dry-run"])
        .output()
        .expect("unknown harness foo");
    assert_eq!(
        out.status.code(),
        Some(2),
        "unknown --harness foo must exit 2; out={}",
        combined(&out)
    );
}

/// AC10: `allready` (no hyphen) is not the list token — exit 2.
#[test]
fn harness_wiring_activation__unknown_harness_allready__exit_2() {
    let case = harness_case();
    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "allready", "--dry-run"])
        .output()
        .expect("unknown harness allready");
    assert_eq!(
        out.status.code(),
        Some(2),
        "unknown --harness allready must exit 2; out={}",
        combined(&out)
    );
}

#[test]
fn harness_wiring_activation__all_still_accepted() {
    let case = harness_case();
    let home = case.home();
    let before = walk_files(home);
    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "all", "--dry-run"])
        .output()
        .expect("all dry-run");
    let text = combined(&out);
    assert_eq!(
        out.status.code(),
        Some(0),
        "--harness all dry-run must exit 0; out={text}"
    );
    assert_eq!(before, walk_files(home), "all dry-run writes nothing");
}

/// reset-decline does not use resolve_harness_list; `all-ready` stays unknown (exit 2).
#[test]
fn harness_wiring_activation__reset_decline_all_ready__exit_2() {
    let case = harness_case();
    let out = harness_cmd(&case)
        .args(["harness", "reset-decline", "--harness", "all-ready"])
        .output()
        .expect("reset-decline all-ready");
    assert_eq!(
        out.status.code(),
        Some(2),
        "reset-decline --harness all-ready must exit 2; out={}",
        combined(&out)
    );
}

/// AC14: `harness status` works without a vault path.
#[test]
fn harness_wiring_activation__status__vault_path_free() {
    let case = harness_case();
    let out = harness_cmd(&case)
        .args(["harness", "status"])
        .output()
        .expect("harness status");
    let text = combined(&out);
    assert_eq!(
        out.status.code(),
        Some(0),
        "harness status without vault must exit 0; out={text}"
    );
    assert!(
        text.to_ascii_lowercase().contains("harness"),
        "status should mention harnesses; got: {text}"
    );
}

/// AC11 C7: existing grok writer targets stay under the hermetic home.
#[test]
fn harness_wiring_activation__yes_grok__targets_under_home() {
    let case = harness_case();
    let home = case.home();
    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "grok", "--yes"])
        .output()
        .expect("grok --yes");
    let text = combined(&out);
    assert_eq!(
        out.status.code(),
        Some(0),
        "grok --yes must exit 0 in temp home; out={text}"
    );
    let written = walk_files(home);
    assert!(
        !written.is_empty(),
        "grok --yes should write hook files under temp home"
    );
    for path in &written {
        assert!(
            path.starts_with(home),
            "C7: written path {} not under {}",
            path.display(),
            home.display()
        );
    }
}

/// AC2: `all-ready --yes` with CLI home writes IDE + plugin bundle; no top-level CLI hooks.json.
#[test]
fn harness_wiring_activation__all_ready_yes__with_cli_dir__bundle_and_ok() {
    let case = harness_case();
    let home = case.home();
    std::fs::create_dir_all(home.join(".gemini").join("antigravity-cli")).expect("cli home");
    std::fs::create_dir_all(home.join(".grok")).expect("grok");
    std::fs::create_dir_all(home.join(".config").join("opencode")).expect("opencode");

    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "all-ready", "--yes"])
        .output()
        .expect("all-ready --yes");
    let text = combined(&out);
    assert_eq!(
        out.status.code(),
        Some(0),
        "all-ready --yes must exit 0; out={text}"
    );

    assert!(
        home.join(".grok")
            .join("hooks")
            .join("ai-brains.json")
            .is_file()
    );
    assert!(
        home.join(".gemini")
            .join("config")
            .join("hooks.json")
            .is_file()
    );
    let bundle = home
        .join(".gemini")
        .join("antigravity-cli")
        .join("plugins")
        .join("ai-brains-capture");
    assert!(bundle.join("plugin.json").is_file(), "plugin.json missing");
    assert!(
        bundle.join("hooks.json").is_file(),
        "bundle hooks.json missing"
    );
    assert!(
        !home
            .join(".gemini")
            .join("antigravity-cli")
            .join("hooks.json")
            .exists(),
        "must not write top-level antigravity-cli/hooks.json"
    );
    assert!(
        home.join(".config")
            .join("opencode")
            .join("plugins")
            .join("ai-brains-capture.js")
            .is_file()
    );
    assert!(
        home.join(".claude").join("settings.json").is_file(),
        "claude settings.json written"
    );
    assert!(
        home.join(".ai-brains")
            .join("hooks")
            .join("claude-capture.ps1")
            .is_file(),
        "claude wrapper written"
    );
    assert!(
        home.join(".codex").join("hooks.json").is_file(),
        "codex hooks.json written"
    );
    assert!(
        home.join(".ai-brains")
            .join("hooks")
            .join("codex-capture.ps1")
            .is_file(),
        "codex wrapper written"
    );
    assert!(
        !home.join(".codex").join("config.toml").exists(),
        "must not create Codex config.toml"
    );

    let plugin: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(bundle.join("plugin.json")).expect("read"))
            .expect("plugin json");
    assert_eq!(plugin["name"], "ai-brains-capture");
    assert_eq!(
        plugin["$schema"].as_str(),
        Some("https://antigravity.google/schemas/v1/plugin.json")
    );
    assert!(
        plugin["name"]
            .as_str()
            .expect("name")
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "AC19 plugin name charset"
    );

    // T374: both managed files carry the same supported, unquoted PowerShell line.
    let ide: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(home.join(".gemini").join("config").join("hooks.json"))
            .expect("ide"),
    )
    .expect("ide json");
    let bundle_v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(bundle.join("hooks.json")).expect("bundle"))
            .expect("bundle json");
    let ide_cmd = ide["ai-brains-capture"]["Stop"][0]["command"]
        .as_str()
        .expect("ide cmd");
    let bundle_cmd = bundle_v["ai-brains-capture"]["Stop"][0]["command"]
        .as_str()
        .expect("bundle cmd");
    assert_eq!(
        ide_cmd, bundle_cmd,
        "IDE and bundle Stop commands must match"
    );
    assert!(
        ide_cmd.starts_with(r"Z:\Win\System32\WindowsPowerShell\v1.0\powershell.exe "),
        "expected supported synthetic exe: {ide_cmd}"
    );
    let expected_wrapper = Path::new("home")
        .join(".ai-brains")
        .join("hooks")
        .join("agy-stop.ps1");
    assert!(
        ide_cmd.contains(&format!("-File {}", expected_wrapper.display())),
        "{ide_cmd}"
    );
    assert!(
        !ide_cmd.contains('"'),
        "AGY -File line must stay unquoted: {ide_cmd}"
    );

    let status = harness_cmd(&case)
        .args(["harness", "status", "--format", "json"])
        .output()
        .expect("status");
    assert_eq!(status.status.code(), Some(0), "{}", combined(&status));
    let report: serde_json::Value = serde_json::from_slice(&status.stdout).expect("status json");
    assert_eq!(report["schema_version"], 1, "AC14 schema_version frozen");
    for id in ["grok", "agy", "opencode", "claude", "codex"] {
        let row = report["harnesses"]
            .as_array()
            .expect("harnesses")
            .iter()
            .find(|h| h["id"] == id)
            .unwrap_or_else(|| panic!("missing {id}"));
        assert_eq!(row["wiring"], "ok", "{id} wiring={row}");
        assert_eq!(row["install_ready"], true, "{id} install_ready={row}");
    }
}

/// AC3: without antigravity-cli, AGY writes only IDE config/hooks.json.
#[test]
fn harness_wiring_activation__all_ready_yes__without_cli_dir__no_antigravity_cli() {
    let case = harness_case();
    let home = case.home();

    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "agy", "--yes"])
        .output()
        .expect("agy --yes");
    assert_eq!(out.status.code(), Some(0), "{}", combined(&out));
    assert!(
        home.join(".gemini")
            .join("config")
            .join("hooks.json")
            .is_file()
    );
    assert!(
        !home.join(".gemini").join("antigravity-cli").exists(),
        "must not create antigravity-cli"
    );
}

/// T374 F11: the same positive AGY install must also pass under a normal parent
/// (no whitespace), proving the relative-home fixture is parent-name agnostic.
#[test]
fn harness_wiring_activation__agy_yes__normal_parent_relative_home__installs() {
    let case = common::RelativeHarnessHome::new_plain();
    let home = case.home();
    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "agy", "--yes"])
        .output()
        .expect("agy --yes");
    assert_eq!(out.status.code(), Some(0), "{}", combined(&out));
    assert!(
        home.join(".gemini")
            .join("config")
            .join("hooks.json")
            .is_file(),
        "IDE hooks missing"
    );
    assert!(
        home.join(".ai-brains")
            .join("hooks")
            .join("agy-stop.ps1")
            .is_file(),
        "wrapper missing"
    );
}

/// T374 F11 migration: AGY real install merges foreign keys, is idempotent and
/// embeds the wrapper body (moved from temp-root-dependent install.rs units).
#[test]
fn harness_wiring_activation__agy_yes__merges_foreign_and_idempotent() {
    let case = harness_case();
    let home = case.home();
    let hooks = home.join(".gemini").join("config").join("hooks.json");
    std::fs::create_dir_all(hooks.parent().expect("hooks parent")).expect("mkdir");
    std::fs::write(&hooks, br#"{"foreign-hook":{"Stop":[]}}"#).expect("seed foreign");

    let out1 = harness_cmd(&case)
        .args(["harness", "install", "--harness", "agy", "--yes"])
        .output()
        .expect("agy --yes");
    assert_eq!(out1.status.code(), Some(0), "{}", combined(&out1));

    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks).expect("read")).expect("json");
    assert!(v.get("foreign-hook").is_some(), "foreign preserved");
    assert!(v.get("ai-brains-capture").is_some(), "managed present");
    let cmd = v["ai-brains-capture"]["Stop"][0]["command"]
        .as_str()
        .expect("command");
    assert!(cmd.contains("agy-stop.ps1"), "{cmd}");
    let wrapper =
        std::fs::read_to_string(home.join(".ai-brains").join("hooks").join("agy-stop.ps1"))
            .expect("wrapper");
    assert!(
        wrapper.contains(r#"{"decision":"allow"}"#),
        "wrapper must emit allow-stop JSON"
    );
    assert!(wrapper.contains("2>&1") || wrapper.contains("hookOut"));

    let out2 = harness_cmd(&case)
        .args(["harness", "install", "--harness", "agy", "--yes"])
        .output()
        .expect("agy reinstall");
    assert_eq!(out2.status.code(), Some(0), "{}", combined(&out2));
    let v2: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks).expect("read2")).expect("json2");
    assert!(v2.get("foreign-hook").is_some());
    assert_eq!(
        v2.as_object()
            .expect("obj")
            .keys()
            .filter(|k| *k == "ai-brains-capture")
            .count(),
        1,
        "idempotent managed key"
    );
    let prefs: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(home.join(".ai-brains").join("harness_hooks.json"))
            .expect("prefs"),
    )
    .expect("prefs json");
    assert!(
        prefs["harnesses"]["agy"]["installed_at"].is_string(),
        "prefs must stamp installed_at: {prefs}"
    );
}

/// T376: status compares the recorded AGY command; a tampered hook is `partial`
/// with the reinstall next action, and reinstall restores `ok`.
#[test]
fn harness_wiring_activation__agy_status__tampered_command__partial_then_reinstall_ok() {
    let case = harness_case();
    let home = case.home();
    // Create the CLI home so install stages both managed hook files.
    std::fs::create_dir_all(home.join(".gemini").join("antigravity-cli")).expect("cli home");
    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "agy", "--yes"])
        .output()
        .expect("agy --yes");
    assert_eq!(out.status.code(), Some(0), "{}", combined(&out));

    let prefs_path = home.join(".ai-brains").join("harness_hooks.json");
    let prefs: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&prefs_path).expect("prefs"))
            .expect("prefs json");
    let recorded = prefs["harnesses"]["agy"]["command"]
        .as_str()
        .expect("recorded AGY command")
        .to_string();

    let hooks_path = home.join(".gemini").join("config").join("hooks.json");
    let hooks: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks_path).expect("hooks"))
            .expect("hooks json");
    assert_eq!(
        hooks["ai-brains-capture"]["Stop"][0]["command"]
            .as_str()
            .expect("hook command"),
        recorded,
        "recorded command must equal the emitted IDE command"
    );
    let bundle_path = home
        .join(".gemini")
        .join("antigravity-cli")
        .join("plugins")
        .join("ai-brains-capture")
        .join("hooks.json");
    let bundle: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&bundle_path).expect("bundle hooks"))
            .expect("bundle json");
    assert_eq!(
        bundle["ai-brains-capture"]["Stop"][0]["command"]
            .as_str()
            .expect("bundle command"),
        recorded,
        "recorded command must equal the emitted bundle command"
    );

    let agy_row = |stdout: &[u8]| -> serde_json::Value {
        let report: serde_json::Value = serde_json::from_slice(stdout).expect("status json");
        report["harnesses"]
            .as_array()
            .expect("harnesses")
            .iter()
            .find(|h| h["id"] == "agy")
            .expect("agy row")
            .clone()
    };
    let status = harness_cmd(&case)
        .args(["harness", "status", "--format", "json"])
        .output()
        .expect("status");
    let row = agy_row(&status.stdout);
    assert_eq!(row["wiring"], "ok", "{row}");
    assert_eq!(row["next_action"], "none", "{row}");

    // Tamper the on-disk IDE command only.
    let mut tampered = hooks;
    tampered["ai-brains-capture"]["Stop"][0]["command"] =
        serde_json::Value::String("powershell.exe -File C:\\tampered\\agy-stop.ps1".into());
    std::fs::write(
        &hooks_path,
        serde_json::to_string_pretty(&tampered).expect("serialize"),
    )
    .expect("write tampered");

    let status = harness_cmd(&case)
        .args(["harness", "status", "--format", "json"])
        .output()
        .expect("status after tamper");
    let row = agy_row(&status.stdout);
    assert_eq!(row["wiring"], "partial", "{row}");
    assert!(
        row["next_action"]
            .as_str()
            .expect("next")
            .contains("ai-brains harness install --harness agy --dry-run"),
        "{row}"
    );

    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "agy", "--yes"])
        .output()
        .expect("agy reinstall");
    assert_eq!(out.status.code(), Some(0), "{}", combined(&out));
    let repaired: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks_path).expect("hooks"))
            .expect("hooks json");
    assert_eq!(
        repaired["ai-brains-capture"]["Stop"][0]["command"]
            .as_str()
            .expect("repaired command"),
        recorded,
        "reinstall restores the recorded command"
    );
    let status = harness_cmd(&case)
        .args(["harness", "status", "--format", "json"])
        .output()
        .expect("status after reinstall");
    let row = agy_row(&status.stdout);
    assert_eq!(row["wiring"], "ok", "{row}");

    // Tamper the CLI bundle command only; the IDE command stays correct.
    let mut tampered_bundle = bundle;
    tampered_bundle["ai-brains-capture"]["Stop"][0]["command"] =
        serde_json::Value::String("powershell.exe -File C:\\tampered\\bundle.ps1".into());
    std::fs::write(
        &bundle_path,
        serde_json::to_string_pretty(&tampered_bundle).expect("serialize"),
    )
    .expect("write tampered bundle");
    let status = harness_cmd(&case)
        .args(["harness", "status", "--format", "json"])
        .output()
        .expect("status after bundle tamper");
    let row = agy_row(&status.stdout);
    assert_eq!(row["wiring"], "partial", "{row}");

    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "agy", "--yes"])
        .output()
        .expect("agy reinstall after bundle tamper");
    assert_eq!(out.status.code(), Some(0), "{}", combined(&out));
    let repaired_bundle: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&bundle_path).expect("bundle hooks"))
            .expect("bundle json");
    assert_eq!(
        repaired_bundle["ai-brains-capture"]["Stop"][0]["command"]
            .as_str()
            .expect("repaired bundle command"),
        recorded,
        "reinstall restores the bundle command"
    );
    let status = harness_cmd(&case)
        .args(["harness", "status", "--format", "json"])
        .output()
        .expect("status after bundle reinstall");
    let row = agy_row(&status.stdout);
    assert_eq!(row["wiring"], "ok", "{row}");
}

/// T374 F11 migration: corrupt AGY IDE hooks are refused with bytes unchanged and
/// no wrapper written (moved from a temp-root-dependent install.rs unit).
#[test]
fn harness_wiring_activation__agy_yes__corrupt_ide_hooks__refused_unchanged() {
    let case = harness_case();
    let home = case.home();
    let hooks = home.join(".gemini").join("config").join("hooks.json");
    std::fs::create_dir_all(hooks.parent().expect("hooks parent")).expect("mkdir");
    let original = b"{ not valid json !!";
    std::fs::write(&hooks, original).expect("seed corrupt");

    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "agy", "--yes"])
        .output()
        .expect("agy --yes");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("Refused to rewrite"), "{text}");
    assert_eq!(
        std::fs::read(&hooks).expect("read"),
        original,
        "corrupt hooks must remain unchanged"
    );
    assert!(
        !home
            .join(".ai-brains")
            .join("hooks")
            .join("agy-stop.ps1")
            .exists(),
        "no wrapper on refusal"
    );
}

/// T374 AC3c: a whitespace HOME is refused for AGY with `install failed:` and exit 1, zero writes.
#[test]
fn harness_wiring_activation__agy_yes__whitespace_home__refused_exit_1() {
    let dir = tempdir().unwrap();
    let home = dir.path().join("Jane Doe");
    std::fs::create_dir_all(&home).unwrap();

    let out = hermetic_harness_cmd(&home)
        .args(["harness", "install", "--harness", "agy", "--yes"])
        .output()
        .expect("agy --yes");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("install failed:"), "{text}");
    assert!(text.contains("contains whitespace or quote"), "{text}");
    assert!(!home.join(".gemini").exists(), "zero writes");
}

/// T374 F8/AC8: bulk `all`/`all-ready` real and dry-run on a whitespace home —
/// AGY diagnostic on stderr, later harnesses still processed, final exit 1.
#[rstest]
#[case("all", false)]
#[case("all", true)]
#[case("all-ready", false)]
#[case("all-ready", true)]
fn harness_wiring_activation__bulk_agy_refusal__continues_then_exit_1(
    #[case] list: &str,
    #[case] dry_run: bool,
) {
    let dir = tempdir().unwrap();
    let home = dir.path().join("T374 Temp Parent");
    std::fs::create_dir_all(&home).unwrap();
    let before = walk_files(&home);

    let mut args = vec!["harness", "install", "--harness", list, "--yes"];
    if dry_run {
        args.push("--dry-run");
    }
    let out = hermetic_harness_cmd(&home)
        .args(&args)
        .output()
        .expect("bulk install");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(
        stderr.contains("install failed: agy hook path contains whitespace or quote"),
        "AGY diagnostic must be on stderr: {text}"
    );
    assert!(
        !stdout.contains("install failed:"),
        "install diagnostics must not leak to stdout: {text}"
    );

    if dry_run {
        // Later plans are printed; nothing changes on disk.
        for later in ["opencode", "claude", "codex"] {
            assert!(
                stdout.to_ascii_lowercase().contains(later),
                "dry-run must still plan {later}: {text}"
            );
        }
        assert_eq!(before, walk_files(&home), "dry-run must not write files");
        assert!(
            stdout.contains("[dry-run]"),
            "dry-run plans required: {text}"
        );
    } else {
        // Real mode: zero AGY mutation, every later canonical harness written.
        assert!(
            !home.join(".gemini").exists(),
            "AGY must not write on a refused path: {text}"
        );
        assert!(
            home.join(".grok")
                .join("hooks")
                .join("ai-brains.json")
                .is_file(),
            "grok marker missing: {text}"
        );
        assert!(
            home.join(".config")
                .join("opencode")
                .join("plugins")
                .join("ai-brains-capture.js")
                .is_file(),
            "opencode plugin missing: {text}"
        );
        assert!(
            home.join(".claude").join("settings.json").is_file()
                && home
                    .join(".ai-brains")
                    .join("hooks")
                    .join("claude-capture.ps1")
                    .is_file(),
            "claude wiring missing: {text}"
        );
        assert!(
            home.join(".codex").join("hooks.json").is_file()
                && home
                    .join(".ai-brains")
                    .join("hooks")
                    .join("codex-capture.ps1")
                    .is_file(),
            "codex wiring missing: {text}"
        );
    }
}

/// T374 AC8: corrupt prefs are proven with a **single-AGY real install** (bulk runs
/// Grok first and aborts on the same prefs file before AGY). AGY hook writes may
/// already exist; the run must exit 1 immediately with the prefs reason.
#[test]
fn harness_wiring_activation__agy_yes__corrupt_prefs__immediate_exit_1() {
    let case = harness_case();
    let home = case.home();
    let prefs = home.join(".ai-brains").join("harness_hooks.json");
    std::fs::create_dir_all(prefs.parent().expect("prefs parent")).expect("mkdir");
    std::fs::write(&prefs, b"{ not valid json").expect("seed corrupt prefs");

    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "agy", "--yes"])
        .output()
        .expect("agy --yes");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("install failed:"), "{text}");
    assert!(
        text.contains("refuse rewrite corrupt harness prefs"),
        "{text}"
    );
    // Acknowledged ordering: AGY hook writes happen before the prefs stamp.
    assert!(
        home.join(".gemini")
            .join("config")
            .join("hooks.json")
            .is_file()
            && home
                .join(".ai-brains")
                .join("hooks")
                .join("agy-stop.ps1")
                .is_file(),
        "AGY hook writes may already exist before the prefs failure: {text}"
    );
}

/// T374 AC8: a non-AGY/prefs `Err` in bulk stays immediate (never continued by the
/// AGY path classifier), so later harnesses must not be touched.
#[test]
fn harness_wiring_activation__all_yes__corrupt_prefs__stops_immediately() {
    let case = harness_case();
    let home = case.home();
    let prefs = home.join(".ai-brains").join("harness_hooks.json");
    std::fs::create_dir_all(prefs.parent().expect("prefs parent")).expect("mkdir");
    std::fs::write(&prefs, b"{ not valid json").expect("seed corrupt prefs");

    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "all", "--yes"])
        .output()
        .expect("all --yes");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("install failed:"), "{text}");
    assert!(
        text.contains("refuse rewrite corrupt harness prefs"),
        "{text}"
    );
    // Grok writes its marker before the prefs stamp; AGY and later backends stop.
    assert!(
        home.join(".grok")
            .join("hooks")
            .join("ai-brains.json")
            .is_file(),
        "grok runs before the failure: {text}"
    );
    assert!(!home.join(".gemini").exists(), "AGY must not run: {text}");
    assert!(
        !home
            .join(".config")
            .join("opencode")
            .join("plugins")
            .join("ai-brains-capture.js")
            .exists(),
        "opencode must not run after immediate failure: {text}"
    );
    assert!(
        !home.join(".claude").exists() && !home.join(".codex").exists(),
        "claude/codex must not run after immediate failure: {text}"
    );
}

/// AC4 / AC18: uninstall removes IDE managed key + only our plugin bundle; sibling plugins stay.
#[test]
fn harness_wiring_activation__uninstall_agy__keeps_foreign_and_siblings() {
    let case = harness_case();
    let home = case.home();
    let cli = home.join(".gemini").join("antigravity-cli");
    let sibling = cli.join("plugins").join("other-plugin");
    std::fs::create_dir_all(&sibling).expect("sibling");
    std::fs::write(
        sibling.join("plugin.json"),
        b"{\"name\":\"other-plugin\"}\n",
    )
    .expect("sib");

    let inst = harness_cmd(&case)
        .args(["harness", "install", "--harness", "agy", "--yes"])
        .output()
        .expect("install");
    assert_eq!(inst.status.code(), Some(0), "{}", combined(&inst));

    let hooks = home.join(".gemini").join("config").join("hooks.json");
    let mut map: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks).expect("read")).expect("json");
    map.as_object_mut()
        .expect("obj")
        .insert("foreign-hook".into(), serde_json::json!({"Stop":[]}));
    std::fs::write(&hooks, serde_json::to_string_pretty(&map).expect("ser")).expect("write");

    let un = harness_cmd(&case)
        .args(["harness", "uninstall", "--harness", "agy", "--yes"])
        .output()
        .expect("uninstall");
    assert_eq!(un.status.code(), Some(0), "{}", combined(&un));

    let after: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks).expect("read2")).expect("json2");
    assert!(after.get("ai-brains-capture").is_none());
    assert!(after.get("foreign-hook").is_some());
    assert!(
        !cli.join("plugins").join("ai-brains-capture").exists(),
        "bundle dir removed"
    );
    assert!(
        sibling.join("plugin.json").is_file(),
        "sibling plugin remains"
    );
    assert!(cli.is_dir(), "antigravity-cli home remains");
}

/// T357 AC5: grok dry-run names config.toml merge and writes nothing.
#[test]
fn harness_wiring_activation__grok_dry_run__names_compat_claude_hooks_zero_writes() {
    let case = harness_case();
    let home = case.home();
    let before = walk_files(home);
    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "grok", "--dry-run"])
        .output()
        .expect("grok dry-run");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("config.toml") && stdout.to_ascii_lowercase().contains("hooks = false"),
        "dry-run must name grok config merge; got: {stdout}"
    );
    assert_eq!(before, walk_files(home));
    assert!(!home.join(".grok").join("config.toml").exists());
}

/// T357 AC7: corrupt grok config.toml still installs marker; stderr skip line.
#[test]
fn harness_wiring_activation__grok_yes__corrupt_config_toml__stderr_skip() {
    let case = harness_case();
    let home = case.home();
    let cfg = home.join(".grok").join("config.toml");
    std::fs::create_dir_all(cfg.parent().unwrap()).expect("mkdir");
    let original = b"not toml [[[";
    std::fs::write(&cfg, original).expect("seed");

    let out = harness_cmd(&case)
        .args(["harness", "install", "--harness", "grok", "--yes"])
        .output()
        .expect("grok --yes");
    let text = combined(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("skip") && stderr.contains("config.toml"),
        "stderr skip+config.toml; got: {stderr}"
    );
    assert_eq!(std::fs::read(&cfg).expect("read"), original);
    assert!(
        home.join(".grok")
            .join("hooks")
            .join("ai-brains.json")
            .is_file()
    );
}
