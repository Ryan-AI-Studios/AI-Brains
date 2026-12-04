//! T337 — read-only `ai-brains capture coverage` (disk files vs vault SessionStarted).
//!
//! Inventory + event-log query only. Never opens JSONL turn bodies. Grok sibling
//! `summary.json` is opened fail-open for `agent_name` classification only (T366;
//! same SoT as `grok-import`). This-project Codex streams `type=session_meta` for
//! `cwd` only (T369). This-project AGY reads `history.jsonl` `workspace`+`conversationId`
//! only (T370). This-project OpenCode reads `opencode session list` JSON
//! (`directory`/`worktree`/`updated`/`parentID`) only (T371) — never `export`,
//! never `opencode.db`. Never imports. Never adds a doctor check.

use crate::commands::governed_common::fail_usage;
use crate::commands::multi_import::{
    MultiImportReport, MultiImportStatusView, SourceImportReport, load_multi_import_status,
};
use crate::context::AppContext;
use ai_brains_adapters::{
    CLAUDE_HARNESS_UUID, CODEX_HARNESS_UUID, CURSOR_HARNESS_UUID, GROK_HARNESS_UUID,
    OPENCODE_HARNESS_UUID, OPENCODE_LIST_DEFAULT_CAP, agy_source_matches_scope,
    claude_project_folder_matches_path, cursor_project_slug, cursor_project_slug_candidates,
    discover_cursor_sessions, discover_sessions_from_home, is_claude_sidechain_path,
    is_cursor_sidechain_path, is_subagent_session, list_opencode_sessions_json,
    load_agy_history_index_from_home, load_grok_session_summary, opencode_source_matches_scope,
    parse_session_list_json, peek_codex_session_meta, percent_encode_path_component,
    resolve_claude_home, resolve_codex_home, resolve_cursor_home, resolve_grok_home,
    resolve_opencode_bin,
};
use ai_brains_core::ids::ProjectId;
use ai_brains_path::{normalize_for_location_compare, paths_refer_to_same_location};
use ai_brains_store::QueryStore;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const AGY_IMPORT_UUID: &str = "00000000-0000-0000-0000-000000000001";
const AGY_HOOK_UUID: &str = "00000000-0000-0000-0000-000000000002";

const SOURCE_ORDER: [&str; 6] = ["agy", "grok", "opencode", "claude", "codex", "cursor"];
const NEXT_STEP_MAX: usize = 140;
const SCOPE_MISSING_MSG: &str =
    "No project scope. Set AI_BRAINS_PROJECT_ID, run `ai-brains context`, or pass --global.";

/// Harness UUIDs counted by `capture coverage` vault rows — one `IN` query.
const COVERAGE_HARNESS_IDS: [&str; 7] = [
    AGY_IMPORT_UUID,
    AGY_HOOK_UUID,
    GROK_HARNESS_UUID,
    OPENCODE_HARNESS_UUID,
    CLAUDE_HARNESS_UUID,
    CODEX_HARNESS_UUID,
    CURSOR_HARNESS_UUID,
];

/// All-time vault `SessionStarted` total for coverage harnesses (this project when `Some`).
pub(crate) fn vault_session_total(
    query: &dyn QueryStore,
    project: Option<&ProjectId>,
) -> Result<u64, Box<dyn std::error::Error>> {
    Ok(query.count_sessions_started_by_harness(&COVERAGE_HARNESS_IDS, project)?)
}

pub struct CoverageOptions {
    pub days: usize,
    pub format: String,
    pub global: bool,
    pub project_id: Option<ProjectId>,
    /// Hermetic tests: user-home root (`.cursor` / `.grok` / … live under this).
    pub home_override: Option<PathBuf>,
    /// Hermetic tests: pretend cwd (no `#[serial(cwd)]`). Production leaves this `None`.
    pub cwd_override: Option<PathBuf>,
    /// Hermetic tests: inject `opencode session list` JSON (never spawn).
    pub opencode_list_json_override: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CoverageReport {
    pub days: usize,
    pub scope: String,
    /// Project: always present (`Some(None)` → JSON `null`). Global: omit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<Option<String>>,
    pub sources: Vec<SourceCoverage>,
    pub unbound_folders: Vec<String>,
    pub warnings: Vec<String>,
    pub multi_import: Option<MultiImportReport>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SourceCoverage {
    pub source: String,
    pub mode: String,
    pub disk_eligible: Option<u64>,
    pub disk_skipped_sidechain: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_note: Option<String>,
    pub vault_sessions: u64,
    pub status: String,
    pub next_step: String,
}

pub fn run(ctx: &AppContext, opts: CoverageOptions) -> Result<(), Box<dyn std::error::Error>> {
    if !opts.global && opts.project_id.is_none() {
        return fail_usage(SCOPE_MISSING_MSG);
    }
    let report = build_report(ctx.conn.as_ref(), &opts)?;
    if opts.format == "json" {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_human(&report);
    }
    Ok(())
}

pub fn build_report(
    query_store: &dyn QueryStore,
    opts: &CoverageOptions,
) -> Result<CoverageReport, Box<dyn std::error::Error>> {
    let dirs_home = opts.home_override.clone().or_else(dirs::home_dir);
    let harness_override = opts.home_override.as_deref();
    let cutoff = cutoff_for_days(opts.days);
    let project = if opts.global {
        None
    } else {
        opts.project_id.as_ref()
    };
    let include_wsl_agy = opts.home_override.is_none();

    let mut warnings = Vec::new();
    let aliases = match query_store.list_path_aliases() {
        Ok(a) => a,
        Err(e) => {
            tracing::warn!(error = %e, "list_path_aliases unreadable");
            push_warn(&mut warnings, "alias_unreadable");
            Vec::new()
        }
    };
    let disk_scope = resolve_disk_scope(&aliases, opts);
    let cursor_slugs: Vec<String> = disk_scope
        .paths
        .as_ref()
        .map(|paths| {
            paths
                .iter()
                .flat_map(|p| cursor_project_slug_candidates(p))
                .collect()
        })
        .unwrap_or_default();

    let multi_view = load_multi_import_status(query_store)?;
    let multi_import = match &multi_view {
        MultiImportStatusView::Never => None,
        MultiImportStatusView::Unreadable => {
            warnings.push("unreadable".to_string());
            None
        }
        MultiImportStatusView::Report(report) => {
            if source_is_absent_pre_t334(&report.agy)
                || source_is_absent_pre_t334(&report.grok)
                || source_is_absent_pre_t334(&report.opencode)
                || source_is_absent_pre_t334(&report.claude)
                || source_is_absent_pre_t334(&report.codex)
                || source_is_absent_pre_t334(&report.cursor)
            {
                warnings.push("stale_multi_import".to_string());
            }
            Some((**report).clone())
        }
    };

    let opencode_missing = multi_import
        .as_ref()
        .is_some_and(|r| r.opencode.skipped_missing_binary.unwrap_or(0) > 0);

    let agy_disk = count_agy_disk(
        dirs_home.as_deref(),
        cutoff,
        include_wsl_agy,
        if opts.global {
            None
        } else {
            disk_scope.paths.as_deref()
        },
    );
    let grok_disk = count_grok_disk(harness_override, cutoff, disk_scope.paths.as_deref());
    let claude_disk = count_claude_disk(harness_override, cutoff, disk_scope.paths.as_deref());
    let codex_disk = count_codex_disk(
        harness_override,
        cutoff,
        if opts.global {
            None
        } else {
            disk_scope.paths.as_deref()
        },
    );
    let cursor_disk = count_cursor_disk(
        harness_override,
        cutoff,
        disk_scope.paths.as_ref().map(|_| cursor_slugs.as_slice()),
    );

    let agy_vault = query_store
        .count_sessions_started_by_harness(&[AGY_IMPORT_UUID, AGY_HOOK_UUID], project)?;
    let grok_vault =
        query_store.count_sessions_started_by_harness(&[GROK_HARNESS_UUID], project)?;
    let opencode_vault =
        query_store.count_sessions_started_by_harness(&[OPENCODE_HARNESS_UUID], project)?;
    let claude_vault =
        query_store.count_sessions_started_by_harness(&[CLAUDE_HARNESS_UUID], project)?;
    let codex_vault =
        query_store.count_sessions_started_by_harness(&[CODEX_HARNESS_UUID], project)?;
    let cursor_vault =
        query_store.count_sessions_started_by_harness(&[CURSOR_HARNESS_UUID], project)?;

    let mut agy = classify_source(
        "agy",
        "hook+import",
        Some(agy_disk.eligible),
        agy_disk.sidechain,
        agy_vault,
        opts.days,
        false,
        "antigravity-import",
    );
    if opts.global && !agy.next_step.is_empty() && agy.next_step.contains("antigravity-import") {
        agy.next_step = clip_next_step(format!("{} --global", agy.next_step));
    }
    let grok = classify_grok(
        grok_disk.eligible,
        grok_disk.sidechain,
        grok_vault,
        opts.days,
    );
    let opencode = classify_opencode_row(
        opts,
        disk_scope.paths.as_deref(),
        cutoff,
        opencode_vault,
        opencode_missing,
        &mut warnings,
    );
    let mut claude = classify_source(
        "claude",
        "hook+import",
        Some(claude_disk.eligible),
        claude_disk.sidechain,
        claude_vault,
        opts.days,
        false,
        "claude-import",
    );
    if opts.global && !claude.next_step.is_empty() && claude.next_step.contains("claude-import") {
        claude.next_step = clip_next_step(format!("{} --global", claude.next_step));
    }
    let mut codex = classify_source(
        "codex",
        "hook+import",
        Some(codex_disk.eligible),
        codex_disk.sidechain,
        codex_vault,
        opts.days,
        false,
        "codex-import",
    );
    if opts.global && !codex.next_step.is_empty() && codex.next_step.contains("codex-import") {
        codex.next_step = clip_next_step(format!("{} --global", codex.next_step));
    }
    let mut cursor = classify_source(
        "cursor",
        "import_only",
        Some(cursor_disk.eligible),
        cursor_disk.sidechain,
        cursor_vault,
        opts.days,
        false,
        "cursor-import",
    );
    if opts.global && !cursor.next_step.is_empty() && cursor.next_step.contains("cursor-import") {
        cursor.next_step = clip_next_step(format!("{} --global", cursor.next_step));
    }

    if grok.status == "unverifiable_subagent" && grok.vault_sessions == 0 {
        warnings.push("grok_batch_empty_all_subagent".to_string());
    }
    if agy_disk.unreadable
        || grok_disk.unreadable
        || claude_disk.unreadable
        || codex_disk.unreadable
        || cursor_disk.unreadable
    {
        push_warn(&mut warnings, "disk_walk_unreadable");
    }

    let unbound_folders = {
        let cursor_home = resolve_cursor_home(harness_override);
        match cursor_home.as_deref() {
            Some(h) => {
                let (mut folders, unreadable) = cursor_unbound_folders(h, &aliases);
                if unreadable {
                    push_warn(&mut warnings, "disk_walk_unreadable");
                }
                if disk_scope.paths.is_some() {
                    folders.retain(|f| cursor_slugs.iter().any(|s| s.eq_ignore_ascii_case(f)));
                }
                folders
            }
            None => Vec::new(),
        }
    };

    let sources = vec![agy, grok, opencode, claude, codex, cursor];
    for (row, expected) in sources.iter().zip(SOURCE_ORDER.iter()) {
        if row.source != *expected {
            tracing::warn!(
                source = %row.source,
                expected,
                "coverage source order mismatch"
            );
        }
    }

    Ok(CoverageReport {
        days: opts.days,
        scope: if opts.global {
            "global".to_string()
        } else {
            "project".to_string()
        },
        slug: disk_scope.slug,
        sources,
        unbound_folders,
        warnings,
        multi_import,
    })
}

#[derive(Default)]
struct DiskCounts {
    eligible: u64,
    sidechain: u64,
    unreadable: bool,
}

/// `paths: None` = `--global` (no folder filter). `Some(vec)` = project filter (may be empty).
struct DiskScope {
    paths: Option<Vec<String>>,
    slug: Option<Option<String>>,
}

fn fallback_cwd(opts: &CoverageOptions) -> Option<PathBuf> {
    if let Some(p) = &opts.cwd_override {
        return Some(p.clone());
    }
    if opts.home_override.is_some() {
        return None;
    }
    std::env::current_dir().ok()
}

fn pick_primary_slug(paths: &[String], opts: &CoverageOptions) -> String {
    let cwd = fallback_cwd(opts);
    if let Some(cwd) = cwd.as_ref() {
        let n = normalize_for_location_compare(&cwd.to_string_lossy());
        if let Some(p) = paths
            .iter()
            .find(|p| normalize_for_location_compare(p) == n)
        {
            return cursor_project_slug(p);
        }
        if let Ok(g) = super::project::collect_git_identity(cwd)
            && let Some(top) = g.toplevel
        {
            let tn = normalize_for_location_compare(&top.to_string_lossy());
            if let Some(p) = paths
                .iter()
                .find(|p| normalize_for_location_compare(p) == tn)
            {
                return cursor_project_slug(p);
            }
        }
    }
    cursor_project_slug(paths.first().map_or("", |s| s.as_str()))
}

fn resolve_disk_scope(aliases: &[(ProjectId, String)], opts: &CoverageOptions) -> DiskScope {
    if opts.global {
        return DiskScope {
            paths: None,
            slug: None,
        };
    }
    let mut mine: Vec<String> = aliases
        .iter()
        .filter(|(id, _)| opts.project_id.as_ref() == Some(id))
        .map(|(_, p)| p.clone())
        .collect();
    if mine.is_empty()
        && let Some(raw) = fallback_cwd(opts)
    {
        let use_path = super::project::collect_git_identity(&raw)
            .ok()
            .and_then(|g| g.toplevel)
            .unwrap_or(raw);
        mine.push(normalize_for_location_compare(&use_path.to_string_lossy()));
    }
    let slug = if mine.is_empty() {
        Some(None)
    } else {
        Some(Some(pick_primary_slug(&mine, opts)))
    };
    DiskScope {
        paths: Some(mine),
        slug,
    }
}

fn grok_first_level_matches(folder: &str, paths: &[String]) -> bool {
    paths
        .iter()
        .any(|p| percent_encode_path_component(p).eq_ignore_ascii_case(folder))
}

fn claude_folder_matches(folder: &str, paths: &[String]) -> bool {
    paths
        .iter()
        .any(|p| claude_project_folder_matches_path(folder, p))
}

fn push_warn(warnings: &mut Vec<String>, code: &str) {
    if !warnings.iter().any(|w| w == code) {
        warnings.push(code.to_string());
    }
}

fn is_absent_path(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

/// Present directory that cannot be listed is honesty-unreadable.
/// Missing path is zero files, not a warning.
///
/// Do not use `Path::is_dir()` / `exists()` as the absent gate — those collapse
/// permission/metadata failures to `false` (looks like missing).
fn read_existing_dir(dir: &Path, counts: &mut DiskCounts) -> Option<std::fs::ReadDir> {
    match std::fs::read_dir(dir) {
        Ok(rd) => Some(rd),
        Err(e) if is_absent_path(&e) => None,
        Err(e) => {
            tracing::warn!(
                error = %e,
                path = %dir.display(),
                "coverage disk walk unreadable"
            );
            counts.unreadable = true;
            None
        }
    }
}

fn dirent_is_dir(entry: &std::fs::DirEntry, counts: &mut DiskCounts) -> bool {
    let path = entry.path();
    match std::fs::metadata(&path) {
        Ok(meta) => meta.is_dir(),
        Err(e) if is_absent_path(&e) => false,
        Err(e) => {
            tracing::warn!(
                error = %e,
                path = %path.display(),
                "coverage metadata unreadable"
            );
            counts.unreadable = true;
            false
        }
    }
}

fn cutoff_for_days(days: usize) -> SystemTime {
    let secs = (days as u64).saturating_mul(86_400);
    SystemTime::now()
        .checked_sub(Duration::from_secs(secs))
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn mtime_in_window(path: &Path, cutoff: SystemTime, counts: &mut DiskCounts) -> bool {
    match std::fs::metadata(path).and_then(|m| m.modified()) {
        Ok(t) => t >= cutoff,
        Err(e) => {
            tracing::warn!(
                error = %e,
                path = %path.display(),
                "coverage mtime unreadable"
            );
            counts.unreadable = true;
            false
        }
    }
}

fn source_is_absent_pre_t334(report: &SourceImportReport) -> bool {
    report.status == "skipped" && report.skip_reason.as_deref() == Some("absent_pre_t334")
}

fn clip_next_step(s: String) -> String {
    if s.chars().count() <= NEXT_STEP_MAX {
        return s;
    }
    s.chars().take(NEXT_STEP_MAX).collect()
}

/// Branch order (T360): missing OpenCode binary → sidechain-only skip →
/// never_exercised (Some(0)/0/0) → deficit (Some(n) > vault) → ok.
#[allow(clippy::too_many_arguments)]
fn classify_source(
    name: &str,
    mode: &str,
    disk_eligible: Option<u64>,
    sidechain: u64,
    vault_sessions: u64,
    days: usize,
    opencode_missing: bool,
    import_cmd: &str,
) -> SourceCoverage {
    let eligible = disk_eligible.unwrap_or(0);
    let mut status = "ok".to_string();
    let mut next_step = String::new();

    if opencode_missing {
        status = "expected_skip".to_string();
        next_step = "set AI_BRAINS_OPENCODE_BIN".to_string();
    } else if disk_eligible.is_some() && eligible == 0 && sidechain > 0 {
        status = "expected_skip".to_string();
    } else if disk_eligible == Some(0) && sidechain == 0 && vault_sessions == 0 {
        status = "never_exercised".to_string();
        next_step = format!("start a {name} session; then ai-brains capture coverage");
    } else if disk_eligible.is_some() && eligible > vault_sessions {
        status = "deficit".to_string();
        next_step = format!("ai-brains {import_cmd} --days {days}");
    }

    SourceCoverage {
        source: name.to_string(),
        mode: mode.to_string(),
        disk_eligible,
        disk_skipped_sidechain: sidechain,
        disk_note: None,
        vault_sessions,
        status,
        next_step: clip_next_step(next_step),
    }
}

fn classify_grok(
    eligible: u64,
    sidechain: u64,
    vault_sessions: u64,
    days: usize,
) -> SourceCoverage {
    let mut row = classify_source(
        "grok",
        "hook+import",
        Some(eligible),
        sidechain,
        vault_sessions,
        days,
        false,
        "grok-import",
    );
    if eligible > vault_sessions {
        row.status = "unverifiable_subagent".to_string();
        row.next_step = clip_next_step(format!("ai-brains grok-import --days {days} --dry-run"));
    }
    row
}

fn classify_opencode(vault_sessions: u64, missing_binary: bool) -> SourceCoverage {
    let mut row = classify_source(
        "opencode",
        "hook+import",
        None,
        0,
        vault_sessions,
        30,
        missing_binary,
        "opencode-import",
    );
    row.disk_note = Some("requires_opencode_bin".to_string());
    if !missing_binary && vault_sessions == 0 {
        row.status = "never_exercised".to_string();
        row.next_step = clip_next_step(
            "start an opencode session; then ai-brains capture coverage".to_string(),
        );
    }
    row
}

fn classify_opencode_row(
    opts: &CoverageOptions,
    project_paths: Option<&[String]>,
    cutoff: SystemTime,
    vault_sessions: u64,
    last_import_missing: bool,
    warnings: &mut Vec<String>,
) -> SourceCoverage {
    if opts.global {
        return classify_opencode(vault_sessions, last_import_missing);
    }

    let list_raw = if let Some(injected) = opts.opencode_list_json_override.as_deref() {
        Some(injected.to_string())
    } else if opts.home_override.is_some() {
        None
    } else {
        let resolved = resolve_opencode_bin(None);
        match resolved.path {
            Some(bin) => {
                let cwd = project_paths.and_then(|paths| {
                    paths
                        .iter()
                        .map(std::path::PathBuf::from)
                        .find(|p| p.is_dir())
                });
                match list_opencode_sessions_json(
                    &bin,
                    OPENCODE_LIST_DEFAULT_CAP,
                    None,
                    cwd.as_deref(),
                ) {
                    Ok(raw) => Some(raw),
                    Err(e) => {
                        if opts.format.eq_ignore_ascii_case("json") {
                            // T257: JSON stdout stays machine-clean. Surface the soft
                            // failure as a warning token instead of a log line.
                            warnings.push("opencode_list_failed".to_string());
                            tracing::debug!(error = %e, "opencode session list failed");
                        } else {
                            tracing::warn!(error = %e, "opencode session list failed");
                        }
                        None
                    }
                }
            }
            None => None,
        }
    };

    let Some(raw) = list_raw else {
        return classify_opencode(vault_sessions, last_import_missing);
    };

    let counts = count_opencode_from_list(&raw, cutoff, project_paths, warnings);
    classify_source(
        "opencode",
        "hook+import",
        Some(counts.eligible),
        counts.sidechain,
        vault_sessions,
        opts.days,
        false,
        "opencode-import",
    )
}

fn count_opencode_from_list(
    raw: &str,
    cutoff: SystemTime,
    project_paths: Option<&[String]>,
    warnings: &mut Vec<String>,
) -> DiskCounts {
    let mut counts = DiskCounts::default();
    let Ok(mut sources) = parse_session_list_json(raw) else {
        counts.unreadable = true;
        return counts;
    };
    if sources.len() >= OPENCODE_LIST_DEFAULT_CAP {
        push_warn(warnings, "opencode_list_capped");
    }
    let cutoff_ms = cutoff
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    for src in sources.drain(..) {
        if src.parent_id.is_some() {
            counts.sidechain += 1;
            continue;
        }
        if let Some(paths) = project_paths
            && !opencode_source_matches_scope(&src, paths)
        {
            continue;
        }
        match src.updated_ms {
            Some(ms) if ms < cutoff_ms => {}
            _ => counts.eligible += 1,
        }
    }
    counts
}

fn count_agy_disk(
    home: Option<&Path>,
    cutoff: SystemTime,
    include_wsl: bool,
    project_paths: Option<&[String]>,
) -> DiskCounts {
    match discover_sessions_from_home(home, include_wsl) {
        Ok(sources) => {
            let history = home
                .map(load_agy_history_index_from_home)
                .unwrap_or_default();
            let mut counts = DiskCounts::default();
            for src in sources {
                if let Some(paths) = project_paths
                    && !agy_source_matches_scope(&src, &history, paths)
                {
                    continue;
                }
                if mtime_in_window(&src.path, cutoff, &mut counts) {
                    counts.eligible += 1;
                }
            }
            counts
        }
        Err(e) => {
            tracing::warn!(error = %e, "agy discover unreadable");
            DiskCounts {
                eligible: 0,
                sidechain: 0,
                unreadable: true,
            }
        }
    }
}

fn count_grok_disk(
    home: Option<&Path>,
    cutoff: SystemTime,
    project_paths: Option<&[String]>,
) -> DiskCounts {
    let Some(grok_home) = resolve_grok_home(home) else {
        return DiskCounts::default();
    };
    let sessions = grok_home.join("sessions");
    let mut counts = DiskCounts::default();
    walk_grok_chat_history(&sessions, cutoff, &mut counts, project_paths, true);
    counts
}

fn walk_grok_chat_history(
    dir: &Path,
    cutoff: SystemTime,
    counts: &mut DiskCounts,
    project_paths: Option<&[String]>,
    at_sessions_root: bool,
) {
    let Some(rd) = read_existing_dir(dir, counts) else {
        return;
    };
    for entry in rd {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(error = %e, "coverage dirent unreadable");
                counts.unreadable = true;
                continue;
            }
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.ends_with(".lock") {
            continue;
        }
        if dirent_is_dir(&entry, counts) {
            if at_sessions_root
                && let Some(paths) = project_paths
                && !grok_first_level_matches(&name, paths)
            {
                continue;
            }
            walk_grok_chat_history(&path, cutoff, counts, project_paths, false);
            continue;
        }
        if at_sessions_root && project_paths.is_some() {
            continue;
        }
        if !name.eq_ignore_ascii_case("chat_history.jsonl") {
            continue;
        }
        if !mtime_in_window(&path, cutoff, counts) {
            continue;
        }
        if is_subagent_session(&path, None)
            || is_subagent_session(&path, load_grok_session_summary(&path).as_ref())
        {
            counts.sidechain += 1;
        } else {
            counts.eligible += 1;
        }
    }
}

fn count_claude_disk(
    home: Option<&Path>,
    cutoff: SystemTime,
    project_paths: Option<&[String]>,
) -> DiskCounts {
    let Some(claude_home) = resolve_claude_home(home) else {
        return DiskCounts::default();
    };
    let projects = claude_home.join("projects");
    let mut counts = DiskCounts::default();
    walk_claude_jsonl(&projects, cutoff, &mut counts, project_paths, true);
    counts
}

fn walk_claude_jsonl(
    dir: &Path,
    cutoff: SystemTime,
    counts: &mut DiskCounts,
    project_paths: Option<&[String]>,
    at_projects_root: bool,
) {
    let Some(rd) = read_existing_dir(dir, counts) else {
        return;
    };
    for entry in rd {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(error = %e, "coverage dirent unreadable");
                counts.unreadable = true;
                continue;
            }
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if dirent_is_dir(&entry, counts) {
            if at_projects_root
                && let Some(paths) = project_paths
                && !claude_folder_matches(&name, paths)
            {
                continue;
            }
            walk_claude_jsonl(&path, cutoff, counts, project_paths, false);
            continue;
        }
        if at_projects_root && project_paths.is_some() {
            continue;
        }
        if !name.to_ascii_lowercase().ends_with(".jsonl") {
            continue;
        }
        if !mtime_in_window(&path, cutoff, counts) {
            continue;
        }
        if is_claude_sidechain_path(&path) {
            counts.sidechain += 1;
        } else {
            counts.eligible += 1;
        }
    }
}

fn count_codex_disk(
    home: Option<&Path>,
    cutoff: SystemTime,
    project_paths: Option<&[String]>,
) -> DiskCounts {
    let Some(codex_home) = resolve_codex_home(home) else {
        return DiskCounts::default();
    };
    let sessions = codex_home.join("sessions");
    let mut counts = DiskCounts::default();
    walk_codex_rollouts(&sessions, cutoff, &mut counts, project_paths);
    counts
}

/// Filename filter matching `discover_codex_sessions` (`rollout-*.jsonl`).
/// This-project walks stream `session_meta` cwd only (T369); global stays
/// filename + mtime (no peek).
fn walk_codex_rollouts(
    dir: &Path,
    cutoff: SystemTime,
    counts: &mut DiskCounts,
    project_paths: Option<&[String]>,
) {
    let Some(rd) = read_existing_dir(dir, counts) else {
        return;
    };
    for entry in rd {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(error = %e, "coverage dirent unreadable");
                counts.unreadable = true;
                continue;
            }
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if dirent_is_dir(&entry, counts) {
            walk_codex_rollouts(&path, cutoff, counts, project_paths);
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if !(lower.starts_with("rollout-") && lower.ends_with(".jsonl")) {
            continue;
        }
        if !mtime_in_window(&path, cutoff, counts) {
            continue;
        }
        if let Some(paths) = project_paths {
            let (_sid, cwd) = peek_codex_session_meta(&path);
            let Some(cwd) = cwd.filter(|s| !s.is_empty()) else {
                continue;
            };
            if !paths
                .iter()
                .any(|p| paths_refer_to_same_location(&cwd, p.as_str()))
            {
                continue;
            }
        }
        counts.eligible += 1;
    }
}

fn count_cursor_disk(
    home: Option<&Path>,
    cutoff: SystemTime,
    folder_allow: Option<&[String]>,
) -> DiskCounts {
    let Some(cursor_home) = resolve_cursor_home(home) else {
        return DiskCounts::default();
    };
    let sources = match discover_cursor_sessions(&cursor_home) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "cursor discover unreadable");
            return DiskCounts {
                eligible: 0,
                sidechain: 0,
                unreadable: true,
            };
        }
    };
    let mut counts = DiskCounts::default();
    for src in sources {
        if let Some(allow) = folder_allow
            && !allow
                .iter()
                .any(|s| s.eq_ignore_ascii_case(&src.project_folder))
        {
            continue;
        }
        if !mtime_in_window(&src.path, cutoff, &mut counts) {
            continue;
        }
        if is_cursor_sidechain_path(&src.path) {
            counts.sidechain += 1;
        } else {
            counts.eligible += 1;
        }
    }
    counts
}

fn cursor_unbound_folders(
    cursor_home: &Path,
    aliases: &[(ProjectId, String)],
) -> (Vec<String>, bool) {
    let slugs: Vec<String> = aliases
        .iter()
        .flat_map(|(_, path)| cursor_project_slug_candidates(path))
        .collect();
    let projects = cursor_home.join("projects");
    let rd = match std::fs::read_dir(&projects) {
        Ok(r) => r,
        Err(e) if is_absent_path(&e) => return (Vec::new(), false),
        Err(e) => {
            tracing::warn!(
                error = %e,
                path = %projects.display(),
                "coverage cursor projects unreadable"
            );
            return (Vec::new(), true);
        }
    };
    let mut unbound = Vec::new();
    let mut counts = DiskCounts::default();
    for entry in rd {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(error = %e, "coverage dirent unreadable");
                counts.unreadable = true;
                continue;
            }
        };
        if !dirent_is_dir(&entry, &mut counts) {
            continue;
        }
        let folder = entry.file_name().to_string_lossy().to_string();
        if folder.eq_ignore_ascii_case("subagents") {
            continue;
        }
        let matched = slugs.iter().any(|s| s.eq_ignore_ascii_case(&folder));
        if !matched {
            unbound.push(folder);
        }
    }
    unbound.sort();
    (unbound, counts.unreadable)
}

fn human_intro(days: usize, scope: &str) -> String {
    let mut out = format!("Capture coverage (last {days} days)\n");
    if scope == "project" {
        out.push_str("Scope: this project\n");
    }
    out
}

fn print_human(report: &CoverageReport) {
    print!("{}", human_intro(report.days, &report.scope));
    println!(
        "{:<10} {:<12} {:>6} {:>10} {:>6} {:<24} Next step",
        "Source", "Mode", "Disk", "Sidechain", "Vault", "Status"
    );
    for src in &report.sources {
        let disk = match src.disk_eligible {
            None => "—".to_string(),
            Some(n) => n.to_string(),
        };
        let next = if src.next_step.is_empty() {
            "—"
        } else {
            src.next_step.as_str()
        };
        println!(
            "{:<10} {:<12} {:>6} {:>10} {:>6} {:<24} {}",
            src.source,
            src.mode,
            disk,
            src.disk_skipped_sidechain,
            src.vault_sessions,
            src.status,
            next
        );
    }
    if !report.unbound_folders.is_empty() {
        println!("Unbound Cursor folders:");
        for folder in &report.unbound_folders {
            println!("  {folder}");
        }
    }
    if !report.warnings.is_empty() {
        println!("Warnings: {}", report.warnings.join(", "));
    }
    if report.multi_import.is_none() && !report.warnings.iter().any(|w| w == "unreadable") {
        println!("multi_import: —");
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, non_snake_case)]
mod tests {
    use super::*;
    use crate::commands::multi_import::LAST_MULTI_IMPORT_KEY;
    use ai_brains_core::ids::{HarnessId, ProjectId, SessionId};
    use ai_brains_core::privacy::Privacy;
    use ai_brains_crypto::{DataKey, SqlCipherKey};
    use ai_brains_events::constructors::EventBuilder;
    use ai_brains_events::{
        Actor, AggregateType, Payload, ProjectRegisteredPayload, RepositoryPathAliasAddedPayload,
        SessionStartedPayload,
    };
    use ai_brains_store::{EventStore, SqliteEventStore, VaultConnection};
    use std::fs;
    use std::io::Write;
    use std::str::FromStr;
    use tempfile::TempDir;

    const CURSOR_SID: &str = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaa01";
    const PROJECT_PATH: &str = r"C:\dev\ai-brains";

    fn open_store() -> (TempDir, SqliteEventStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("v.db");
        let key = DataKey::generate();
        let sql_key = SqlCipherKey::from_data_key(&key);
        let conn = VaultConnection::open(&db, &sql_key).expect("open");
        conn.migrate().expect("migrate");
        (dir, SqliteEventStore::new(conn))
    }

    fn register_project(store: &SqliteEventStore, project_id: ProjectId) {
        store
            .append_event(
                &EventBuilder::new(
                    AggregateType::Project,
                    project_id.as_uuid(),
                    Actor::System,
                    Privacy::LocalOnly,
                )
                .build(Payload::ProjectRegistered(ProjectRegisteredPayload {
                    project_id,
                    name: "t337".into(),
                    tx_id: None,
                }))
                .expect("project"),
            )
            .expect("append project");
    }

    fn add_path_alias(store: &SqliteEventStore, project_id: ProjectId, normalized_path: &str) {
        store
            .append_event(
                &EventBuilder::new(
                    AggregateType::Project,
                    project_id.as_uuid(),
                    Actor::System,
                    Privacy::LocalOnly,
                )
                .build(Payload::RepositoryPathAliasAdded(
                    RepositoryPathAliasAddedPayload {
                        project_id,
                        normalized_path: normalized_path.to_string(),
                    },
                ))
                .expect("alias"),
            )
            .expect("append alias");
    }

    fn start_harness_session(store: &SqliteEventStore, project_id: ProjectId, harness_uuid: &str) {
        let session_id = SessionId::new();
        let harness = HarnessId::from_str(harness_uuid).expect("harness");
        store
            .append_event(
                &EventBuilder::new(
                    AggregateType::Session,
                    session_id.as_uuid(),
                    Actor::Harness(harness),
                    Privacy::LocalOnly,
                )
                .build(Payload::SessionStarted(SessionStartedPayload {
                    session_id,
                    project_id,
                    tx_id: None,
                }))
                .expect("session"),
            )
            .expect("append session");
    }

    fn write_file(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        let mut f = fs::File::create(path).expect("create");
        f.write_all(body.as_bytes()).expect("write");
    }

    fn set_old_mtime(path: &Path, days_ago: u64) {
        let f = fs::File::options().write(true).open(path).expect("open");
        let ts = SystemTime::now()
            .checked_sub(Duration::from_secs(days_ago.saturating_mul(86_400)))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        f.set_modified(ts).expect("mtime");
    }

    fn coverage_opts(home: &Path, project_id: ProjectId, days: usize) -> CoverageOptions {
        CoverageOptions {
            days,
            format: "json".to_string(),
            global: false,
            project_id: Some(project_id),
            home_override: Some(home.to_path_buf()),
            cwd_override: None,
            opencode_list_json_override: None,
        }
    }

    fn coverage_opts_global(home: &Path, project_id: ProjectId, days: usize) -> CoverageOptions {
        CoverageOptions {
            days,
            format: "json".to_string(),
            global: true,
            project_id: Some(project_id),
            home_override: Some(home.to_path_buf()),
            cwd_override: None,
            opencode_list_json_override: None,
        }
    }

    fn source<'a>(report: &'a CoverageReport, name: &str) -> &'a SourceCoverage {
        report
            .sources
            .iter()
            .find(|s| s.source == name)
            .unwrap_or_else(|| panic!("missing source {name}"))
    }

    fn cursor_parent_jsonl(home: &Path, folder: &str) -> PathBuf {
        home.join(".cursor")
            .join("projects")
            .join(folder)
            .join("agent-transcripts")
            .join(CURSOR_SID)
            .join(format!("{CURSOR_SID}.jsonl"))
    }

    #[test]
    fn capture_coverage__cursor_parent_jsonl_empty_vault__deficit_next_step() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\x");
        write_file(&cursor_parent_jsonl(home.path(), "c-dev-x"), "{}\n");

        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        let cursor = source(&report, "cursor");
        assert_eq!(cursor.mode, "import_only");
        assert!(cursor.disk_eligible.unwrap_or(0) >= 1);
        assert_eq!(cursor.status, "deficit");
        assert!(
            cursor.next_step.contains("cursor-import"),
            "next_step={}",
            cursor.next_step
        );
        assert!(!cursor.next_step.contains("--force"));
    }

    #[test]
    fn capture_coverage__subagents_dir__counted_sidechain_not_eligible() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\x");
        let side = home
            .path()
            .join(".cursor")
            .join("projects")
            .join("c-dev-x")
            .join("agent-transcripts")
            .join("subagents")
            .join("foo.jsonl");
        write_file(&side, "{}\n");

        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        let cursor = source(&report, "cursor");
        assert!(
            cursor.disk_skipped_sidechain >= 1,
            "sidechain={}",
            cursor.disk_skipped_sidechain
        );
        assert_eq!(cursor.disk_eligible, Some(0));
        assert_ne!(cursor.status, "deficit");
        assert_eq!(cursor.status, "expected_skip");
    }

    #[test]
    fn capture_coverage__grok_subagent_path__expected_skip() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        write_file(
            &home
                .path()
                .join(".grok")
                .join("sessions")
                .join("subagent-role")
                .join("sid")
                .join("chat_history.jsonl"),
            "{}\n",
        );

        let report = build_report(
            store.connection(),
            &coverage_opts_global(home.path(), project_id, 30),
        )
        .expect("report");
        let grok = source(&report, "grok");
        assert_eq!(grok.status, "expected_skip");
        assert!(grok.disk_skipped_sidechain >= 1);
        assert_eq!(grok.disk_eligible, Some(0));
        assert!(
            !grok.next_step.contains("--force"),
            "next_step={}",
            grok.next_step
        );
    }

    #[test]
    fn capture_coverage__grok_subagent_summary__expected_skip() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        let sess = home
            .path()
            .join(".grok")
            .join("sessions")
            .join("C%3A")
            .join("sid");
        write_file(&sess.join("chat_history.jsonl"), "{}\n");
        write_file(&sess.join("summary.json"), r#"{"agent_name":"Explore"}"#);

        let report = build_report(
            store.connection(),
            &coverage_opts_global(home.path(), project_id, 30),
        )
        .expect("report");
        let grok = source(&report, "grok");
        assert_eq!(grok.status, "expected_skip");
        assert_eq!(grok.disk_eligible, Some(0));
        assert!(
            grok.disk_skipped_sidechain >= 1,
            "sidechain={}",
            grok.disk_skipped_sidechain
        );
        assert!(grok.next_step.is_empty(), "next_step={}", grok.next_step);
    }

    #[test]
    fn capture_coverage__grok_summary_non_main__project_scope() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\x");
        start_harness_session(&store, project_id, GROK_HARNESS_UUID);
        let enc = percent_encode_path_component(r"C:\dev\x");
        let group = home.path().join(".grok").join("sessions").join(&enc);
        write_file(&group.join("sid").join("chat_history.jsonl"), "{}\n");
        write_file(
            &group.join("sid").join("summary.json"),
            r#"{"agent_name":"Explore"}"#,
        );
        write_file(&group.join("sid2").join("chat_history.jsonl"), "{}\n");

        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        let grok = source(&report, "grok");
        assert_eq!(grok.disk_eligible, Some(1), "grok={grok:?}");
        assert!(
            grok.disk_skipped_sidechain >= 1,
            "sidechain={}",
            grok.disk_skipped_sidechain
        );
        assert_eq!(grok.status, "ok");
        assert!(grok.next_step.is_empty(), "next_step={}", grok.next_step);
    }

    #[test]
    fn capture_coverage__claude_hyphen_dash_folder__this_project_disk() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\ai-brains");
        write_file(
            &home
                .path()
                .join(".claude")
                .join("projects")
                .join("C--dev-AI-Brains")
                .join("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa.jsonl"),
            "{}\n",
        );

        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        let claude = source(&report, "claude");
        assert_eq!(claude.disk_eligible, Some(1), "claude={claude:?}");
        assert_eq!(claude.status, "deficit");
        assert!(
            claude.next_step.contains("claude-import"),
            "next_step={}",
            claude.next_step
        );
        assert!(
            !claude.next_step.contains("--global"),
            "next_step={}",
            claude.next_step
        );
    }

    #[test]
    fn capture_coverage__claude_deficit_next__this_project_omits_global_flag() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\ai-brains");
        write_file(
            &home
                .path()
                .join(".claude")
                .join("projects")
                .join("C--dev-AI-Brains")
                .join("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaa03.jsonl"),
            "{}\n",
        );
        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        let claude = source(&report, "claude");
        assert!(
            claude.next_step.contains("claude-import"),
            "next_step={}",
            claude.next_step
        );
        assert!(
            !claude.next_step.contains("--global"),
            "next_step={}",
            claude.next_step
        );
    }

    #[test]
    fn capture_coverage__claude_deficit_next__global_appends_global_flag() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\ai-brains");
        write_file(
            &home
                .path()
                .join(".claude")
                .join("projects")
                .join("C--dev-AI-Brains")
                .join("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaa04.jsonl"),
            "{}\n",
        );
        let report = build_report(
            store.connection(),
            &coverage_opts_global(home.path(), project_id, 30),
        )
        .expect("report");
        let claude = source(&report, "claude");
        assert_eq!(claude.status, "deficit");
        assert!(
            claude.next_step.contains("claude-import"),
            "next_step={}",
            claude.next_step
        );
        assert!(
            claude.next_step.contains("--global"),
            "next_step={}",
            claude.next_step
        );
    }

    fn write_agy_brain_fixture(home: &Path, cid: &str, workspace: &str) {
        write_file(
            &home
                .join(".gemini")
                .join("antigravity-cli")
                .join("brain")
                .join(cid)
                .join(".system_generated")
                .join("logs")
                .join("transcript.jsonl"),
            "{}\n",
        );
        let hist = home
            .join(".gemini")
            .join("antigravity-cli")
            .join("history.jsonl");
        let ws_json = serde_json::to_string(workspace).expect("ws");
        let line = format!(
            "{{\"display\":\"t\",\"timestamp\":1000,\"workspace\":{ws_json},\"conversationId\":\"{cid}\"}}\n"
        );
        if let Some(parent) = hist.parent() {
            fs::create_dir_all(parent).expect("mkdir hist");
        }
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&hist)
            .expect("open hist")
            .write_all(line.as_bytes())
            .expect("write hist");
    }

    fn write_codex_rollout_fixture(home: &Path, sid: &str, cwd: &str) {
        let cwd_json = cwd.replace('\\', r"\\");
        write_file(
            &home
                .join(".codex")
                .join("sessions")
                .join("2026")
                .join("09")
                .join("01")
                .join(format!("rollout-2026-09-01T12-00-00-{sid}.jsonl")),
            &format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{sid}\",\"cwd\":\"{cwd_json}\"}}}}\n"
            ),
        );
    }

    #[test]
    fn capture_coverage__codex_this_project_disk__counts_cwd_match() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\ai-brains");
        write_codex_rollout_fixture(
            home.path(),
            "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaa21",
            r"C:\dev\AI-Brains",
        );
        write_codex_rollout_fixture(
            home.path(),
            "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaa22",
            r"C:\dev\other",
        );
        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        let codex = source(&report, "codex");
        assert_eq!(codex.disk_eligible, Some(1), "codex={codex:?}");
        assert_eq!(source(&report, "agy").disk_eligible, Some(0));
        assert_eq!(source(&report, "agy").disk_note, None);
        assert_eq!(codex.status, "deficit");
        assert!(
            codex.next_step.contains("codex-import"),
            "next_step={}",
            codex.next_step
        );
        assert!(
            !codex.next_step.contains("--global"),
            "next_step={}",
            codex.next_step
        );
    }

    #[test]
    fn capture_coverage__codex_deficit_next__global_appends_global_flag() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        write_codex_rollout_fixture(
            home.path(),
            "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaa23",
            r"C:\dev\AI-Brains",
        );
        write_codex_rollout_fixture(
            home.path(),
            "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaa24",
            r"C:\dev\other",
        );
        let report = build_report(
            store.connection(),
            &coverage_opts_global(home.path(), project_id, 30),
        )
        .expect("report");
        let codex = source(&report, "codex");
        assert_eq!(codex.status, "deficit");
        assert!(
            codex.next_step.contains("codex-import"),
            "next_step={}",
            codex.next_step
        );
        assert!(
            codex.next_step.contains("--global"),
            "next_step={}",
            codex.next_step
        );
    }

    #[test]
    fn capture_coverage__agy_this_project_disk__counts_history_workspace() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\ai-brains");
        write_agy_brain_fixture(
            home.path(),
            "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaa51",
            r"C:\dev\AI-Brains",
        );
        write_agy_brain_fixture(
            home.path(),
            "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaa52",
            r"C:\dev\other",
        );
        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        let agy = source(&report, "agy");
        assert_eq!(agy.disk_eligible, Some(1), "agy={agy:?}");
        assert_eq!(source(&report, "opencode").disk_eligible, None);
        assert_eq!(
            source(&report, "opencode").disk_note.as_deref(),
            Some("requires_opencode_bin")
        );
        assert_eq!(agy.status, "deficit");
        assert!(
            agy.next_step.contains("antigravity-import"),
            "next_step={}",
            agy.next_step
        );
        assert!(
            !agy.next_step.contains("--global"),
            "next_step={}",
            agy.next_step
        );
    }

    #[test]
    fn capture_coverage__agy_deficit_next__global_appends_global_flag() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        write_agy_brain_fixture(
            home.path(),
            "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaa53",
            r"C:\dev\AI-Brains",
        );
        write_agy_brain_fixture(
            home.path(),
            "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaa54",
            r"C:\dev\other",
        );
        let report = build_report(
            store.connection(),
            &coverage_opts_global(home.path(), project_id, 30),
        )
        .expect("report");
        let agy = source(&report, "agy");
        assert_eq!(agy.status, "deficit");
        assert!(
            agy.next_step.contains("antigravity-import"),
            "next_step={}",
            agy.next_step
        );
        assert!(
            agy.next_step.contains("--global"),
            "next_step={}",
            agy.next_step
        );
    }

    #[test]
    fn capture_coverage__claude_garbage_jsonl_body__classifies_by_dash_folder() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\ai-brains");
        let jsonl = home
            .path()
            .join(".claude")
            .join("projects")
            .join("C--dev-AI-Brains")
            .join("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.jsonl");
        if let Some(parent) = jsonl.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(&jsonl, [0u8, 0xff, 0xfe, b'n', b'o', b't']).expect("garbage jsonl");

        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        let claude = source(&report, "claude");
        assert!(claude.disk_eligible.unwrap_or(0) >= 1, "claude={claude:?}");
        assert_ne!(claude.status, "never_exercised");
    }

    #[test]
    fn capture_coverage__grok_non_path_eligible_empty_vault__unverifiable_subagent() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        write_file(
            &home
                .path()
                .join(".grok")
                .join("sessions")
                .join("C%3A")
                .join("sid")
                .join("chat_history.jsonl"),
            "{}\n",
        );

        let report = build_report(
            store.connection(),
            &coverage_opts_global(home.path(), project_id, 30),
        )
        .expect("report");
        let grok = source(&report, "grok");
        assert_eq!(grok.status, "unverifiable_subagent");
        assert!(grok.disk_eligible.unwrap_or(0) >= 1);
        assert!(
            grok.next_step.contains("grok-import"),
            "next_step={}",
            grok.next_step
        );
        assert!(
            grok.next_step.contains("--dry-run"),
            "next_step={}",
            grok.next_step
        );
        assert!(!grok.next_step.contains("--force"));
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w == "grok_batch_empty_all_subagent"),
            "warnings={:?}",
            report.warnings
        );
    }

    #[test]
    fn classify_source__disk_gt_vault_nonzero__deficit() {
        let row = classify_source(
            "claude",
            "hook+import",
            Some(5),
            0,
            2,
            30,
            false,
            "claude-import",
        );
        assert_eq!(row.status, "deficit");
        assert!(row.next_step.contains("claude-import"), "{}", row.next_step);
        assert!(row.next_step.contains("--days"), "{}", row.next_step);
        assert!(!row.next_step.contains("--force"));
    }

    #[test]
    fn classify_grok__disk_gt_vault_nonzero__unverifiable_dry_run() {
        let row = classify_grok(5, 0, 2, 30);
        assert_eq!(row.status, "unverifiable_subagent");
        assert!(row.next_step.contains("grok-import"), "{}", row.next_step);
        assert!(row.next_step.contains("--dry-run"), "{}", row.next_step);
        assert!(!row.next_step.contains("--force"));
    }

    #[test]
    fn classify_source__zero_disk_zero_vault__never_exercised() {
        let row = classify_source(
            "claude",
            "hook+import",
            Some(0),
            0,
            0,
            30,
            false,
            "claude-import",
        );
        assert_eq!(row.status, "never_exercised");
        assert!(!row.next_step.is_empty());
        assert!(
            row.next_step.contains("capture coverage"),
            "{}",
            row.next_step
        );
        assert!(row.next_step.contains("claude"), "{}", row.next_step);
        assert!(row.next_step.chars().count() <= NEXT_STEP_MAX);
        assert!(!row.next_step.contains("harness install"));
        let json = serde_json::to_value(&row).expect("json");
        assert_eq!(json["status"].as_str(), Some("never_exercised"));
        assert!(json["status"].is_string());
    }

    #[test]
    fn classify_source__disk_le_vault__ok() {
        let row = classify_source(
            "cursor",
            "import_only",
            Some(4),
            0,
            11,
            30,
            false,
            "cursor-import",
        );
        assert_eq!(row.status, "ok");
        assert!(row.next_step.is_empty());
    }

    #[test]
    fn classify_opencode__zero_vault_binary_present__never_exercised() {
        let row = classify_opencode(0, false);
        assert_eq!(row.status, "never_exercised");
        assert!(
            row.next_step.contains("capture coverage"),
            "{}",
            row.next_step
        );
        assert!(row.next_step.contains("opencode"), "{}", row.next_step);
        let skip = classify_opencode(0, true);
        assert_eq!(skip.status, "expected_skip");
    }

    #[test]
    fn capture_coverage__grok_disk_gt_vault_nonzero__unverifiable_no_batch_warning() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        start_harness_session(&store, project_id, GROK_HARNESS_UUID);
        write_file(
            &home
                .path()
                .join(".grok")
                .join("sessions")
                .join("C%3A")
                .join("sid")
                .join("chat_history.jsonl"),
            "{}\n",
        );
        write_file(
            &home
                .path()
                .join(".grok")
                .join("sessions")
                .join("C%3A")
                .join("sid2")
                .join("chat_history.jsonl"),
            "{}\n",
        );

        let report = build_report(
            store.connection(),
            &coverage_opts_global(home.path(), project_id, 30),
        )
        .expect("report");
        let grok = source(&report, "grok");
        assert!(grok.disk_eligible.unwrap_or(0) >= 2);
        assert!(grok.vault_sessions >= 1);
        assert!(grok.disk_eligible.unwrap_or(0) > grok.vault_sessions);
        assert_eq!(grok.status, "unverifiable_subagent");
        assert!(grok.next_step.contains("--dry-run"), "{}", grok.next_step);
        assert!(
            !report
                .warnings
                .iter()
                .any(|w| w == "grok_batch_empty_all_subagent"),
            "warnings={:?}",
            report.warnings
        );
    }

    #[test]
    fn capture_coverage__session_started_cursor_actor__vault_sessions() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\x");
        start_harness_session(&store, project_id, CURSOR_HARNESS_UUID);
        write_file(&cursor_parent_jsonl(home.path(), "c-dev-x"), "{}\n");

        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        let cursor = source(&report, "cursor");
        assert!(cursor.vault_sessions >= 1);
        assert_ne!(cursor.status, "deficit");
    }

    #[test]
    fn vault_session_total__sums_harnesses_excludes_foreign_project() {
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        let other = ProjectId::new();
        register_project(&store, project_id);
        register_project(&store, other);
        start_harness_session(&store, project_id, GROK_HARNESS_UUID);
        start_harness_session(&store, project_id, CLAUDE_HARNESS_UUID);
        start_harness_session(&store, other, GROK_HARNESS_UUID);
        let n = vault_session_total(store.connection(), Some(&project_id)).expect("total");
        assert_eq!(n, 2);
        let empty =
            vault_session_total(store.connection(), Some(&ProjectId::new())).expect("empty");
        assert_eq!(empty, 0);
    }

    #[test]
    fn capture_coverage__alias_mixed_case_slug__not_unbound() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, PROJECT_PATH);
        fs::create_dir_all(
            home.path()
                .join(".cursor")
                .join("projects")
                .join("c-dev-AI-Brains"),
        )
        .expect("mkdir");

        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        assert!(
            !report
                .unbound_folders
                .iter()
                .any(|f| f.eq_ignore_ascii_case("c-dev-AI-Brains")),
            "unbound={:?}",
            report.unbound_folders
        );
    }

    #[test]
    fn capture_coverage__wsl_folder_windows_alias__not_unbound() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, PROJECT_PATH);
        fs::create_dir_all(
            home.path()
                .join(".cursor")
                .join("projects")
                .join("mnt-c-dev-AI-Brains"),
        )
        .expect("mkdir");

        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        assert!(
            !report
                .unbound_folders
                .iter()
                .any(|f| f.eq_ignore_ascii_case("mnt-c-dev-AI-Brains")),
            "unbound={:?}",
            report.unbound_folders
        );
    }

    #[test]
    fn capture_coverage__empty_window_folder__unbound_listed() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        fs::create_dir_all(
            home.path()
                .join(".cursor")
                .join("projects")
                .join("empty-window"),
        )
        .expect("mkdir");
        fs::create_dir_all(
            home.path()
                .join(".cursor")
                .join("projects")
                .join("c-dev-this"),
        )
        .expect("mkdir this");
        fs::create_dir_all(
            home.path()
                .join(".cursor")
                .join("projects")
                .join("1786745694653"),
        )
        .expect("mkdir numeric");

        let report = build_report(
            store.connection(),
            &coverage_opts_global(home.path(), project_id, 30),
        )
        .expect("report");
        assert!(
            report.unbound_folders.iter().any(|f| f == "empty-window"),
            "unbound={:?}",
            report.unbound_folders
        );
        let mut sorted = report.unbound_folders.clone();
        sorted.sort();
        assert_eq!(report.unbound_folders, sorted);
        assert!(
            report.unbound_folders.iter().any(|f| f == "1786745694653"),
            "AC4 numeric; unbound={:?}",
            report.unbound_folders
        );
        assert!(
            report.unbound_folders.iter().any(|f| f == "c-dev-this"),
            "AC4 c-dev-this; unbound={:?}",
            report.unbound_folders
        );
    }

    #[test]
    fn capture_coverage__three_source_multi_import__stale_warning() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        let three_source = r#"{
            "v": 1,
            "at": "2026-08-31T07:00:24Z",
            "agy": {"status": "ok", "sessions": 1, "imported_turns": 1, "unbound": 0},
            "grok": {"status": "ok", "sessions": 0, "imported_turns": 0, "unbound": 0},
            "opencode": {"status": "ok", "sessions": 0, "imported_turns": 0, "unbound": 0}
        }"#;
        store
            .set_sync_state(LAST_MULTI_IMPORT_KEY, three_source)
            .expect("sync");

        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        assert!(
            report.warnings.iter().any(|w| w == "stale_multi_import"),
            "warnings={:?}",
            report.warnings
        );
        let mi = report.multi_import.as_ref().expect("parsed multi_import");
        assert_eq!(mi.claude.skip_reason.as_deref(), Some("absent_pre_t334"));
        assert_eq!(mi.claude.status, "skipped");

        store
            .set_sync_state(
                LAST_MULTI_IMPORT_KEY,
                r#"{
                    "v": 1,
                    "at": "2026-08-31T07:00:24Z",
                    "agy": {"status": "ok", "sessions": 0, "imported_turns": 0, "unbound": 0},
                    "grok": {"status": "ok", "sessions": 0, "imported_turns": 0, "unbound": 0},
                    "opencode": {"status": "ok", "sessions": 0, "imported_turns": 0, "unbound": 0},
                    "claude": {"status": "skipped", "skip_reason": "absent_pre_t334"},
                    "codex": {"status": "skipped", "skip_reason": "absent_pre_t334"},
                    "cursor": {"status": "skipped", "skip_reason": "absent_pre_t334"}
                }"#,
            )
            .expect("sync2");
        let report2 = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report2");
        assert!(
            report2.warnings.iter().any(|w| w == "stale_multi_import"),
            "explicit skip_reason must warn"
        );
    }

    #[test]
    fn capture_coverage__opencode_missing_binary__next_step_env() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        store
            .set_sync_state(
                LAST_MULTI_IMPORT_KEY,
                r#"{
                    "v": 1,
                    "at": "2026-09-01T07:00:22Z",
                    "agy": {"status": "ok", "sessions": 0, "imported_turns": 0, "unbound": 0},
                    "grok": {"status": "ok", "sessions": 0, "imported_turns": 0, "unbound": 0},
                    "opencode": {"status": "ok", "sessions": 0, "imported_turns": 0, "unbound": 0, "skipped_missing_binary": 1},
                    "claude": {"status": "skipped", "skip_reason": "absent_pre_t334"},
                    "codex": {"status": "skipped", "skip_reason": "absent_pre_t334"},
                    "cursor": {"status": "skipped", "skip_reason": "absent_pre_t334"}
                }"#,
            )
            .expect("sync");
        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        let oc = source(&report, "opencode");
        assert_eq!(oc.status, "expected_skip");
        assert!(
            oc.next_step.contains("AI_BRAINS_OPENCODE_BIN"),
            "next_step={}",
            oc.next_step
        );
        assert_eq!(oc.disk_eligible, None);
        assert!(oc.next_step.chars().count() <= 140);
    }

    #[test]
    fn capture_coverage__json__six_sources_sorted() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);

        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        let names: Vec<&str> = report.sources.iter().map(|s| s.source.as_str()).collect();
        assert_eq!(
            names,
            vec!["agy", "grok", "opencode", "claude", "codex", "cursor"]
        );
        assert!(report.multi_import.is_none());
        let oc = source(&report, "opencode");
        assert_eq!(oc.disk_eligible, None);
        assert_eq!(oc.disk_note.as_deref(), Some("requires_opencode_bin"));
        let json = serde_json::to_value(&report).expect("json");
        assert!(json["multi_import"].is_null());
        assert!(json["opencode"].is_null() || json["sources"][2]["disk_eligible"].is_null());
        assert!(json["unbound_folders"].is_array());
        assert!(json["warnings"].is_array());
        assert_eq!(json["scope"], "project");
        assert!(json.get("slug").is_some(), "AC6: slug key present");
        assert!(json["slug"].is_null(), "AC6: no candidates → null");
        assert_eq!(
            json["sources"][0]["disk_eligible"].as_u64(),
            Some(0),
            "T370: this-project AGY is numbered (empty home → 0)"
        );
        assert_eq!(
            json["sources"][4]["disk_eligible"].as_u64(),
            Some(0),
            "T369: this-project Codex is numbered (empty home → 0)"
        );
        assert!(
            json.get("disk_this").is_none() && json.get("disk_machine").is_none(),
            "no disk_this/disk_machine"
        );
    }

    #[test]
    fn capture_coverage__days_2__old_mtime_excluded() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\x");
        let path = cursor_parent_jsonl(home.path(), "c-dev-x");
        write_file(&path, "{}\n");
        set_old_mtime(&path, 10);

        let report_30 = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("30");
        assert!(
            source(&report_30, "cursor").disk_eligible.unwrap_or(0) >= 1,
            "default 30d includes 10-day-old file"
        );

        let report_2 = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 2),
        )
        .expect("2");
        assert_eq!(
            source(&report_2, "cursor").disk_eligible,
            Some(0),
            "days=2 excludes 10-day-old file"
        );
    }

    #[test]
    fn capture_coverage__agy_both_harness_uuids__sum() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        start_harness_session(&store, project_id, AGY_IMPORT_UUID);
        start_harness_session(&store, project_id, AGY_HOOK_UUID);

        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        assert_eq!(source(&report, "agy").vault_sessions, 2);
    }

    #[test]
    fn capture_coverage__project_scope__grok_disk_this_slug_only() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        let this_path = r"C:\dev\this";
        let other_path = r"C:\dev\other";
        add_path_alias(&store, project_id, this_path);
        let this_enc = percent_encode_path_component(this_path);
        let other_enc = percent_encode_path_component(other_path);
        write_file(
            &home
                .path()
                .join(".grok")
                .join("sessions")
                .join(&this_enc)
                .join("sid")
                .join("chat_history.jsonl"),
            "{}\n",
        );
        write_file(
            &home
                .path()
                .join(".grok")
                .join("sessions")
                .join(&other_enc)
                .join("sid")
                .join("chat_history.jsonl"),
            "{}\n",
        );
        let project = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("project");
        assert_eq!(
            source(&project, "grok").disk_eligible,
            Some(1),
            "AC1 project"
        );
        let global = build_report(
            store.connection(),
            &coverage_opts_global(home.path(), project_id, 30),
        )
        .expect("global");
        assert_eq!(source(&global, "grok").disk_eligible, Some(2), "AC1 global");
    }

    #[test]
    fn capture_coverage__project_scope__cursor_disk_this_slug_only() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\x");
        write_file(&cursor_parent_jsonl(home.path(), "c-dev-x"), "{}\n");
        write_file(&cursor_parent_jsonl(home.path(), "c-dev-other"), "{}\n");
        let project = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("project");
        assert_eq!(
            source(&project, "cursor").disk_eligible,
            Some(1),
            "AC2 project"
        );
        let global = build_report(
            store.connection(),
            &coverage_opts_global(home.path(), project_id, 30),
        )
        .expect("global");
        assert_eq!(
            source(&global, "cursor").disk_eligible,
            Some(2),
            "AC2 global"
        );
    }

    #[test]
    fn capture_coverage__cursor_deficit_next__this_project_omits_global_flag() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\x");
        write_file(&cursor_parent_jsonl(home.path(), "c-dev-x"), "{}\n");
        write_file(&cursor_parent_jsonl(home.path(), "c-dev-other"), "{}\n");
        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        let cursor = source(&report, "cursor");
        assert_eq!(cursor.disk_eligible, Some(1));
        assert!(
            cursor.next_step.contains("cursor-import"),
            "next_step={}",
            cursor.next_step
        );
        assert!(
            !cursor.next_step.contains("--global"),
            "next_step={}",
            cursor.next_step
        );
    }

    #[test]
    fn capture_coverage__cursor_deficit_next__global_appends_global_flag() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\x");
        write_file(&cursor_parent_jsonl(home.path(), "c-dev-x"), "{}\n");
        write_file(&cursor_parent_jsonl(home.path(), "c-dev-other"), "{}\n");
        let report = build_report(
            store.connection(),
            &coverage_opts_global(home.path(), project_id, 30),
        )
        .expect("report");
        let cursor = source(&report, "cursor");
        assert_eq!(cursor.status, "deficit");
        assert_eq!(cursor.disk_eligible, Some(2));
        assert!(
            cursor.next_step.contains("cursor-import"),
            "next_step={}",
            cursor.next_step
        );
        assert!(
            cursor.next_step.contains("--global"),
            "next_step={}",
            cursor.next_step
        );
    }

    #[test]
    fn capture_coverage__project_scope__unbound_filtered_to_this_slug() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        for folder in ["c-dev-this", "empty-window", "1786745694653"] {
            fs::create_dir_all(home.path().join(".cursor").join("projects").join(folder))
                .expect("mkdir");
        }
        let mut opts = coverage_opts(home.path(), project_id, 30);
        opts.cwd_override = Some(PathBuf::from(r"C:\dev\this"));
        let report = build_report(store.connection(), &opts).expect("report");
        assert_eq!(
            report.unbound_folders,
            vec!["c-dev-this".to_string()],
            "AC3 unbound={:?}",
            report.unbound_folders
        );
    }

    #[test]
    fn capture_coverage__project_scope__bound_alias__unbound_empty() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\this");
        fs::create_dir_all(
            home.path()
                .join(".cursor")
                .join("projects")
                .join("c-dev-this"),
        )
        .expect("mkdir");
        fs::create_dir_all(
            home.path()
                .join(".cursor")
                .join("projects")
                .join("empty-window"),
        )
        .expect("mkdir");
        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        assert!(
            report.unbound_folders.is_empty(),
            "AC3b unbound={:?}",
            report.unbound_folders
        );
    }

    #[test]
    fn capture_coverage__project_scope__sidechain_this_slug_or_zero() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\x");
        write_file(
            &home
                .path()
                .join(".cursor")
                .join("projects")
                .join("c-dev-x")
                .join("agent-transcripts")
                .join("subagents")
                .join("a.jsonl"),
            "{}\n",
        );
        write_file(
            &home
                .path()
                .join(".cursor")
                .join("projects")
                .join("c-dev-other")
                .join("agent-transcripts")
                .join("subagents")
                .join("b.jsonl"),
            "{}\n",
        );
        let this_enc = percent_encode_path_component(r"C:\dev\x");
        let other_enc = percent_encode_path_component(r"C:\dev\other");
        write_file(
            &home
                .path()
                .join(".grok")
                .join("sessions")
                .join(&this_enc)
                .join("subagent-role")
                .join("sid")
                .join("chat_history.jsonl"),
            "{}\n",
        );
        write_file(
            &home
                .path()
                .join(".grok")
                .join("sessions")
                .join(&other_enc)
                .join("subagent-role")
                .join("sid")
                .join("chat_history.jsonl"),
            "{}\n",
        );
        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        assert_eq!(
            source(&report, "cursor").disk_skipped_sidechain,
            1,
            "AC3c cursor"
        );
        assert_eq!(
            source(&report, "grok").disk_skipped_sidechain,
            1,
            "AC3c grok"
        );
        assert_eq!(source(&report, "agy").disk_skipped_sidechain, 0, "AC3c agy");
        assert_eq!(
            source(&report, "codex").disk_skipped_sidechain,
            0,
            "AC3c codex"
        );
    }

    #[test]
    fn capture_coverage__global__json_stay_green_t337_keys() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        let report = build_report(
            store.connection(),
            &coverage_opts_global(home.path(), project_id, 30),
        )
        .expect("report");
        let json = serde_json::to_value(&report).expect("json");
        for key in [
            "days",
            "sources",
            "unbound_folders",
            "warnings",
            "multi_import",
        ] {
            assert!(json.get(key).is_some(), "AC5 missing {key}");
        }
        assert_eq!(json["sources"].as_array().map(|a| a.len()), Some(6));
        assert!(
            json["sources"][2]["disk_eligible"].is_null(),
            "OpenCode null"
        );
        assert_eq!(json["scope"], "global");
        assert!(json.get("slug").is_none(), "AC5 slug omitted");
        assert!(json.get("disk_this").is_none());
        assert!(json.get("disk_machine").is_none());
        assert!(json["sources"][0]["disk_eligible"].is_number(), "agy Some");
        assert!(
            json["sources"][4]["disk_eligible"].is_number(),
            "codex Some"
        );
    }

    #[test]
    fn capture_coverage__project_json__e1_slug_null_vs_omit() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        let null_slug = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("null");
        let jn = serde_json::to_value(&null_slug).expect("json");
        assert_eq!(jn["scope"], "project");
        assert!(jn.as_object().expect("obj").contains_key("slug"));
        assert!(jn["slug"].is_null());
        add_path_alias(&store, project_id, r"C:\dev\x");
        let with = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("string");
        let js = serde_json::to_value(&with).expect("json2");
        assert!(
            js["slug"].is_string(),
            "AC6 slug string; got {}",
            js["slug"]
        );
        assert_eq!(source(&with, "cursor").disk_eligible, Some(0));
        assert!(js.get("disk_this").is_none());
    }

    #[test]
    fn capture_coverage__project_scope__opencode_disk_null() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        let report = build_report(
            store.connection(),
            &coverage_opts(home.path(), project_id, 30),
        )
        .expect("report");
        assert_eq!(source(&report, "agy").disk_eligible, Some(0));
        assert_eq!(source(&report, "codex").disk_eligible, Some(0));
        assert_eq!(source(&report, "opencode").disk_eligible, None);
        assert_eq!(
            source(&report, "opencode").disk_note.as_deref(),
            Some("requires_opencode_bin")
        );
        let json = serde_json::to_value(&report).expect("json");
        assert!(
            json["sources"][0]
                .as_object()
                .expect("agy")
                .contains_key("disk_eligible")
        );
        assert_eq!(json["sources"][0]["disk_eligible"].as_u64(), Some(0));
    }

    #[test]
    fn capture_coverage__opencode_this_project_disk__counts_list_directory() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        add_path_alias(&store, project_id, r"C:\dev\ai-brains");
        let now_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("epoch")
            .as_millis();
        let list = format!(
            r#"[{{"id":"ses_a","directory":"C:\\dev\\AI-Brains","updated":{now_ms}}},{{"id":"ses_b","directory":"C:\\dev\\other"}}]"#
        );
        let mut opts = coverage_opts(home.path(), project_id, 30);
        opts.opencode_list_json_override = Some(list.clone());
        let report = build_report(store.connection(), &opts).expect("report");
        let oc = source(&report, "opencode");
        assert_eq!(oc.disk_eligible, Some(1), "oc={oc:?}");
        assert_eq!(oc.disk_note, None);
        assert_eq!(source(&report, "agy").disk_eligible, Some(0));

        let mut global = coverage_opts_global(home.path(), project_id, 30);
        global.opencode_list_json_override = Some(list);
        let g = build_report(store.connection(), &global).expect("global");
        let goc = source(&g, "opencode");
        assert_eq!(goc.disk_eligible, None);
        assert_eq!(goc.disk_note.as_deref(), Some("requires_opencode_bin"));
        assert!(!goc.next_step.contains("--global"), "{}", goc.next_step);
    }

    #[test]
    fn capture_coverage__no_alias_cwd_slug__unbound_this_folder() {
        let home = tempfile::tempdir().expect("home");
        let (_vdir, store) = open_store();
        let project_id = ProjectId::new();
        register_project(&store, project_id);
        let folder = cursor_project_slug(r"C:\dev\Orca\OrcaSlicer-ZR");
        write_file(&cursor_parent_jsonl(home.path(), &folder), "{}\n");
        fs::create_dir_all(
            home.path()
                .join(".cursor")
                .join("projects")
                .join("c-dev-other"),
        )
        .expect("mkdir");
        let mut opts = coverage_opts(home.path(), project_id, 30);
        opts.cwd_override = Some(PathBuf::from(r"C:\dev\Orca\OrcaSlicer-ZR"));
        let report = build_report(store.connection(), &opts).expect("report");
        assert_eq!(report.unbound_folders, vec![folder.clone()], "AC8 unbound");
        assert_eq!(source(&report, "cursor").disk_eligible, Some(1));
    }

    #[test]
    fn capture_coverage__human_header__global_unchanged() {
        let global = human_intro(7, "global");
        assert_eq!(global, "Capture coverage (last 7 days)\n");
        assert!(!global.to_lowercase().contains("this project"));
        let project = human_intro(7, "project");
        assert!(project.starts_with("Capture coverage (last 7 days)\n"));
        assert!(project.contains("Scope: this project"));
    }
}
