use std::fs;

use serde::{Deserialize, Serialize};

use crate::errors::VibeError;
use crate::models::agent::Agent;
use crate::utils::builtin_agents::default_agents;
use crate::utils::path::{display_path, expand_tilde, vibe_skills_dir};

const CONFIG_FILE: &str = ".vibe-config.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub version: u32,
    #[serde(default = "default_sync_mode")]
    pub sync_mode_default: String,
    #[serde(default = "default_agents")]
    pub agents: Vec<AgentConfig>,
    #[serde(default)]
    pub project_roots: Vec<String>,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub history: HistoryConfig,
    /// v0.4 D1：库→项目分发的默认模式（"copy" | "symlink"）。项目目录通常进 git，
    /// 复制副本才可移植；symlink 为高级选项（对话框可单次覆盖）。
    #[serde(default = "default_project_deploy_mode")]
    pub project_deploy_mode_default: String,
    /// v0.4 §7.6：每项目默认分发子目录（root → subdir）。
    /// 分发时解析顺序：同名技能已存在的子目录 > 项目唯一已存在技能子目录 > 本映射。
    #[serde(default)]
    pub project_subdir_defaults: std::collections::HashMap<String, String>,
    /// 自定义 vibe-skills 目录路径（None 表示使用默认 ~/.vibe-skills/）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vibe_skills_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiConfig {
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_locale")]
    pub locale: String,
    /// 关闭按钮行为：minimize_to_tray 或 close
    #[serde(default = "default_close_behavior")]
    pub close_behavior: String,
    /// 启动时后台静默检查技能更新（默认开启）
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: default_theme(),
            locale: default_locale(),
            close_behavior: default_close_behavior(),
            auto_check_updates: default_true(),
        }
    }
}

fn default_close_behavior() -> String {
    "ask".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryConfig {
    #[serde(default = "default_max_entries")]
    pub max_entries: u32,
    #[serde(default = "default_snapshot_max_size_mb")]
    pub snapshot_max_size_mb: u64,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            max_entries: default_max_entries(),
            snapshot_max_size_mb: default_snapshot_max_size_mb(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    pub id: String,
    pub name: String,
    pub skills_dir: String,
    #[serde(default = "default_agent_kind")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detect_dir: Option<String>,
    #[serde(default)]
    pub additional_scan_dirs: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_detected: bool,
    /// v0.4 重构：该 agent 在项目根下的技能子目录约定（如 `.claude/skills`）。
    /// 项目技能子目录集合由启用 agent 的本字段派生（见 `enabled_project_skill_subdirs`），
    /// 不再硬编码；`None` = 无公开/明确的项目级目录约定。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_subdir: Option<String>,
}

fn default_sync_mode() -> String {
    "symlink".to_string()
}

fn default_project_deploy_mode() -> String {
    "copy".to_string()
}

fn default_theme() -> String {
    "system".to_string()
}

fn default_locale() -> String {
    "zh".to_string()
}

fn default_max_entries() -> u32 {
    50
}

fn default_snapshot_max_size_mb() -> u64 {
    100
}

fn default_true() -> bool {
    true
}

fn default_agent_kind() -> String {
    "agent".to_string()
}

fn default_project_roots() -> Vec<String> {
    Vec::new()
}

pub fn normalize_project_roots(roots: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut normalized = Vec::new();

    for root in roots {
        let trimmed = root.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value = trimmed.replace('\\', "/");
        if seen.insert(value.clone()) {
            normalized.push(value);
        }
    }

    normalized
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRootSuggestion {
    pub path: String,
    pub is_current: bool,
    pub matched_dirs: Vec<String>,
}

// ── v0.4 重构：项目技能子目录「两套集合」（集中于此，path.rs 只留常量） ──────
//
// 集合①（启用派生集）：所有 enabled=true 且 project_subdir=Some(s) 的 agent 的 s
//   （按 agents 顺序去重）+ 通用 "skills"。供目标枚举 / 扫描 / 命令安装落位 /
//   suggest matched_dirs / 分发目标——「装了哪个 agent 就适配哪个目录」。
// 集合②（沙箱校验集）：集合① ∪ 全部 agent（不论 enabled）声明的 project_subdir
//   ∪ 通用 "skills" ∪ LEGACY_PROJECT_SKILL_SUBDIRS。供 resolve_project_target
//   白名单、set_project_subdir_default 校验、undo 回放越界判定、
//   derive_project_target_fields 命中判定——遗留 `.github/skills` 历史条目
//   必须继续放行，否则存量 undo 会坏（数据安全）。

/// 规范化 agent 声明的项目技能子目录：trim + 反斜杠转正斜杠；空白值视为无。
fn normalize_project_subdir(raw: &str) -> Option<String> {
    let trimmed = raw.trim().replace('\\', "/");
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// 去重追加（保持首次出现顺序）。
fn push_unique(out: &mut Vec<String>, value: &str) {
    if !out.iter().any(|s| s == value) {
        out.push(value.to_string());
    }
}

/// 集合①：启用派生集（enabled agent 的 project_subdir + 通用 "skills"）。
pub fn enabled_project_skill_subdirs(config: &Config) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for agent in &config.agents {
        if !agent.enabled {
            continue;
        }
        if let Some(sub) = agent.project_subdir.as_deref().and_then(normalize_project_subdir) {
            push_unique(&mut out, &sub);
        }
    }
    push_unique(&mut out, crate::utils::path::GENERIC_PROJECT_SKILL_SUBDIR);
    out
}

/// 集合②：沙箱校验集（集合① ∪ 全部 agent 声明 ∪ 通用 ∪ 遗留清单）。
/// 校验语义是「宽进」：宁可放行历史/禁用 agent 的目录，也不破坏存量 undo。
pub fn project_skill_subdir_sandbox(config: &Config) -> Vec<String> {
    let mut out = enabled_project_skill_subdirs(config);
    for agent in &config.agents {
        if let Some(sub) = agent.project_subdir.as_deref().and_then(normalize_project_subdir) {
            push_unique(&mut out, &sub);
        }
    }
    for legacy in crate::utils::path::LEGACY_PROJECT_SKILL_SUBDIRS {
        push_unique(&mut out, legacy);
    }
    out
}

fn normalize_agent_kind(id: &str, kind: &str) -> String {
    if id == "agents-shared" || id == "agents-common" {
        "common".to_string()
    } else if kind.trim().is_empty() {
        default_agent_kind()
    } else {
        kind.to_string()
    }
}


/// 读取配置文件，不存在则返回默认配置；损坏时回退默认而非中断（P5）。
/// 已有配置会补齐缺失的内置 agent（仅 auto_detected 项，不覆盖用户自定义）。
pub fn load_config() -> Result<Config, VibeError> {
    let config_path = vibe_skills_dir()?.join(CONFIG_FILE);

    if !config_path.exists() {
        let config = default_config();
        save_config(&config)?;
        return Ok(config);
    }

    let content = match fs::read_to_string(&config_path) {
        Ok(c) => c,
        Err(e) => return Err(VibeError::Config(e.to_string())),
    };

    let mut config = match serde_json::from_str::<Config>(&content) {
        Ok(config) => config,
        Err(e) => {
            tracing::warn!("Config corrupt, falling back to default: {}", e);
            let backup_path = config_path.with_extension("json.bak");
            let _ = fs::copy(&config_path, &backup_path);
            let config = default_config();
            let _ = save_config(&config);
            return Ok(config);
        }
    };

    ensure_builtin_agents(&mut config)?;
    Ok(config)
}

/// 同步内置 agent：补齐缺失的新内置，并移除已下架的内置（auto_detected 项）。
fn ensure_builtin_agents(config: &mut Config) -> Result<(), VibeError> {
    let builtin = default_agents();
    let builtin_ids: std::collections::HashSet<&str> =
        builtin.iter().map(|agent| agent.id.as_str()).collect();
    let mut changed = false;

    let before = config.agents.len();
    config.agents.retain(|agent| {
        !(agent.auto_detected && !builtin_ids.contains(agent.id.as_str()))
    });
    if config.agents.len() != before {
        changed = true;
    }

    let existing: std::collections::HashSet<&str> =
        config.agents.iter().map(|agent| agent.id.as_str()).collect();
    let missing: Vec<AgentConfig> = builtin
        .into_iter()
        .filter(|agent| agent.auto_detected && !existing.contains(agent.id.as_str()))
        .collect();
    if !missing.is_empty() {
        tracing::info!(
            "Adding missing built-in agents: {:?}",
            missing.iter().map(|a| &a.id).collect::<Vec<_>>()
        );
        config.agents.extend(missing);
        changed = true;
    }

    if changed {
        save_config(config)
    } else {
        Ok(())
    }
}

/// 默认配置（集中构造，供 load/save 共用）
pub fn default_config() -> Config {
    Config {
        version: 1,
        sync_mode_default: default_sync_mode(),
        agents: default_agents(),
        project_roots: default_project_roots(),
        ui: UiConfig::default(),
        history: HistoryConfig::default(),
        project_deploy_mode_default: default_project_deploy_mode(),
        project_subdir_defaults: std::collections::HashMap::new(),
        vibe_skills_path: None,
    }
}

/// 保存配置文件（P5：临时文件 + 原子 rename，避免中途写入损坏；M2：唯一 tmp 名）
pub fn save_config(config: &Config) -> Result<(), VibeError> {
    let dir = vibe_skills_dir()?;
    if !dir.exists() {
        fs::create_dir_all(&dir)?;
    }

    let config_path = dir.join(CONFIG_FILE);
    let content =
        serde_json::to_string_pretty(config).map_err(|e| VibeError::Config(e.to_string()))?;

    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{}.{}.{}.tmp", CONFIG_FILE, std::process::id(), seq));
    fs::write(&tmp, &content)?;
    fs::rename(&tmp, &config_path)?;
    Ok(())
}

/// 从配置构建 Agent 列表（检测是否已安装）
pub fn build_agents_from_config(config: &Config) -> Result<Vec<Agent>, VibeError> {
    let mut agents = Vec::new();

    for ac in &config.agents {
        let skills_dir = expand_tilde(&ac.skills_dir)?;
        let detected = skills_dir.exists();
        let detect_dir = ac.detect_dir.as_ref().and_then(|dir| expand_tilde(dir).ok());
        let additional_scan_dirs = ac
            .additional_scan_dirs
            .iter()
            .filter_map(|dir| expand_tilde(dir).ok())
            .filter(|dir| dir.exists() && dir.is_dir())
            .map(|dir| dir.to_string_lossy().to_string())
            .collect();
        let tool_detected = detect_dir
            .as_ref()
            .map(|dir| dir.exists())
            .unwrap_or(detected);

        let linked_skills = if detected {
            scan_linked_skills(&skills_dir)
        } else {
            Vec::new()
        };

        agents.push(Agent {
            id: ac.id.clone(),
            name: ac.name.clone(),
            skills_dir: display_path(&skills_dir),
            kind: normalize_agent_kind(&ac.id, &ac.kind),
            detect_dir: detect_dir.map(|dir| display_path(&dir)),
            additional_scan_dirs,
            tool_detected,
            detected,
            enabled: ac.enabled,
            auto_detected: ac.auto_detected,
            linked_skills,
        });
    }

    Ok(agents)
}

pub fn project_skill_roots(config: &Config) -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    for root in &config.project_roots {
        if let Ok(expanded) = expand_tilde(root) {
            if expanded.exists() && expanded.is_dir() {
                roots.push(expanded);
            }
        }
    }

    roots
}

pub fn suggest_project_roots() -> Vec<ProjectRootSuggestion> {
    let cwd = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(_) => return Vec::new(),
    };

    // v0.4 重构：matched_dirs 探测改用「启用派生集」（装了哪个 agent 适配哪个目录），
    // 不再主动暴露 `.github/skills` 等遗留/禁用 agent 目录。
    let config = load_config().unwrap_or_else(|_| default_config());
    let subdirs = enabled_project_skill_subdirs(&config);

    let mut suggestions = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut current = Some(cwd.as_path());

    while let Some(dir) = current {
        let normalized = dir.to_string_lossy().replace('\\', "/");
        if !seen.insert(normalized.clone()) {
            break;
        }

        let mut matched_dirs = Vec::new();
        for relative in &subdirs {
            if dir.join(relative).is_dir() {
                matched_dirs.push(relative.clone());
            }
        }

        let has_git = dir.join(".git").exists();
        if dir == cwd.as_path() || has_git || !matched_dirs.is_empty() {
            suggestions.push(ProjectRootSuggestion {
                path: normalized,
                is_current: dir == cwd.as_path(),
                matched_dirs,
            });
        }

        current = dir.parent();
    }

    suggestions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_project_roots_trims_and_deduplicates() {
        let roots = normalize_project_roots(vec![
            "  F:\\workspace\\demo\\repo  ".to_string(),
            "F:/workspace/demo/repo".to_string(),
            "".to_string(),
            "D:\\workspace\\other".to_string(),
        ]);

        assert_eq!(roots, vec![
            "F:/workspace/demo/repo".to_string(),
            "D:/workspace/other".to_string(),
        ]);
    }

    fn agent(id: &str, enabled: bool, subdir: Option<&str>) -> AgentConfig {
        AgentConfig {
            id: id.to_string(),
            name: id.to_string(),
            skills_dir: format!("~/.{}/skills", id),
            kind: "agent".to_string(),
            detect_dir: None,
            additional_scan_dirs: Vec::new(),
            enabled,
            auto_detected: false,
            project_subdir: subdir.map(|s| s.to_string()),
        }
    }

    fn config_with(agents: Vec<AgentConfig>) -> Config {
        let mut config = default_config();
        config.agents = agents;
        config
    }

    #[test]
    fn enabled_set_follows_agent_order_dedups_and_appends_generic() {
        // claude 声明两次（重复去重）；hermes 无约定；尾部无 "skills" 时追加
        let config = config_with(vec![
            agent("claude-code", true, Some(".claude/skills")),
            agent("codex", true, Some(".claude/skills")), // 与他 agent 同目录 → 去重
            agent("hermes", true, None),
            agent("cursor", true, Some(".cursor/skills")),
        ]);
        assert_eq!(
            enabled_project_skill_subdirs(&config),
            vec![".claude/skills", ".cursor/skills", "skills"]
        );
    }

    #[test]
    fn disabled_agent_drops_from_enabled_set_but_stays_in_sandbox() {
        let config = config_with(vec![
            agent("claude-code", true, Some(".claude/skills")),
            agent("gemini-cli", false, Some(".gemini/skills")),
        ]);
        let enabled = enabled_project_skill_subdirs(&config);
        assert!(!enabled.iter().any(|s| s == ".gemini/skills"));
        let sandbox = project_skill_subdir_sandbox(&config);
        assert!(
            sandbox.iter().any(|s| s == ".gemini/skills"),
            "禁用 agent 的声明目录必须仍在沙箱集：{:?}",
            sandbox
        );
    }

    #[test]
    fn github_legacy_only_in_sandbox_not_enabled() {
        // 内置清单已无 Copilot agent：.github/skills 不得出现在启用派生集，
        // 但必须在沙箱集（存量历史条目 undo 不破坏）。
        let config = default_config();
        let enabled = enabled_project_skill_subdirs(&config);
        assert!(
            !enabled.iter().any(|s| s == ".github/skills"),
            "enabled 集混入遗留目录：{:?}",
            enabled
        );
        let sandbox = project_skill_subdir_sandbox(&config);
        assert!(sandbox.iter().any(|s| s == ".github/skills"));
    }

    #[test]
    fn sandbox_contains_all_enabled_and_generic() {
        let config = default_config();
        let enabled = enabled_project_skill_subdirs(&config);
        let sandbox = project_skill_subdir_sandbox(&config);
        for sub in &enabled {
            assert!(sandbox.iter().any(|s| s == sub), "沙箱集缺 {}", sub);
        }
        assert!(sandbox
            .iter()
            .any(|s| s == crate::utils::path::GENERIC_PROJECT_SKILL_SUBDIR));
        // 集合是 Vec<String>：不允许出现重复项
        let mut dedup = sandbox.clone();
        dedup.sort();
        let before = dedup.len();
        dedup.dedup();
        assert_eq!(before, dedup.len(), "沙箱集含重复项：{:?}", sandbox);
    }
}

/// 扫描 agent skills 目录中的 symlink，返回关联的 skill id 列表（P2 亦供 skills 命令统一调用）
pub fn scan_linked_skills(skills_dir: &std::path::Path) -> Vec<String> {
    use crate::utils::fs as vibe_fs;
    use crate::utils::path::vibe_skills_dir;

    let mut linked = Vec::new();
    let vibe_dir = match vibe_skills_dir() {
        Ok(d) => d,
        Err(_) => return linked,
    };

    if !skills_dir.exists() {
        return linked;
    }

    if let Ok(entries) = fs::read_dir(skills_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if vibe_fs::is_link(&path) {
                if let Ok(target) = vibe_fs::read_link_target(&path) {
                    if let Ok(stripped) = target.strip_prefix(&vibe_dir) {
                        if let Some(skill_id) = stripped.file_name() {
                            linked.push(skill_id.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
    }

    linked
}

// ── P5：agent 列表缓存 ───────────────────────────────────────────────────
// 避免每次命令重复解析配置并 `exists()` 探测各 agent 目录。仅在 agent 配置变更或
// 链接状态变更后失效（invalidate_agents_cache）。
struct AgentsCache {
    dir: std::path::PathBuf,
    agents: Vec<crate::models::agent::Agent>,
}

static AGENTS_CACHE: std::sync::OnceLock<std::sync::Mutex<Option<AgentsCache>>> =
    std::sync::OnceLock::new();

fn cache_cell() -> &'static std::sync::Mutex<Option<AgentsCache>> {
    AGENTS_CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

/// L1：锁中毒时恢复内层数据继续运行——
/// 一个持锁线程 panic 不应让后续所有命令级联 panic
fn lock_cache() -> std::sync::MutexGuard<'static, Option<AgentsCache>> {
    cache_cell().lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 使 agent 缓存失效（add/update/remove agent、set_vibe_skills_path、所有链接变更后调用）
pub fn invalidate_agents_cache() {
    *lock_cache() = None;
}

/// 读取 agent 列表；命中缓存且 vibe 目录未变时直接返回（P5）
pub fn load_agents() -> Result<Vec<crate::models::agent::Agent>, VibeError> {
    let dir = vibe_skills_dir()?;
    {
        let guard = lock_cache();
        if let Some(c) = guard.as_ref() {
            if c.dir == dir {
                return Ok(c.agents.clone());
            }
        }
    }
    let config = load_config()?;
    let agents = build_agents_from_config(&config)?;
    *lock_cache() = Some(AgentsCache { dir, agents: agents.clone() });
    Ok(agents)
}
