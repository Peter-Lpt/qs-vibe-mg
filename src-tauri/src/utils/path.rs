use std::path::{Path, PathBuf};

use crate::errors::VibeError;

/// v0.4（M1 单测需求/评审遗漏-6）：vibe 目录测试注入点。
/// 环境变量 `QS_VIBE_SKILLS_DIR` 非空时覆盖 vibe 根（配置/历史/trash 全部随迁）。
/// 正常运行不设此变量；单测借此把 config/trash/历史根指向沙箱目录，
/// 不再锚定真实 `~/.vibe-skills`。
pub const VIBE_DIR_ENV: &str = "QS_VIBE_SKILLS_DIR";

/// 获取 vibe-skills 目录路径（可配置）
pub fn vibe_skills_dir() -> Result<PathBuf, VibeError> {
    if let Some(value) = std::env::var_os(VIBE_DIR_ENV) {
        let raw = value.to_string_lossy().trim().to_string();
        if !raw.is_empty() {
            return expand_tilde(&raw);
        }
    }

    let default_dir = default_vibe_skills_dir()?;
    let config_path = default_dir.join(".vibe-config.json");

    if let Some(path) = read_vibe_skills_path_from_config(&config_path)? {
        let expanded = expand_tilde(&path)?;
        if expanded.exists() {
            return Ok(expanded);
        }
    }

    Ok(default_dir)
}

/// 从配置文件读取 vibe_skills_path 字段
fn read_vibe_skills_path_from_config(config_path: &std::path::Path) -> Result<Option<String>, VibeError> {
    if !config_path.exists() {
        return Ok(None);
    }

    let content = std::fs::read_to_string(config_path)?;
    let config: serde_json::Value =
        serde_json::from_str(&content).map_err(|e| VibeError::Config(e.to_string()))?;

    Ok(config
        .get("vibe_skills_path")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string()))
}

/// 默认的 vibe-skills 目录路径（~/.vibe-skills/）
fn default_vibe_skills_dir() -> Result<PathBuf, VibeError> {
    let home = dirs::home_dir()
        .ok_or_else(|| VibeError::Path("Cannot determine home directory".to_string()))?;
    Ok(home.join(".vibe-skills"))
}

/// 将路径中的反斜杠替换为正斜杠，用于 UI 显示
pub fn display_path(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// 展开 ~ 为用户主目录
pub fn expand_tilde(path: &str) -> Result<PathBuf, VibeError> {
    if path.starts_with("~/") || path.starts_with("~\\") {
        let home = dirs::home_dir()
            .ok_or_else(|| VibeError::Path("Cannot determine home directory".to_string()))?;
        Ok(home.join(&path[2..]))
    } else {
        Ok(PathBuf::from(path))
    }
}

/// vibe 库内的保留名：任何 skill 目录不得占用（与库级状态文件/目录冲突）
pub const RESERVED_SKILL_NAMES: &[&str] = &[
    ".trash",
    ".sources",
    ".vibe-config.json",
    ".vibe-history.json",
    ".vibe-update-checks.json",
    ".vibe-hash-cache.json",
    ".vibe-origin",
];

/// v0.4 重构：项目技能子目录从 agent 配置（`AgentConfig::project_subdir`）派生，
/// 不再硬编码清单。裸根 `skills/` 为「通用位置」，始终参与派生集与沙箱集。
pub const GENERIC_PROJECT_SKILL_SUBDIR: &str = "skills";

/// 旧版硬编码清单（F21 时代的 PROJECT_SKILL_SUBDIRS）。
/// **不再主动扫描、不再暴露为分发目标**——仅为沙箱校验白名单的兼容兜底：
/// 存量历史条目（尤其 `.github/skills`，Copilot 约定但已无内置 agent）的
/// undo 回放、`project_subdir_defaults` 旧值校验必须继续放行，否则数据安全受损。
/// 派生集合函数见 `crate::utils::config::{enabled_project_skill_subdirs, project_skill_subdir_sandbox}`。
pub const LEGACY_PROJECT_SKILL_SUBDIRS: &[&str] = &[
    ".claude/skills",
    ".agents/skills",
    ".codex/skills",
    ".github/skills",
    "skills",
];

/// 校验 skill_id 必须是纯目录名段：拒绝空、`..`、路径分隔符、绝对路径前缀，
/// 并拒绝保留名。所有以 `skill_id` 拼接文件系统路径的命令入口都必须先经过此校验，
/// 否则 `Path::join` 语义下（绝对路径整体替换基路径）可造成目录穿越。
pub fn validate_skill_id(skill_id: &str) -> Result<(), VibeError> {
    let is_plain_name = !skill_id.is_empty()
        && !skill_id.contains("..")
        && !skill_id.contains('/')
        && !skill_id.contains('\\')
        && !skill_id.contains(':')
        && Path::new(skill_id).file_name().map(|n| n.to_string_lossy().to_string()).as_deref() == Some(skill_id);
    if !is_plain_name {
        return Err(VibeError::Path(format!(
            "非法的 skill 标识（仅接受纯目录名）：{}",
            skill_id
        )));
    }
    if RESERVED_SKILL_NAMES.contains(&skill_id)
        || skill_id.starts_with(".vibe-")
        || skill_id.starts_with('.')
    {
        return Err(VibeError::Path(format!(
            "skill 名称不允许使用保留前缀/保留名：{}",
            skill_id
        )));
    }
    Ok(())
}

/// 校验相对路径段（用于镜像同步等接受子路径的场景）：拒绝 `..` 与绝对路径。
pub fn validate_relative_segment(what: &str, segment: &str) -> Result<(), VibeError> {
    let path = std::path::Path::new(segment);
    let has_parent = path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir));
    if has_parent || path.is_absolute() {
        return Err(VibeError::Path(format!(
            "{} 不允许包含 '..' 父目录组件或绝对路径: {}",
            what, segment
        )));
    }
    Ok(())
}

/// 校验 git clone URL：
/// - 拒绝以 `-` 开头（会被 git 当作命令行选项注入）
/// - 仅放行安全 scheme：https://、ssh://、git@user:host 形式，以及 http://（内网常见）
/// - 显式拒绝 git 传输器语法 ext:: / file:: / fd:: 等（ext:: 可执行任意 shell 命令）
pub fn validate_git_url(url: &str) -> Result<(), VibeError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(VibeError::Path("Git URL 不能为空".to_string()));
    }
    if trimmed.starts_with('-') {
        return Err(VibeError::Path(format!(
            "Git URL 不允许以 '-' 开头：{}",
            url
        )));
    }
    for transport in ["ext::", "file::", "fd::", "git::"] {
        if trimmed.starts_with(transport) {
            return Err(VibeError::Path(format!(
                "不接受 git 传输器 URL（{}）：{}",
                transport, url
            )));
        }
    }
    let allowed = trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("ssh://")
        || trimmed.starts_with("git@");
    if !allowed {
        // 允许本地绝对/相对路径 clone（folder 来源之外的合法用法），但必须不是传输器语法
        let looks_like_path = trimmed.starts_with('/')
            || trimmed.starts_with("./")
            || trimmed.starts_with("../");
        if !looks_like_path && trimmed.contains("://") {
            return Err(VibeError::Path(format!(
                "不支持的 Git URL 协议（仅允许 https/http/ssh）：{}",
                url
            )));
        }
        if !looks_like_path && !trimmed.contains('@') && !trimmed.contains('/') {
            return Err(VibeError::Path(format!(
                "无法识别的 Git URL 格式：{}",
                url
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_expand_tilde() {
        let result = expand_tilde("~/test").unwrap();
        assert!(result.to_string_lossy().contains("test"));
        assert!(!result.to_string_lossy().starts_with("~"));
    }

    #[test]
    fn test_expand_no_tilde() {
        let result = expand_tilde("/absolute/path").unwrap();
        assert_eq!(result.to_string_lossy(), "/absolute/path");
    }

    #[test]
    fn test_validate_skill_id_accepts_plain() {
        assert!(validate_skill_id("my-skill").is_ok());
        assert!(validate_skill_id("skill_1.2").is_ok());
    }

    #[test]
    fn test_validate_skill_id_rejects_traversal() {
        assert!(validate_skill_id("").is_err());
        assert!(validate_skill_id("..").is_err());
        assert!(validate_skill_id("../../Evil").is_err());
        assert!(validate_skill_id("a/b").is_err());
        assert!(validate_skill_id("a\\b").is_err());
        assert!(validate_skill_id("C:\\Temp").is_err());
        assert!(validate_skill_id(".trash").is_err());
        assert!(validate_skill_id(".vibe-origin").is_err());
    }

    #[test]
    fn test_validate_git_url() {
        assert!(validate_git_url("https://github.com/a/b.git").is_ok());
        assert!(validate_git_url("git@github.com:a/b.git").is_ok());
        assert!(validate_git_url("ssh://git@host/x.git").is_ok());
        assert!(validate_git_url("-oProxyCommand=evil").is_err());
        assert!(validate_git_url("ext::sh -c calc").is_err());
        assert!(validate_git_url("fd::/dev/stdin").is_err());
        assert!(validate_git_url("").is_err());
    }
}
