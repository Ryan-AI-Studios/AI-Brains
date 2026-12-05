//! Wiring status probes and JSON status report (F5–F7, F21).

use super::detect::{
    HARNESS_ORDER, HarnessId, HarnessPresence, detect_all_with, join_rel, resolve_home,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Per-harness wiring status (F5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WiringStatus {
    Absent,
    Missing,
    Partial,
    Ok,
    BackendPending,
    Unknown,
}

pub fn wiring_status_label(s: WiringStatus) -> &'static str {
    match s {
        WiringStatus::Absent => "absent",
        WiringStatus::Missing => "missing",
        WiringStatus::Partial => "partial",
        WiringStatus::Ok => "ok",
        WiringStatus::BackendPending => "backend_pending",
        WiringStatus::Unknown => "unknown",
    }
}

/// One row of `harness status` (F21).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessStatus {
    pub id: String,
    pub display_name: String,
    pub present: bool,
    pub binary: Option<String>,
    pub home_path: Option<String>,
    pub wiring: WiringStatus,
    pub install_ready: bool,
    pub targets: Vec<String>,
    pub next_action: String,
}

/// Full JSON status document (F21).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusReport {
    pub schema_version: u32,
    pub home: String,
    pub harnesses: Vec<HarnessStatus>,
}

impl StatusReport {
    pub const SCHEMA_VERSION: u32 = 1;
}

/// Probe wiring for a present harness under `home`.
///
/// For non-ready backends: if the user requested install (`last_status=backend_pending`)
/// and there is still no managed marker, report `backend_pending` (F5/F14) — never a
/// silent claim that capture works.
pub fn probe_wiring(id: HarnessId, home: &Path, present: bool) -> WiringStatus {
    if !present {
        return WiringStatus::Absent;
    }
    let base = match id {
        HarnessId::Grok => probe_grok(home),
        HarnessId::Agy => probe_agy(home),
        HarnessId::Opencode => probe_opencode(home),
        HarnessId::Claude => probe_claude(home),
        HarnessId::Codex => probe_codex(home),
    };
    finalize_wiring_with_prefs(id, home, base)
}

/// Apply prefs-aware honesty for pending backends (F5 / F14).
fn finalize_wiring_with_prefs(id: HarnessId, home: &Path, base: WiringStatus) -> WiringStatus {
    if id.install_ready() {
        return base;
    }
    // Marker present → keep ok/partial (AC2); never downgrade to missing.
    if matches!(
        base,
        WiringStatus::Ok | WiringStatus::Partial | WiringStatus::Unknown
    ) {
        return base;
    }
    // Missing + install requested → backend_pending.
    if matches!(base, WiringStatus::Missing)
        && super::prefs::load_prefs(home).is_backend_pending_requested(id)
    {
        return WiringStatus::BackendPending;
    }
    base
}

fn probe_grok(home: &Path) -> WiringStatus {
    // F6/F7: path marker `~/.grok/hooks/ai-brains.json`
    let marker = join_rel(home, ".grok/hooks/ai-brains.json");
    if marker.is_file() {
        WiringStatus::Ok
    } else {
        WiringStatus::Missing
    }
}

fn probe_agy(home: &Path) -> WiringStatus {
    // F7b: wiring=ok on documented IDE config key **or** CLI plugin bundle.
    // Never treat undocumented top-level antigravity-cli/hooks.json as ok.
    // Corrupt/unreadable IDE must not hide a valid bundle (OR, not IDE-first exclusive).
    //
    // T376: when prefs recorded the emitted command, a present managed location
    // whose Stop command differs (or is missing) is drift -> Partial.
    let recorded = super::prefs::load_prefs(home)
        .entry(HarnessId::Agy)
        .and_then(|e| e.command.clone());

    let mut ide_unknown = false;
    let mut ide_present = false;
    let mut ide_commands: Option<Vec<Option<String>>> = None;
    let ide = super::install::agy_ide_hooks_path(home);
    if ide.is_file() {
        match std::fs::read_to_string(&ide) {
            Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(v) => {
                    if v.get(super::prefs::MANAGED_KEY).is_some() {
                        ide_present = true;
                        ide_commands = agy_managed_stop_commands(&v);
                    }
                }
                Err(_) => ide_unknown = true,
            },
            Err(_) => ide_unknown = true,
        }
    }
    let bundle = agy_cli_plugin_bundle_state(home);

    if let Some(expected) = recorded {
        if ide_present && !agy_commands_match(&ide_commands, &expected) {
            return WiringStatus::Partial;
        }
        match &bundle {
            AgyBundleState::ManifestWithoutHooks => return WiringStatus::Partial,
            AgyBundleState::Present(commands) => {
                if !agy_commands_match(commands, &expected) {
                    return WiringStatus::Partial;
                }
            }
            AgyBundleState::Absent => {}
        }
        if ide_present || matches!(bundle, AgyBundleState::Present(_)) {
            return WiringStatus::Ok;
        }
        return if ide_unknown {
            WiringStatus::Unknown
        } else {
            WiringStatus::Missing
        };
    }

    // Legacy prefs without a recorded command: preserve presence-only behavior.
    if ide_present || matches!(bundle, AgyBundleState::Present(_)) {
        return WiringStatus::Ok;
    }
    if ide_unknown {
        return WiringStatus::Unknown;
    }
    WiringStatus::Missing
}

/// All managed AGY Stop handler commands from a hooks JSON document (T376).
///
/// `Some([])` means the managed key exists with an empty Stop array; `None` means
/// the managed key/Stop array is absent. A handler without a string `command`
/// yields `Some(None)` so drift checks can reject partially written files.
fn agy_managed_stop_commands(v: &serde_json::Value) -> Option<Vec<Option<String>>> {
    let stop = v.get(super::prefs::MANAGED_KEY)?.get("Stop")?.as_array()?;
    Some(
        stop.iter()
            .map(|handler| {
                handler
                    .get("command")
                    .and_then(|command| command.as_str())
                    .map(str::to_string)
            })
            .collect(),
    )
}

/// True only when every managed Stop handler exists and equals the recorded command.
fn agy_commands_match(commands: &Option<Vec<Option<String>>>, expected: &str) -> bool {
    match commands {
        Some(list) => {
            !list.is_empty()
                && list
                    .iter()
                    .all(|command| command.as_deref() == Some(expected))
        }
        None => false,
    }
}

/// Documented CLI bundle state for T376 truthfulness.
#[derive(Debug)]
enum AgyBundleState {
    /// No managed manifest (or a foreign plugin name).
    Absent,
    /// Managed manifest exists but `hooks.json` is missing: drift when a command
    /// was recorded, absent for legacy presence-only probing.
    ManifestWithoutHooks,
    /// Manifest + hooks file exist; the inner value is the managed Stop commands
    /// (`None` when hooks are unreadable/invalid or lack the managed key).
    Present(Option<Vec<Option<String>>>),
}

/// Documented CLI bundle: plugin name + hooks file, plus managed Stop commands.
fn agy_cli_plugin_bundle_state(home: &Path) -> AgyBundleState {
    let Some(dir) = super::install::agy_cli_plugin_dir(home) else {
        return AgyBundleState::Absent;
    };
    let plugin_json = dir.join("plugin.json");
    let hooks_json = dir.join("hooks.json");
    if !plugin_json.is_file() {
        return AgyBundleState::Absent;
    }
    let plugin_ok = match std::fs::read_to_string(&plugin_json) {
        Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
            Ok(v) => v
                .get("name")
                .and_then(|n| n.as_str())
                .is_some_and(|n| n == super::install::AGY_CLI_PLUGIN_NAME),
            Err(_) => false,
        },
        Err(_) => false,
    };
    if !plugin_ok {
        return AgyBundleState::Absent;
    }
    if !hooks_json.is_file() {
        return AgyBundleState::ManifestWithoutHooks;
    }
    let commands = std::fs::read_to_string(&hooks_json)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|v| agy_managed_stop_commands(&v));
    AgyBundleState::Present(commands)
}

fn probe_opencode(home: &Path) -> WiringStatus {
    // F6/F7 / F40: managed plugin under OPENCODE_CONFIG_DIR or ~/.config/opencode.
    // Header-scoped: foreign same-name file without T238 managed marker is not ok.
    let config = super::install::opencode_config_dir(home);
    let js = config.join("plugins").join("ai-brains-capture.js");
    let ts = config.join("plugins").join("ai-brains-capture.ts");
    for path in [js, ts] {
        if !path.is_file() {
            continue;
        }
        match std::fs::read_to_string(&path) {
            Ok(raw) if super::install::has_opencode_managed_marker_header(&raw) => {
                return WiringStatus::Ok;
            }
            Ok(_) => {
                // Same-name file without managed header → not our wiring
                return WiringStatus::Missing;
            }
            Err(_) => return WiringStatus::Unknown,
        }
    }
    WiringStatus::Missing
}

fn probe_claude(home: &Path) -> WiringStatus {
    let settings = join_rel(home, ".claude/settings.json");
    if !settings.is_file() {
        return WiringStatus::Missing;
    }
    match std::fs::read_to_string(&settings) {
        Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
            Ok(v) => {
                // F20: Ok only on managed handler name or this wrapper token.
                // Generic `.ai-brains` / `ai-brains` substring is not enough
                // (Grok merge of Claude settings would false-ok).
                let named = super::install::hooks_json_has_managed_name(&v);
                let path_tok = super::install::json_value_contains_token(&v, "claude-capture.ps1");
                if named || path_tok {
                    WiringStatus::Ok
                } else {
                    WiringStatus::Missing
                }
            }
            // Unparseable settings: Missing (not Ok on a generic substring).
            Err(_) => WiringStatus::Missing,
        },
        Err(_) => WiringStatus::Unknown,
    }
}

fn probe_codex(home: &Path) -> WiringStatus {
    let hooks = join_rel(home, ".codex/hooks.json");
    if !hooks.is_file() {
        return WiringStatus::Missing;
    }
    match std::fs::read_to_string(&hooks) {
        Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
            Ok(v) => {
                // F20: Ok only on managed handler name or this wrapper token.
                let named = super::install::hooks_json_has_managed_name(&v);
                let path_tok = super::install::json_value_contains_token(&v, "codex-capture.ps1");
                if named || path_tok {
                    WiringStatus::Ok
                } else {
                    WiringStatus::Missing
                }
            }
            Err(_) => WiringStatus::Unknown,
        },
        Err(_) => WiringStatus::Unknown,
    }
}

/// Install/config target paths for human + JSON (under home only).
pub fn targets_for(id: HarnessId, home: &Path) -> Vec<String> {
    match id {
        HarnessId::Grok => vec![
            join_rel(home, ".grok/hooks/ai-brains.json")
                .display()
                .to_string(),
            join_rel(home, ".ai-brains/hooks/grok-capture.ps1")
                .display()
                .to_string(),
        ],
        HarnessId::Agy => {
            let mut t = vec![
                join_rel(home, ".gemini/config/hooks.json")
                    .display()
                    .to_string(),
                join_rel(home, ".ai-brains/hooks/agy-stop.ps1")
                    .display()
                    .to_string(),
            ];
            if let Some(dir) = super::install::agy_cli_plugin_dir(home) {
                t.push(dir.join("plugin.json").display().to_string());
                t.push(dir.join("hooks.json").display().to_string());
            }
            t
        }
        HarnessId::Opencode => {
            // F40: honor OPENCODE_CONFIG_DIR when set (same as install/probe)
            let config = super::install::opencode_config_dir(home);
            vec![
                config
                    .join("plugins")
                    .join("ai-brains-capture.js")
                    .display()
                    .to_string(),
            ]
        }
        HarnessId::Claude => vec![
            join_rel(home, ".claude/settings.json")
                .display()
                .to_string(),
            join_rel(home, ".ai-brains/hooks/claude-capture.ps1")
                .display()
                .to_string(),
        ],
        HarnessId::Codex => vec![
            join_rel(home, ".codex/hooks.json").display().to_string(),
            join_rel(home, ".ai-brains/hooks/codex-capture.ps1")
                .display()
                .to_string(),
        ],
    }
}

/// Exact next-action command (F40).
pub fn next_action_for(id: HarnessId, wiring: WiringStatus) -> String {
    match wiring {
        WiringStatus::Absent => "n/a (not installed on machine)".to_string(),
        WiringStatus::Ok => "none".to_string(),
        WiringStatus::BackendPending => format!(
            "backend pending ({}); see Docs/CAPABILITIES.md",
            id.pending_track().unwrap_or("track TBD")
        ),
        WiringStatus::Missing | WiringStatus::Partial | WiringStatus::Unknown => {
            if id.install_ready() {
                format!(
                    "ai-brains harness install --harness {} --dry-run",
                    id.as_str()
                )
            } else {
                format!(
                    "ai-brains harness install --harness {} --dry-run  # backend pending ({})",
                    id.as_str(),
                    id.pending_track().unwrap_or("track TBD")
                )
            }
        }
    }
}

/// Build full status report from presence + wiring probes.
pub fn collect_status_report(home: Option<&Path>) -> StatusReport {
    let home_buf: PathBuf;
    let home_ref: &Path = match home {
        Some(h) => h,
        None => {
            home_buf = resolve_home().unwrap_or_else(|| PathBuf::from("."));
            &home_buf
        }
    };
    let presence = detect_all_with(Some(home_ref));
    collect_status_from_presence(home_ref, &presence)
}

pub fn collect_status_from_presence(home: &Path, presence: &[HarnessPresence]) -> StatusReport {
    let mut harnesses = Vec::with_capacity(HARNESS_ORDER.len());
    for p in presence {
        let wiring = probe_wiring(p.id, home, p.present);
        harnesses.push(HarnessStatus {
            id: p.id.as_str().to_string(),
            display_name: p.id.display_name().to_string(),
            present: p.present,
            binary: p.binary.clone(),
            home_path: p.home_path.clone(),
            wiring,
            install_ready: p.id.install_ready(),
            targets: targets_for(p.id, home),
            next_action: next_action_for(p.id, wiring),
        });
    }
    StatusReport {
        schema_version: StatusReport::SCHEMA_VERSION,
        home: home.display().to_string(),
        harnesses,
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, non_snake_case)]
mod tests {
    use super::*;
    use ai_brains_core::temp_env::TempEnv;
    use tempfile::tempdir;

    #[test]
    fn wiring__grok_home_only__missing() {
        // AC1
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        std::fs::create_dir_all(home.join(".grok")).expect("mkdir");
        let _path = TempEnv::set("PATH", "");
        let status = probe_wiring(HarnessId::Grok, home, true);
        assert_eq!(status, WiringStatus::Missing);
    }

    #[test]
    fn wiring__grok_managed_file__ok() {
        // AC2
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let marker = home.join(".grok").join("hooks").join("ai-brains.json");
        std::fs::create_dir_all(marker.parent().unwrap()).expect("mkdir");
        std::fs::write(&marker, b"{}").expect("write");
        let status = probe_wiring(HarnessId::Grok, home, true);
        assert_ne!(status, WiringStatus::Missing);
        assert!(matches!(
            status,
            WiringStatus::Ok | WiringStatus::Partial | WiringStatus::BackendPending
        ));
    }

    #[test]
    fn wiring__grok_after_real_install__ok() {
        // T237: Grok install_ready → real marker → wiring ok (not backend_pending).
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        std::fs::create_dir_all(home.join(".grok")).expect("mkdir");
        super::super::install::install_grok(home, false).expect("install");
        assert_eq!(probe_wiring(HarnessId::Grok, home, true), WiringStatus::Ok);
    }

    #[test]
    fn wiring__opencode_after_real_install__ok() {
        // T238: OpenCode install_ready → real plugin → wiring ok (not backend_pending).
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        std::fs::create_dir_all(home.join(".config").join("opencode")).expect("mkdir");
        super::super::install::install_opencode(home, false).expect("install");
        assert_eq!(
            probe_wiring(HarnessId::Opencode, home, true),
            WiringStatus::Ok
        );
    }

    #[test]
    fn wiring__opencode_foreign_same_name__missing() {
        // Codex R2: same-name file without managed header is not wiring ok
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let plugins = home.join(".config").join("opencode").join("plugins");
        std::fs::create_dir_all(&plugins).expect("mkdir");
        std::fs::write(
            plugins.join("ai-brains-capture.js"),
            b"export default function foreign() { return {}; }\n",
        )
        .expect("write foreign");
        assert_eq!(
            probe_wiring(HarnessId::Opencode, home, true),
            WiringStatus::Missing
        );
    }

    #[test]
    fn wiring__agy_without_key__missing() {
        // AC3
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let hooks = home.join(".gemini").join("config").join("hooks.json");
        std::fs::create_dir_all(hooks.parent().unwrap()).expect("mkdir");
        std::fs::write(&hooks, br#"{"other-hook":{}}"#).expect("write");
        assert_eq!(
            probe_wiring(HarnessId::Agy, home, true),
            WiringStatus::Missing
        );
    }

    #[test]
    fn wiring__agy_with_managed_key__ok() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let hooks = home.join(".gemini").join("config").join("hooks.json");
        std::fs::create_dir_all(hooks.parent().unwrap()).expect("mkdir");
        std::fs::write(&hooks, br#"{"ai-brains-capture":{"Stop":[]},"other":{}}"#).expect("write");
        assert_eq!(probe_wiring(HarnessId::Agy, home, true), WiringStatus::Ok);
    }

    #[test]
    fn status_report__json_schema_order() {
        // AC7
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        std::fs::create_dir_all(home.join(".grok")).expect("mkdir");
        let _path = TempEnv::set("PATH", "");
        let report = collect_status_report(Some(home));
        assert_eq!(report.schema_version, 1);
        let json = serde_json::to_string(&report).expect("ser");
        let back: StatusReport = serde_json::from_str(&json).expect("de");
        assert_eq!(back.harnesses.len(), 5);
        let ids: Vec<&str> = back.harnesses.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["grok", "agy", "opencode", "claude", "codex"]);
        // Required keys present on first row
        let first = &back.harnesses[0];
        assert!(!first.display_name.is_empty());
        assert!(!first.next_action.is_empty());
        assert!(!first.targets.is_empty());
        // Targets under home (AC12)
        for t in &first.targets {
            assert!(
                t.starts_with(&home.display().to_string()) || Path::new(t).starts_with(home),
                "target not under home: {t}"
            );
        }
    }

    #[test]
    fn probe_agy__only_toplevel_cli_hooks_with_managed_key__not_ok() {
        // AC18: undocumented top-level antigravity-cli/hooks.json alone is not wiring=ok.
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let hooks = home
            .join(".gemini")
            .join("antigravity-cli")
            .join("hooks.json");
        std::fs::create_dir_all(hooks.parent().unwrap()).expect("mkdir");
        std::fs::write(&hooks, br#"{"ai-brains-capture":{"Stop":[]}}"#).expect("write");
        assert_eq!(
            probe_wiring(HarnessId::Agy, home, true),
            WiringStatus::Missing
        );
    }

    #[test]
    fn probe_agy__plugin_bundle_only__ok() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let bundle = home
            .join(".gemini")
            .join("antigravity-cli")
            .join("plugins")
            .join("ai-brains-capture");
        std::fs::create_dir_all(&bundle).expect("mkdir");
        std::fs::write(
            bundle.join("plugin.json"),
            br#"{"name":"ai-brains-capture"}"#,
        )
        .expect("plugin");
        std::fs::write(bundle.join("hooks.json"), br#"{"Stop":[]}"#).expect("hooks");
        assert_eq!(probe_wiring(HarnessId::Agy, home, true), WiringStatus::Ok);
    }

    fn seed_agy_ide(home: &Path, command: Option<&str>) {
        let hooks = home.join(".gemini").join("config").join("hooks.json");
        std::fs::create_dir_all(hooks.parent().expect("parent")).expect("mkdir");
        let body = match command {
            Some(c) => serde_json::json!({"ai-brains-capture":{"Stop":[{"command": c}]}}),
            None => serde_json::json!({"ai-brains-capture":{"Stop":[]}}),
        };
        std::fs::write(&hooks, serde_json::to_string(&body).expect("json")).expect("write");
    }

    fn seed_agy_bundle(home: &Path, command: Option<&str>) {
        let bundle = home
            .join(".gemini")
            .join("antigravity-cli")
            .join("plugins")
            .join("ai-brains-capture");
        std::fs::create_dir_all(&bundle).expect("mkdir");
        std::fs::write(
            bundle.join("plugin.json"),
            br#"{"name":"ai-brains-capture"}"#,
        )
        .expect("plugin");
        let body = match command {
            Some(c) => serde_json::json!({"ai-brains-capture":{"Stop":[{"command": c}]}}),
            None => serde_json::json!({"ai-brains-capture":{"Stop":[]}}),
        };
        std::fs::write(
            bundle.join("hooks.json"),
            serde_json::to_string(&body).expect("json"),
        )
        .expect("hooks");
    }

    fn seed_agy_prefs(home: &Path, command: Option<&str>) {
        let mut prefs = super::super::prefs::HarnessHookPrefs::default();
        match command {
            Some(c) => prefs.mark_installed_with_command(HarnessId::Agy, "t", "v", c),
            None => prefs.mark_installed(HarnessId::Agy, "t", "v"),
        }
        super::super::prefs::save_prefs(home, &prefs).expect("prefs");
    }

    #[test]
    fn probe_agy__recorded_command_matches__ok() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let cmd = r"powershell.exe -File C:\hooks\agy-stop.ps1";
        seed_agy_prefs(home, Some(cmd));
        seed_agy_ide(home, Some(cmd));
        assert_eq!(probe_wiring(HarnessId::Agy, home, true), WiringStatus::Ok);
    }

    #[test]
    fn probe_agy__recorded_command_ide_drift__partial() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let expected = r"powershell.exe -File C:\hooks\agy-stop.ps1";
        seed_agy_prefs(home, Some(expected));
        seed_agy_ide(home, Some("powershell.exe -File C:\\other\\agy-stop.ps1"));
        assert_eq!(
            probe_wiring(HarnessId::Agy, home, true),
            WiringStatus::Partial
        );
    }

    #[test]
    fn probe_agy__recorded_command_bundle_drift__partial() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let expected = r"powershell.exe -File C:\hooks\agy-stop.ps1";
        seed_agy_prefs(home, Some(expected));
        seed_agy_ide(home, Some(expected));
        seed_agy_bundle(home, Some("powershell.exe -File C:\\other\\agy-stop.ps1"));
        assert_eq!(
            probe_wiring(HarnessId::Agy, home, true),
            WiringStatus::Partial
        );
    }

    #[test]
    fn probe_agy__recorded_command_extra_drifted_handler__partial() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let expected = r"powershell.exe -File C:\hooks\agy-stop.ps1";
        seed_agy_prefs(home, Some(expected));
        let hooks = home.join(".gemini").join("config").join("hooks.json");
        std::fs::create_dir_all(hooks.parent().expect("parent")).expect("mkdir");
        let body = serde_json::json!({
            "ai-brains-capture": {"Stop": [
                {"command": expected},
                {"command": "powershell.exe -File C:\\other\\agy-stop.ps1"}
            ]}
        });
        std::fs::write(&hooks, serde_json::to_string(&body).expect("json")).expect("write");
        assert_eq!(
            probe_wiring(HarnessId::Agy, home, true),
            WiringStatus::Partial
        );
    }

    #[test]
    fn probe_agy__recorded_command_manifest_without_hooks__partial() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let expected = r"powershell.exe -File C:\hooks\agy-stop.ps1";
        seed_agy_prefs(home, Some(expected));
        let bundle = home
            .join(".gemini")
            .join("antigravity-cli")
            .join("plugins")
            .join("ai-brains-capture");
        std::fs::create_dir_all(&bundle).expect("mkdir");
        std::fs::write(
            bundle.join("plugin.json"),
            br#"{"name":"ai-brains-capture"}"#,
        )
        .expect("plugin");
        assert_eq!(
            probe_wiring(HarnessId::Agy, home, true),
            WiringStatus::Partial
        );
    }

    #[test]
    fn probe_agy__recorded_command_manifest_without_hooks_legacy__missing() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let bundle = home
            .join(".gemini")
            .join("antigravity-cli")
            .join("plugins")
            .join("ai-brains-capture");
        std::fs::create_dir_all(&bundle).expect("mkdir");
        std::fs::write(
            bundle.join("plugin.json"),
            br#"{"name":"ai-brains-capture"}"#,
        )
        .expect("plugin");
        assert_eq!(
            probe_wiring(HarnessId::Agy, home, true),
            WiringStatus::Missing
        );
    }

    #[test]
    fn probe_agy__recorded_command_malformed_handler__partial() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let expected = r"powershell.exe -File C:\hooks\agy-stop.ps1";
        seed_agy_prefs(home, Some(expected));
        let hooks = home.join(".gemini").join("config").join("hooks.json");
        std::fs::create_dir_all(hooks.parent().expect("parent")).expect("mkdir");
        std::fs::write(
            &hooks,
            br#"{"ai-brains-capture":{"Stop":[{"type":"command"}]}}"#,
        )
        .expect("malformed handler");
        assert_eq!(
            probe_wiring(HarnessId::Agy, home, true),
            WiringStatus::Partial
        );
    }

    #[test]
    fn probe_agy__recorded_command_legacy_none__presence_ok() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        seed_agy_prefs(home, None);
        seed_agy_ide(home, Some("anything"));
        assert_eq!(probe_wiring(HarnessId::Agy, home, true), WiringStatus::Ok);
    }

    #[test]
    fn probe_agy__recorded_command_missing_handler_command__partial() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let expected = r"powershell.exe -File C:\hooks\agy-stop.ps1";
        seed_agy_prefs(home, Some(expected));
        seed_agy_ide(home, None);
        assert_eq!(
            probe_wiring(HarnessId::Agy, home, true),
            WiringStatus::Partial
        );
    }

    #[test]
    fn probe_agy__recorded_command_corrupt_ide_matching_bundle__ok() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let expected = r"powershell.exe -File C:\hooks\agy-stop.ps1";
        seed_agy_prefs(home, Some(expected));
        let ide = home.join(".gemini").join("config").join("hooks.json");
        std::fs::create_dir_all(ide.parent().expect("parent")).expect("mkdir");
        std::fs::write(&ide, b"{ not json").expect("corrupt");
        seed_agy_bundle(home, Some(expected));
        assert_eq!(probe_wiring(HarnessId::Agy, home, true), WiringStatus::Ok);
    }

    #[test]
    fn probe_agy__recorded_command_bundle_only_matching__ok() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let expected = r"powershell.exe -File C:\hooks\agy-stop.ps1";
        seed_agy_prefs(home, Some(expected));
        seed_agy_bundle(home, Some(expected));
        assert_eq!(probe_wiring(HarnessId::Agy, home, true), WiringStatus::Ok);
    }

    #[test]
    fn probe_agy__corrupt_ide_with_plugin_bundle__ok() {
        // F7b OR: corrupt IDE must not hide a valid CLI plugin bundle.
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let ide = home.join(".gemini").join("config").join("hooks.json");
        std::fs::create_dir_all(ide.parent().unwrap()).expect("mkdir ide");
        std::fs::write(&ide, b"{ not valid json !!").expect("corrupt ide");
        let bundle = home
            .join(".gemini")
            .join("antigravity-cli")
            .join("plugins")
            .join("ai-brains-capture");
        std::fs::create_dir_all(&bundle).expect("mkdir bundle");
        std::fs::write(
            bundle.join("plugin.json"),
            br#"{"name":"ai-brains-capture"}"#,
        )
        .expect("plugin");
        std::fs::write(bundle.join("hooks.json"), br#"{"Stop":[]}"#).expect("hooks");
        assert_eq!(probe_wiring(HarnessId::Agy, home, true), WiringStatus::Ok);
    }

    #[test]
    fn targets_for__agy__when_cli_dir_exists__lists_bundle_not_toplevel() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        std::fs::create_dir_all(home.join(".gemini").join("antigravity-cli")).expect("mkdir");
        let targets = targets_for(HarnessId::Agy, home);
        assert!(
            targets
                .iter()
                .any(|t| Path::new(t).ends_with(Path::new("config").join("hooks.json")))
        );
        assert!(
            targets
                .iter()
                .any(|t| Path::new(t).ends_with("agy-stop.ps1"))
        );
        assert!(
            targets
                .iter()
                .any(|t| Path::new(t).ends_with("plugin.json"))
        );
        assert!(targets.iter().any(|t| {
            Path::new(t).ends_with(Path::new("ai-brains-capture").join("hooks.json"))
        }));
        assert!(
            !targets.iter().any(|t| {
                Path::new(t).ends_with(Path::new("antigravity-cli").join("hooks.json"))
            }),
            "must not list undocumented top-level CLI hooks.json: {targets:?}"
        );
    }

    #[test]
    fn targets_for__agy__when_cli_dir_absent__ide_and_wrapper_only() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let targets = targets_for(HarnessId::Agy, home);
        assert_eq!(targets.len(), 2);
        assert!(
            !targets
                .iter()
                .any(|t| Path::new(t).ends_with("plugin.json"))
        );
    }

    #[test]
    fn targets__all_under_home() {
        let home = Path::new(r"C:\Users\test-user");
        for id in HARNESS_ORDER {
            for t in targets_for(*id, home) {
                assert!(
                    t.contains("test-user") || t.starts_with(r"C:\Users\test-user"),
                    "target not under home: {t}"
                );
            }
        }
    }

    #[test]
    fn wiring__claude_after_real_install__ok() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        std::fs::create_dir_all(home.join(".claude")).expect("mkdir");
        super::super::install::install_claude(home, false).expect("install");
        assert_eq!(
            probe_wiring(HarnessId::Claude, home, true),
            WiringStatus::Ok
        );
    }

    #[test]
    fn wiring__codex_after_real_install__ok() {
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        std::fs::create_dir_all(home.join(".codex")).expect("mkdir");
        super::super::install::install_codex(home, false).expect("install");
        assert_eq!(probe_wiring(HarnessId::Codex, home, true), WiringStatus::Ok);
    }

    #[test]
    fn wiring__claude_settings_grok_ai_brains_path_only__missing() {
        // F20: grok-capture / `.ai-brains/hooks/grok-capture.ps1` must not
        // false-ok Claude (no managed name, no claude-capture.ps1).
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let settings = home.join(".claude").join("settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).expect("mkdir");
        std::fs::write(
            &settings,
            br#"{
              "hooks": {
                "Stop": [{
                  "hooks": [{
                    "type": "command",
                    "name": "grok-capture",
                    "command": "C:\\Users\\x\\.ai-brains\\hooks\\grok-capture.ps1"
                  }]
                }]
              }
            }"#,
        )
        .expect("write");
        assert_eq!(
            probe_wiring(HarnessId::Claude, home, true),
            WiringStatus::Missing
        );
    }

    #[test]
    fn wiring__codex_hooks_generic_ai_brains_substring__missing() {
        // F20: a docs mention of `ai-brains` is not managed Codex wiring.
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let hooks = home.join(".codex").join("hooks.json");
        std::fs::create_dir_all(hooks.parent().unwrap()).expect("mkdir");
        std::fs::write(&hooks, br#"{"note":"see ai-brains docs"}"#).expect("write");
        assert_eq!(
            probe_wiring(HarnessId::Codex, home, true),
            WiringStatus::Missing
        );
    }

    #[test]
    fn targets_for__claude_and_codex__include_wrapper() {
        // F20 / AC19
        let dir = tempdir().expect("tempdir");
        let home = dir.path();
        let claude = targets_for(HarnessId::Claude, home);
        let codex = targets_for(HarnessId::Codex, home);
        assert!(
            claude
                .iter()
                .any(|t| Path::new(t).ends_with("settings.json"))
        );
        assert!(
            claude
                .iter()
                .any(|t| Path::new(t).ends_with("claude-capture.ps1"))
        );
        assert!(codex.iter().any(|t| Path::new(t).ends_with("hooks.json")));
        assert!(
            codex
                .iter()
                .any(|t| Path::new(t).ends_with("codex-capture.ps1"))
        );
        for t in claude.iter().chain(codex.iter()) {
            assert!(
                Path::new(t).starts_with(home) || t.contains(&home.display().to_string()),
                "AC19 target not under temp home: {t}"
            );
        }
    }

    /// T267 AC1: Ok is done; Missing still names install --dry-run; Absent stays n/a.
    #[test]
    fn next_action_for__ok__none() {
        assert_eq!(next_action_for(HarnessId::Grok, WiringStatus::Ok), "none");
        let missing = next_action_for(HarnessId::Grok, WiringStatus::Missing);
        assert!(
            missing.contains("install --harness grok --dry-run"),
            "Missing must name install --dry-run; got: {missing}"
        );
        let absent = next_action_for(HarnessId::Grok, WiringStatus::Absent);
        assert!(
            absent.starts_with("n/a"),
            "Absent must start with n/a; got: {absent}"
        );
    }
}
