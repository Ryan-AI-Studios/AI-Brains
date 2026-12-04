#![allow(clippy::disallowed_methods)]
#![allow(non_snake_case)]

//! T220 — Preflight summary JSON honesty hermetic suite (AC1–AC5, AC7–AC8b, AC13–AC15).
//!
//! Pattern: tempdir vault + multi-project register/pin; hermetic_bin + isolate_empty_home.

mod common;

use std::fs;
use std::path::Path;
use tempfile::tempdir;

fn hermetic() -> assert_cmd::Command {
    let mut cmd = common::hermetic_bin();
    common::isolate_empty_home(&mut cmd);
    cmd
}

fn init_vault(vault_path: &Path) {
    hermetic()
        .arg("--no-project-context")
        .arg("--vault-path")
        .arg(vault_path)
        .arg("init")
        .assert()
        .success();
}

/// Register a project via `context` in `work_dir` (writes `.env` there).
fn register_project(vault: &Path, work_dir: &Path) -> String {
    fs::create_dir_all(work_dir).expect("work dir");
    let out = hermetic()
        .current_dir(work_dir)
        .arg("--no-project-context")
        .arg("--vault-path")
        .arg(vault)
        .arg("context")
        .output()
        .expect("context");
    assert!(
        out.status.success(),
        "context must succeed; stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let env_path = work_dir.join(".env");
    let content = fs::read_to_string(&env_path).expect(".env after context");
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("AI_BRAINS_PROJECT_ID=") {
            let id = rest.trim();
            assert!(!id.is_empty(), "empty project id in .env");
            return id.to_string();
        }
    }
    panic!("AI_BRAINS_PROJECT_ID missing from .env after context: {content}");
}

fn pin_memory(vault: &Path, work_dir: &Path, project_id: &str, content: &str) {
    let env_path = work_dir.join(".env");
    let env_content = fs::read_to_string(&env_path).expect(".env for pin");
    let mut session_id = String::new();
    for line in env_content.lines() {
        if let Some(rest) = line.strip_prefix("AI_BRAINS_SESSION_ID=") {
            session_id = rest.trim().to_string();
        }
    }
    assert!(!session_id.is_empty(), "SESSION_ID missing from .env");

    hermetic()
        .current_dir(work_dir)
        .arg("--no-project-context")
        .arg("--vault-path")
        .arg(vault)
        .env("AI_BRAINS_PROJECT_ID", project_id)
        .env("AI_BRAINS_SESSION_ID", &session_id)
        .arg("pin")
        .arg(content)
        .assert()
        .success();
}

fn pin_memory_tagged(vault: &Path, work_dir: &Path, project_id: &str, content: &str, tag: &str) {
    let env_path = work_dir.join(".env");
    let env_content = fs::read_to_string(&env_path).expect(".env for pin");
    let mut session_id = String::new();
    for line in env_content.lines() {
        if let Some(rest) = line.strip_prefix("AI_BRAINS_SESSION_ID=") {
            session_id = rest.trim().to_string();
        }
    }
    assert!(!session_id.is_empty(), "SESSION_ID missing from .env");

    hermetic()
        .current_dir(work_dir)
        .arg("--no-project-context")
        .arg("--vault-path")
        .arg(vault)
        .env("AI_BRAINS_PROJECT_ID", project_id)
        .env("AI_BRAINS_SESSION_ID", &session_id)
        .arg("pin")
        .arg(content)
        .arg("--tag")
        .arg(tag)
        .assert()
        .success();
}

/// Run `preflight` with arbitrary subcommand flags after the `preflight` token.
fn run_preflight(
    vault: &Path,
    preflight_args: &[&str],
    project_env: Option<&str>,
) -> (i32, String, String) {
    let mut cmd = hermetic();
    cmd.arg("--no-project-context")
        .arg("--vault-path")
        .arg(vault);
    if let Some(pid) = project_env {
        cmd.env("AI_BRAINS_PROJECT_ID", pid);
    }
    cmd.arg("preflight");
    for a in preflight_args {
        cmd.arg(a);
    }
    let out = cmd.output().expect("preflight");
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    (code, stdout, stderr)
}

/// Parse stdout as exactly one JSON object (AC15).
fn parse_summary_json(stdout: &str) -> serde_json::Value {
    let trimmed = stdout.trim();
    assert!(
        !trimmed.is_empty(),
        "stdout must be non-empty JSON; got empty"
    );
    assert!(
        !trimmed.contains("--- AI-Brains Preflight Summary ---"),
        "AC1: must not contain human banner; got:\n{stdout}"
    );
    let v: serde_json::Value = serde_json::from_str(trimmed)
        .unwrap_or_else(|e| panic!("AC15 single JSON object: {e}; stdout:\n{stdout}"));
    assert!(v.is_object(), "must be object; got: {v}");
    v
}

// ---------------------------------------------------------------------------
// AC1 / AC2 / AC15 — summary JSON purity + required keys
// ---------------------------------------------------------------------------

#[test]
fn preflight_summary_json__format_json__pure_object_no_banner() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);

    let (code, stdout, stderr) = run_preflight(&vault, &["--summary", "--format", "json"], None);
    assert_eq!(code, 0, "AC1 exit 0; stderr={stderr}");
    let v = parse_summary_json(&stdout);
    // AC2 required keys
    assert_eq!(v["api_version"], "1");
    assert!(
        v.get("sections").is_none(),
        "AC10: summary JSON has no sections key"
    );
    assert!(v.get("scope").is_some(), "scope key");
    assert!(
        v.get("project_id").is_some(),
        "project_id key (may be null)"
    );
    assert!(v.get("pinned").is_some());
    assert!(v.get("active_sessions").is_some());
    assert!(v.get("in_context_hotspots").is_some());
    assert!(v.get("in_context_decisions").is_some());
    assert!(v.get("in_context_constraints").is_some());
    assert!(v.get("word_count").is_some());
}

// ---------------------------------------------------------------------------
// AC3 — multi-project global
// ---------------------------------------------------------------------------

#[test]
fn preflight_summary_json__global_multi_project__scope_global_and_projects() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);

    let proj_a = dir.path().join("proj-a");
    let proj_b = dir.path().join("proj-b");
    let id_a = register_project(&vault, &proj_a);
    let id_b = register_project(&vault, &proj_b);
    pin_memory(
        &vault,
        &proj_a,
        &id_a,
        "DECISION: use dual vault/in-context counts",
    );
    pin_memory(
        &vault,
        &proj_b,
        &id_b,
        "DECISION: Scope vocabulary is T207 SOOT",
    );

    let (code, stdout, stderr) = run_preflight(
        &vault,
        &["--global", "--summary", "--format", "json"],
        Some(&id_a),
    );
    assert_eq!(code, 0, "stderr={stderr}");
    let v = parse_summary_json(&stdout);
    assert_eq!(v["scope"], "global");
    assert!(v["project_id"].is_null(), "global project_id null; got {v}");
    let projects = v["projects"].as_u64().expect("projects key under global");
    assert!(
        projects >= 2,
        "AC3: projects >= 2; got {projects}\n{stdout}"
    );
    let pinned = v["pinned"].as_u64().expect("pinned");
    assert!(pinned >= 2, "AC3: pinned >= 2; got {pinned}\n{stdout}");
}

// ---------------------------------------------------------------------------
// AC4 — project-scoped: no projects key
// ---------------------------------------------------------------------------

#[test]
fn preflight_summary_json__project_scoped__no_projects_key() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);

    let proj_a = dir.path().join("proj-a");
    let proj_b = dir.path().join("proj-b");
    let id_a = register_project(&vault, &proj_a);
    let id_b = register_project(&vault, &proj_b);
    pin_memory(
        &vault,
        &proj_a,
        &id_a,
        "DECISION: only A pin for scoped test",
    );
    pin_memory(&vault, &proj_a, &id_a, "CONSTRAINT: A constraint");
    pin_memory(&vault, &proj_b, &id_b, "DECISION: B only");

    let (code, stdout, stderr) =
        run_preflight(&vault, &["--summary", "--format", "json"], Some(&id_a));
    assert_eq!(code, 0, "stderr={stderr}");
    let v = parse_summary_json(&stdout);
    assert_eq!(v["scope"], "project");
    assert_eq!(
        v["project_id"].as_str(),
        Some(id_a.as_str()),
        "project_id must match fixture"
    );
    assert!(
        v.get("projects").is_none(),
        "AC4: no projects key under project scope; got {v}"
    );
}

// ---------------------------------------------------------------------------
// AC5 — legacy-path markers yield meaningful in_context counts
// ---------------------------------------------------------------------------

#[test]
fn preflight_summary_json__legacy_markers__in_context_counts_meaningful() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);

    let proj = dir.path().join("proj-markers");
    let id = register_project(&vault, &proj);
    // Legacy pin content with DECISION:/CONSTRAINT: markers (not governed-only).
    pin_memory(
        &vault,
        &proj,
        &id,
        "DECISION: marker scan SOOT for summary JSON",
    );
    pin_memory(&vault, &proj, &id, "CONSTRAINT: keep legacy path for AC5");
    pin_memory(&vault, &proj, &id, "HOTSPOT: temporary risk for markers");

    let (code, stdout, stderr) =
        run_preflight(&vault, &["--summary", "--format", "json"], Some(&id));
    assert_eq!(code, 0, "stderr={stderr}");
    let v = parse_summary_json(&stdout);
    let decisions = v["in_context_decisions"].as_u64().unwrap_or(0);
    let constraints = v["in_context_constraints"].as_u64().unwrap_or(0);
    let hotspots = v["in_context_hotspots"].as_u64().unwrap_or(0);
    // Legacy pins each carry one marker type; budget window must surface each (SOOT).
    assert!(
        decisions >= 1,
        "AC5: in_context_decisions >= 1 from DECISION: pin; got {decisions}\n{stdout}"
    );
    assert!(
        constraints >= 1,
        "AC5: in_context_constraints >= 1 from CONSTRAINT: pin; got {constraints}\n{stdout}"
    );
    assert!(
        hotspots >= 1,
        "AC5: in_context_hotspots >= 1 from HOTSPOT: pin; got {hotspots}\n{stdout}"
    );
    // T315 AC7 / F30: project-scoped fixtures keep T241 bootstrap; must not be T315 SOOT.
    let t315_soot = r#"next: ai-brains recall "what did we decide""#;
    if let Some(step) = v.get("next_step").and_then(|x| x.as_str()) {
        assert_ne!(
            step, t315_soot,
            "AC7: legacy pin fixture must not use T315 empty-decisions SOOT; got {step}"
        );
    }
}

// ---------------------------------------------------------------------------
// AC7 — human summary still has banner (regression)
// ---------------------------------------------------------------------------

#[test]
fn preflight_summary_json__human_summary__banner_unchanged() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);

    let (code, stdout, stderr) = run_preflight(&vault, &["--summary"], None);
    assert_eq!(code, 0, "stderr={stderr}");
    assert!(
        stdout.contains("--- AI-Brains Preflight Summary ---"),
        "AC7: human banner required; got:\n{stdout}"
    );
}

// ---------------------------------------------------------------------------
// AC8b — install-hooks × JSON: stdout pure JSON
// ---------------------------------------------------------------------------

#[test]
fn preflight_summary_json__install_hooks__stdout_pure_json() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);

    let (code, stdout, stderr) = run_preflight(
        &vault,
        &["--summary", "--format", "json", "--install-hooks"],
        None,
    );
    // Exit 0 or honest non-zero on refuse — either is fine; stdout must stay pure JSON.
    assert!(
        code == 0 || code == 1,
        "AC8b: exit 0 or 1; code={code}; stderr={stderr}"
    );
    // AC8b: install path must not be a silent no-op — status on stderr (empty-home / no ready harness).
    assert!(
        !stderr.trim().is_empty()
            || stderr.contains("install")
            || stderr.contains("harness")
            || stderr.contains("No ready"),
        "AC8b: stderr must carry install-hooks outcome (not silent); stderr={stderr:?}"
    );
    if code == 0 {
        let v = parse_summary_json(&stdout);
        assert_eq!(v["api_version"], "1");
        // Banner must never leak onto stdout even when install chatter is present on stderr.
        assert!(
            !stdout.contains("--- AI-Brains Preflight Summary ---"),
            "AC8b: no banner on stdout; stdout:\n{stdout}"
        );
    } else {
        // On hard refuse, may still have partial stdout; if non-empty, must not be banner.
        assert!(
            !stdout.contains("--- AI-Brains Preflight Summary ---"),
            "AC8b: no banner on refuse path; stdout:\n{stdout}"
        );
        if !stdout.trim().is_empty() {
            let _ = parse_summary_json(&stdout);
        }
    }
}

// ---------------------------------------------------------------------------
// AC8b present-harness path — OpenCode home → real install + stderr status
// ---------------------------------------------------------------------------

#[test]
fn preflight_summary_json__install_hooks_present_opencode__stdout_pure_stderr_install() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);

    // Present OpenCode config root (no managed plugin yet) → install_ready + Missing wiring.
    let home = dir.path().join("home");
    fs::create_dir_all(home.join(".config").join("opencode")).expect("opencode config dir");

    let mut cmd = hermetic();
    // Override empty-home isolation with a home that has a present installable harness.
    cmd.env("USERPROFILE", &home);
    cmd.env("HOME", &home);
    cmd.arg("--no-project-context")
        .arg("--vault-path")
        .arg(&vault)
        .arg("preflight")
        .arg("--summary")
        .arg("--format")
        .arg("json")
        .arg("--install-hooks");
    let out = cmd.output().expect("preflight");
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();

    assert_eq!(
        code, 0,
        "present-harness install-hooks exit 0; stderr={stderr}"
    );
    let v = parse_summary_json(&stdout);
    assert_eq!(v["api_version"], "1");
    // No human harness sibling on stdout under JSON.
    assert!(
        !stdout.contains("Harnesses installed on machine:"),
        "AC8: harness human block must not appear on stdout; got:\n{stdout}"
    );
    // Real install path: status on stderr (Installed… or already installed).
    let stderr_l = stderr.to_ascii_lowercase();
    assert!(
        stderr_l.contains("install") || stderr_l.contains("opencode") || stderr_l.contains("hooks"),
        "AC8b present path: stderr install outcome; stderr={stderr}"
    );
    // Plugin file written under test home (side effect of --install-hooks).
    let plugin = home
        .join(".config")
        .join("opencode")
        .join("plugins")
        .join("ai-brains-capture.js");
    assert!(
        plugin.is_file(),
        "AC8b: --install-hooks must install OpenCode plugin; missing {plugin:?}"
    );
}

// ---------------------------------------------------------------------------
// T374 AC10 - install-hooks refusal continuation, one JSON, exit 1
// ---------------------------------------------------------------------------

fn seed_present_harnesses(home: &Path) {
    fs::create_dir_all(home.join(".gemini").join("config")).expect("agy config dir");
    fs::create_dir_all(home.join(".grok")).expect("grok dir");
    fs::create_dir_all(home.join(".config").join("opencode")).expect("opencode dir");
}

fn run_preflight_install_json(
    vault: &Path,
    home: &Path,
    system_root: &str,
    install: bool,
    cwd: Option<&Path>,
) -> (i32, String, String) {
    let mut cmd = hermetic();
    cmd.env("USERPROFILE", home);
    cmd.env("HOME", home);
    cmd.env("PATH", "");
    cmd.env("SystemRoot", system_root);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.arg("--no-project-context")
        .arg("--vault-path")
        .arg(vault)
        .arg("preflight")
        .arg("--summary")
        .arg("--format")
        .arg("json");
    if install {
        cmd.arg("--install-hooks");
    }
    let out = cmd.output().expect("preflight");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn preflight_summary_json__agy_refusal__continues_with_one_json_exit_1() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);
    let home = dir.path().join("Jane Doe");
    fs::create_dir_all(&home).unwrap();
    seed_present_harnesses(&home);

    let (code, stdout, stderr) =
        run_preflight_install_json(&vault, &home, r"C:\Windows", true, Some(dir.path()));

    assert_eq!(code, 1, "AGY path refusal must exit 1; stderr={stderr}");
    let v = parse_summary_json(&stdout);
    // Existing api_version 1 + project/null/omission contract, no harness-state fields.
    assert_eq!(v["api_version"], "1");
    assert_eq!(v["scope"], "none");
    assert!(v["project_id"].is_null(), "{v}");
    assert!(
        v.get("projects").is_none(),
        "scope none omits projects: {v}"
    );
    assert!(
        v.get("capture_vault_sessions").is_none(),
        "scope none omits capture_vault_sessions: {v}"
    );
    assert!(
        v.get("in_context_project_span").is_none(),
        "non-global omits project span: {v}"
    );
    for invented in [
        "harnesses",
        "installs",
        "installed",
        "hooks",
        "wiring",
        "install_result",
    ] {
        assert!(
            v.get(invented).is_none(),
            "summary must not invent harness-state field {invented}: {v}"
        );
    }
    let lower = stdout.to_ascii_lowercase();
    assert!(
        !lower.contains("install failed") && !lower.contains("installed ready harness"),
        "install chatter must not leak to stdout: {stdout}"
    );
    assert!(
        !stdout.contains("--- AI-Brains Preflight Summary ---"),
        "no human banner on stdout: {stdout}"
    );

    // AGY error and later statuses are on stderr only.
    assert!(
        stderr.contains("install failed: agy hook path contains whitespace or quote"),
        "AGY diagnostic on stderr: {stderr}"
    );
    assert!(
        stderr.to_ascii_lowercase().contains("grok")
            && stderr.to_ascii_lowercase().contains("opencode"),
        "later harness statuses on stderr: {stderr}"
    );

    // Later harnesses install; AGY mutates nothing.
    assert!(
        home.join(".grok")
            .join("hooks")
            .join("ai-brains.json")
            .is_file(),
        "grok must install after the refusal: {stderr}"
    );
    assert!(
        home.join(".config")
            .join("opencode")
            .join("plugins")
            .join("ai-brains-capture.js")
            .is_file(),
        "opencode must install after the refusal: {stderr}"
    );
    assert!(
        !home
            .join(".gemini")
            .join("config")
            .join("hooks.json")
            .exists()
            && !home
                .join(".ai-brains")
                .join("hooks")
                .join("agy-stop.ps1")
                .exists(),
        "AGY must have zero mutation: {stderr}"
    );
}

#[test]
fn preflight_summary_json__json_without_install_hooks__zero_writes() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    seed_present_harnesses(&home);

    let (code, stdout, stderr) =
        run_preflight_install_json(&vault, &home, r"C:\Windows", false, Some(dir.path()));
    assert_eq!(
        code, 0,
        "non-interactive JSON must not fail: stderr={stderr}"
    );
    parse_summary_json(&stdout);
    assert!(
        !home
            .join(".grok")
            .join("hooks")
            .join("ai-brains.json")
            .exists(),
        "no install without --install-hooks: {stderr}"
    );
    assert!(
        !home
            .join(".config")
            .join("opencode")
            .join("plugins")
            .join("ai-brains-capture.js")
            .exists(),
        "no opencode install without --install-hooks: {stderr}"
    );
    assert!(
        !home
            .join(".gemini")
            .join("config")
            .join("hooks.json")
            .exists(),
        "no AGY install without --install-hooks: {stderr}"
    );
}

/// T374 AC10b: synthetic whitespace `SystemRoot` that still lets the Windows
/// loader find system DLLs (SQLCipher's OpenSSL provider needs `System32`).
/// A junction is Windows-only; other hosts do not consult `SystemRoot` for DLLs.
fn whitespace_system_root(base: &Path) -> std::path::PathBuf {
    let sr = base.join("Win Dir");
    fs::create_dir_all(&sr).unwrap();
    #[cfg(windows)]
    {
        let system32 = sr.join("System32");
        if !system32.exists() {
            let real = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&system32)
                .arg(Path::new(&real).join("System32"))
                .status()
                .expect("mklink junction");
            assert!(
                status.success(),
                "System32 junction is required for SQLCipher DLL loading"
            );
        }
    }
    sr
}

/// T374 AC10b - same supported relative home + restored snapshots; only `SystemRoot`
/// differs (supported vs whitespace exe). Exactly one whole stdout JSON per run and
/// identical stdout bytes; stderr carries install diagnostics.
#[test]
fn preflight_summary_json__systemroot_pair__identical_stdout_exit_0_vs_1() {
    let supported = common::RelativeHarnessHome::new();
    let refused = common::RelativeHarnessHome::new();
    seed_present_harnesses(supported.home());
    seed_present_harnesses(refused.home());
    let refused_root = whitespace_system_root(refused.cwd());

    let vault_a = supported.cwd().join("vault.db");
    let vault_b = refused.cwd().join("vault.db");
    init_vault(&vault_a);
    init_vault(&vault_b);

    let (ok_code, ok_stdout, ok_stderr) = {
        let mut cmd = hermetic();
        supported.apply(&mut cmd);
        cmd.env("SystemRoot", r"C:\Windows");
        cmd.arg("--no-project-context")
            .arg("--vault-path")
            .arg(&vault_a)
            .args([
                "preflight",
                "--summary",
                "--format",
                "json",
                "--install-hooks",
            ]);
        let out = cmd.output().expect("supported run");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let (bad_code, bad_stdout, bad_stderr) = {
        let mut cmd = hermetic();
        refused.apply(&mut cmd);
        cmd.env("SystemRoot", &refused_root);
        cmd.arg("--no-project-context")
            .arg("--vault-path")
            .arg(&vault_b)
            .args([
                "preflight",
                "--summary",
                "--format",
                "json",
                "--install-hooks",
            ]);
        let out = cmd.output().expect("refused run");
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };

    assert_eq!(ok_code, 0, "supported exe must exit 0; stderr={ok_stderr}");
    assert_eq!(
        bad_code, 1,
        "whitespace exe must exit 1; stderr={bad_stderr}"
    );
    parse_summary_json(&ok_stdout);
    parse_summary_json(&bad_stdout);
    assert_eq!(
        ok_stdout, bad_stdout,
        "summary bytes must be identical; only SystemRoot differs"
    );
    assert!(
        bad_stderr.contains("powershell exe") && bad_stderr.contains("whitespace or quote"),
        "refused run names the PowerShell exe: {bad_stderr}"
    );
    assert!(
        !bad_stdout.to_ascii_lowercase().contains("install failed"),
        "install diagnostics stay off stdout: {bad_stdout}"
    );
    // Later installers write in both runs; AGY installs only under the supported exe.
    for home in [supported.home(), refused.home()] {
        assert!(
            home.join(".grok")
                .join("hooks")
                .join("ai-brains.json")
                .is_file(),
            "grok later-installer artifact missing under {}",
            home.display()
        );
        assert!(
            home.join(".config")
                .join("opencode")
                .join("plugins")
                .join("ai-brains-capture.js")
                .is_file(),
            "opencode later-installer artifact missing under {}",
            home.display()
        );
    }
    assert!(
        supported
            .home()
            .join(".gemini")
            .join("config")
            .join("hooks.json")
            .is_file(),
        "supported run installs AGY"
    );
    assert!(
        !refused
            .home()
            .join(".gemini")
            .join("config")
            .join("hooks.json")
            .exists(),
        "refused run must not install AGY"
    );
}

// ---------------------------------------------------------------------------
// AC13 - uppercase JSON format
// ---------------------------------------------------------------------------

#[test]
fn preflight_summary_json__format_JSON_uppercase__takes_json_path() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);

    let (code, stdout, stderr) = run_preflight(&vault, &["--summary", "--format", "JSON"], None);
    assert_eq!(code, 0, "AC13 exit 0; stderr={stderr}");
    let v = parse_summary_json(&stdout);
    assert_eq!(v["api_version"], "1");
    assert!(
        !stdout.contains("--- AI-Brains Preflight Summary ---"),
        "uppercase JSON must not fall back to human"
    );
}

// ---------------------------------------------------------------------------
// AC14 — scope none when no global and no project
// ---------------------------------------------------------------------------

#[test]
fn preflight_summary_json__no_project_no_global__scope_none() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);

    // hermetic strips AI_BRAINS_PROJECT_ID; --no-project-context already set.
    let (code, stdout, stderr) = run_preflight(&vault, &["--summary", "--format", "json"], None);
    assert_eq!(code, 0, "stderr={stderr}");
    let v = parse_summary_json(&stdout);
    assert_eq!(v["scope"], "none", "AC14 scope none; got {v}");
    assert!(v["project_id"].is_null());
    assert!(
        v.get("projects").is_none(),
        "AC14: no projects key under none; got {v}"
    );
}

/// T286 AC6 — tagged TAGS envelope pin still yields in_context_decisions >= 1.
#[test]
fn preflight__summary_json_tagged_pin__in_context_decisions_nonzero() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);

    let proj = dir.path().join("proj-t286-summary");
    let id = register_project(&vault, &proj);
    let needle = format!("T286-summary-needle-{}", uuid::Uuid::new_v4());
    pin_memory_tagged(
        &vault,
        &proj,
        &id,
        &format!("DECISION: {needle} tagged pin must enter the summary window"),
        "t286",
    );
    // Stop the pin session so its DECISION: turn is not in the active Session section
    // (otherwise the T220 substring scan already counts 1 and AC6 is not red).
    let env_path = proj.join(".env");
    let env_content = fs::read_to_string(&env_path).expect(".env after tagged pin");
    let mut pin_session = String::new();
    for line in env_content.lines() {
        if let Some(rest) = line.strip_prefix("AI_BRAINS_SESSION_ID=") {
            pin_session = rest.trim().to_string();
        }
    }
    assert!(!pin_session.is_empty(), "SESSION_ID after tagged pin");
    hermetic()
        .current_dir(&proj)
        .arg("--no-project-context")
        .arg("--vault-path")
        .arg(&vault)
        .env("AI_BRAINS_PROJECT_ID", &id)
        .env("AI_BRAINS_SESSION_ID", &pin_session)
        .arg("stop-session")
        .arg(&pin_session)
        .assert()
        .success();
    hermetic()
        .current_dir(&proj)
        .arg("--no-project-context")
        .arg("--vault-path")
        .arg(&vault)
        .env("AI_BRAINS_PROJECT_ID", &id)
        .arg("context")
        .arg("--new-session")
        .assert()
        .success();
    // Three newer dumps fill Recent (cap 3) so the pin is Index-only after green.
    pin_memory(
        &vault,
        &proj,
        &id,
        "## Objective\nNewer dump 0 padding word padding word padding word",
    );
    pin_memory(
        &vault,
        &proj,
        &id,
        "## Objective\nNewer dump 1 padding word padding word padding word",
    );
    pin_memory(
        &vault,
        &proj,
        &id,
        "## Objective\nNewer dump 2 padding word padding word padding word",
    );

    let (code, stdout, stderr) =
        run_preflight(&vault, &["--summary", "--format", "json"], Some(&id));
    assert_eq!(code, 0, "AC6 exit 0; stderr={stderr}");
    let v = parse_summary_json(&stdout);
    assert_eq!(v["api_version"], "1");
    assert!(v.get("pinned").is_some(), "T220 pinned key");
    assert!(
        v.get("in_context_decisions").is_some(),
        "T220 in_context_decisions key"
    );
    assert!(
        v.get("index_kind").is_none() && v.get("in_context_authority").is_none(),
        "AC14: no extra required keys; got {v}"
    );
    let decisions = v["in_context_decisions"].as_u64().unwrap_or(0);
    assert!(
        decisions >= 1,
        "AC6: tagged pin must yield in_context_decisions >= 1; got {decisions}\n{stdout}"
    );
    // T315 AC7 / F30: project-scoped fixtures keep T241 bootstrap; must not be T315 SOOT.
    let t315_soot = r#"next: ai-brains recall "what did we decide""#;
    if let Some(step) = v.get("next_step").and_then(|x| x.as_str()) {
        assert_ne!(
            step, t315_soot,
            "AC7: tagged pin fixture must not use T315 empty-decisions SOOT; got {step}"
        );
    }
}

// ---------------------------------------------------------------------------
// T315 — empty-decisions next-step + Budget window words (scope-none; F38)
// ---------------------------------------------------------------------------

const T315_EMPTY_DECISIONS_SOOT: &str = r#"next: ai-brains recall "what did we decide""#;

/// T315 AC5: scope-none empty vault human summary shows SOOT + budget label.
#[test]
fn preflight__summary_human__empty_vault_scope_none__next_step_and_budget_label() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);

    // F38: no register_project / no AI_BRAINS_PROJECT_ID — grants probe returns None.
    let (code, stdout, stderr) = run_preflight(&vault, &["--summary"], None);
    assert_eq!(code, 0, "AC5 exit 0; stderr={stderr}");
    assert!(
        stdout.contains(T315_EMPTY_DECISIONS_SOOT),
        "AC5: must contain empty-decisions SOOT; got:\n{stdout}"
    );
    assert!(
        stdout.contains("Budget window words:"),
        "AC5: Budget window words: label; got:\n{stdout}"
    );
    assert!(
        !stdout.contains("Total Word Count"),
        "AC5: Total Word Count retired; got:\n{stdout}"
    );
    assert!(
        !stdout.contains("decision propose"),
        "AC5: must not name decision propose; got:\n{stdout}"
    );
    assert!(
        stdout.contains("In context decisions: 0"),
        "AC5: honest zero decisions stay; got:\n{stdout}"
    );
}

/// T315 AC6: scope-none empty vault JSON next_step is T315 SOOT (not bootstrap).
#[test]
fn preflight__summary_json__empty_vault_scope_none__next_step_soot() {
    let dir = tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    init_vault(&vault);

    let (code, stdout, stderr) = run_preflight(&vault, &["--summary", "--format", "json"], None);
    assert_eq!(code, 0, "AC6 exit 0; stderr={stderr}");
    let v = parse_summary_json(&stdout);
    assert_eq!(v["scope"], "none", "AC6 scope none; got {v}");
    assert_eq!(
        v["next_step"].as_str(),
        Some(T315_EMPTY_DECISIONS_SOOT),
        "AC6: next_step must be T315 SOOT; got {v}"
    );
    assert!(
        !stdout.contains("--- AI-Brains Preflight Summary ---"),
        "AC6: no human banner"
    );
    assert_eq!(v["api_version"], "1");
    assert!(v.get("pinned").is_some());
    assert!(v.get("in_context_decisions").is_some());
    assert!(v.get("word_count").is_some());
    assert!(
        v.get("sections").is_none(),
        "AC6: no sections on summary; got {v}"
    );
    assert!(
        v.get("grants_status").is_none(),
        "AC6: scope-none has no grants_status; got {v}"
    );
}
