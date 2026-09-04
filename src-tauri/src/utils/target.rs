//! v0.4：同步目标解析层。
//!
//! 「同步目标」是应用层概念：用户作用域 = agent.skills_dir（现状语义不变）；
//! 项目作用域 = root.join(subdir)，root 必须精确命中 config.project_roots、
//! subdir 必须在**沙箱校验集**（启用派生 ∪ 全部 agent 声明 ∪ 通用 "skills" ∪
//! 遗留清单，见 `utils::config::project_skill_subdir_sandbox`）白名单内。
//! 项目目标**不注册进 agents 体系**（方案 B，见 docs/v0.4 设计文档 §4.2）——
//! 本模块是唯一的定位/守卫入口。

use std::path::{Path, PathBuf};

use crate::errors::VibeError;
use crate::models::sync::{LinkTarget, Scope, SyncTarget};
use crate::utils::config::{
    load_agents, load_config, project_skill_subdir_sandbox, Config,
};
use crate::utils::fs as vibe_fs;
use crate::utils::path::expand_tilde;

/// 配置中的项目根：(配置原样字符串, 展开后绝对路径)。
/// 比对统一走 `normalize_root_str`（trim + `\`→`/`）+ `expand_tilde`。
pub fn configured_project_roots() -> Result<Vec<(String, PathBuf)>, VibeError> {
    Ok(configured_project_roots_from(&load_config()?))
}

/// `configured_project_roots` 的免重复 load_config 变体（调用方已持有 config 时用）。
pub fn configured_project_roots_from(config: &Config) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for raw in &config.project_roots {
        let normalized = normalize_root_str(raw);
        if normalized.is_empty() {
            continue;
        }
        match expand_tilde(&normalized) {
            Ok(expanded) => out.push((normalized, expanded)),
            Err(e) => {
                tracing::warn!("skip project root {:?}: {}", raw, e);
            }
        }
    }
    out
}

/// 项目根字符串归一：trim + 反斜杠转正斜杠（与 `normalize_project_roots` 同规则，
/// 但不做去重——本函数只处理单个值）。
pub fn normalize_root_str(root: &str) -> String {
    root.trim().replace('\\', "/")
}

/// 两个项目根路径是否等价：优先展开字符串比较；两侧都存在时再用 canonicalize
/// 解析符号链接/大小写差异（macOS /tmp → /private/tmp）。
fn root_paths_eq(a: &str, b: &str) -> bool {
    let (na, nb) = (normalize_root_str(a), normalize_root_str(b));
    if na == nb {
        return true;
    }
    let (Ok(ea), Ok(eb)) = (expand_tilde(&na), expand_tilde(&nb)) else {
        return false;
    };
    if ea == eb {
        return true;
    }
    if ea.exists() && eb.exists() {
        return vibe_fs::normalize_path(&ea) == vibe_fs::normalize_path(&eb);
    }
    false
}

/// 项目沙箱核心：root ∈ 配置的 project_roots（normalize+expand 后精确匹配）、
/// subdir ∈ 沙箱校验集（启用派生 ∪ 全部 agent 声明 ∪ 通用 "skills" ∪ 遗留清单——
/// 校验取「宽进」语义，保证存量历史条目（含 `.github/skills`）undo 不破坏）。
/// 返回的 LinkTarget 供所有项目动作复用。
///
/// 注意：不要求 root 当前挂载/存在——历史回放时项目根可能临时不可达；
/// 真正需要目录存在的写入路径各自再检查。
pub fn resolve_project_target(root: &str, subdir: &str) -> Result<LinkTarget, VibeError> {
    let config = load_config()?;
    let sandbox = project_skill_subdir_sandbox(&config);
    if !sandbox.iter().any(|s| s == subdir) {
        return Err(VibeError::Path(format!(
            "非法的项目技能子目录（仅允许 {:?}）：{}",
            sandbox, subdir
        )));
    }
    let roots = configured_project_roots_from(&config);
    let matched = roots
        .iter()
        .find(|(raw, _)| root_paths_eq(raw, root))
        .map(|(raw, expanded)| (raw.clone(), expanded.clone()))
        .ok_or_else(|| {
            VibeError::Path(format!(
                "项目根不在配置的 project_roots 中（或已被移除）：{}",
                normalize_root_str(root)
            ))
        })?;
    let skills_dir = matched.1.join(subdir);
    Ok(LinkTarget {
        skills_dir,
        id: format!("project:{}/{}", matched.0, subdir),
        scope: Scope::Project,
        project_root: Some(matched.0),
        project_subdir: Some(subdir.to_string()),
    })
}

/// 将 SyncTarget（IPC 载体）解析为 LinkTarget。
/// Agent 目标命中失败时报 AgentNotFound（与既有命令一致）；
/// 安装/认领目前只接受项目目标（agent 目标 = 现状走 create_link，不经本通道）。
/// 设计 §4.1 的 API 面保留项：现调用点在 skills.rs 内联分流，本函数供后续统一入口。
#[allow(dead_code)]
pub fn resolve_sync_target(target: &SyncTarget) -> Result<LinkTarget, VibeError> {
    match target {
        SyncTarget::Project { root, subdir } => resolve_project_target(root, subdir),
        SyncTarget::Agent { agent_id } => {
            let agents = load_agents()?;
            let agent = agents
                .iter()
                .find(|a| a.id == *agent_id)
                .ok_or_else(|| VibeError::AgentNotFound {
                    agent_id: agent_id.clone(),
                })?;
            Ok(LinkTarget::from_agent(agent))
        }
    }
}

/// 项目路径守卫：目标路径必须位于项目根内（含根本身）。
/// 用于 undo 回放对 source_path 的绝对路径放行判定（评审 P1-3）。
pub fn is_within_any_configured_project(path: &Path) -> bool {
    let Ok(roots) = configured_project_roots() else {
        return false;
    };
    let Ok(expanded) = expand_tilde(&path.to_string_lossy()) else {
        return false;
    };
    let canonical = canonical_best_effort(&expanded);
    roots
        .iter()
        .any(|(_, root)| canonical.starts_with(canonical_best_effort(root)))
}

/// 尽力 canonical 化路径：对**存在的**最深祖先做 canonicalize，再拼回缺失尾段。
/// macOS 临时目录 `/var → /private/var` 这类符号链接别名，只有两侧都落到同一物理
/// 形态才能可靠做前缀比较——项目根存在、但技能目录已被 trash 走的撤销回放是常态，
/// `fs::canonicalize` 对不存在路径整体失败会误判「越界」。
fn canonical_best_effort(path: &Path) -> PathBuf {
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(&cur) {
            let mut out = canonical;
            for s in suffix.iter().rev() {
                out.push(s);
            }
            return out;
        }
        match (cur.file_name(), cur.parent()) {
            (Some(name), Some(parent)) if !parent.as_os_str().is_empty() => {
                suffix.push(name.to_os_string());
                cur = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// 遗留 `project:{root}` 形态（来自扫描侧 from / 手改历史）反解：root = 前缀后的 remainder。
pub fn parse_legacy_project_agent_id(agent_id: &str) -> Option<String> {
    agent_id.strip_prefix("project:").map(|rest| rest.to_string())
}

/// 遗留 `project:{root}` 目标：root 同样必须命中配置；subdir 无法从 from 载体得知
/// （from 不含 subdir），按「source_path 相对根的父目录」或「唯一致命探测」解析。
/// 探测用沙箱校验集（含遗留 `.github/skills`）——扫描已不产遗留目录，但历史手工项
/// 与存量条目必须仍可定位（数据安全）。
pub fn resolve_legacy_project_target(root: &str, skill_id: &str) -> Result<LinkTarget, VibeError> {
    let config = load_config()?;
    let roots = configured_project_roots_from(&config);
    let expanded = roots
        .iter()
        .find(|(raw, _)| root_paths_eq(raw, root))
        .map(|(_, e)| e.clone())
        .ok_or_else(|| {
            VibeError::Path(format!(
                "项目根不在配置的 project_roots 中（或已被移除）：{}",
                normalize_root_str(root)
            ))
        })?;
    let mut found: Option<String> = None;
    for relative in project_skill_subdir_sandbox(&config) {
        let candidate = expanded.join(&relative).join(skill_id);
        if candidate.exists() || vibe_fs::is_link(&candidate) {
            found = Some(relative);
            break;
        }
    }
    let subdir = found.ok_or_else(|| VibeError::SkillNotFound {
        skill_id: skill_id.to_string(),
    })?;
    Ok(LinkTarget {
        skills_dir: expanded.join(&subdir),
        id: format!("project:{}/{}", normalize_root_str(root), subdir),
        scope: Scope::Project,
        project_root: Some(normalize_root_str(root)),
        project_subdir: Some(subdir),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{make_skill, Sandbox};
    use std::path::Path;

    fn unique_tmp(label: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "qs-vibe-target-{}-{}-{}",
            label,
            std::process::id(),
            stamp
        ))
    }

    #[test]
    fn normalize_root_str_trims_and_slashes() {
        assert_eq!(
            normalize_root_str("  F:\\workspace\\demo\\repo "),
            "F:/workspace/demo/repo"
        );
    }

    #[test]
    fn root_paths_eq_matches_slash_variants() {
        assert!(root_paths_eq("F:/a/b", "F:\\a\\b"));
        assert!(!root_paths_eq("F:/a/b", "F:/a/c"));
    }

    #[test]
    fn resolve_project_target_requires_configured_root() {
        let project = unique_tmp("root");
        let _sandbox = Sandbox::new(&[project.as_path()]);
        let raw = project.to_string_lossy().to_string();

        let ok = resolve_project_target(&raw, ".claude/skills");
        assert!(ok.is_ok(), "{:?}", ok.err());
        assert_eq!(
            ok.unwrap().skills_dir,
            project.join(".claude/skills")
        );

        let unconfigured = unique_tmp("unconfigured");
        let raw2 = unconfigured.to_string_lossy().to_string();
        let err = resolve_project_target(&raw2, ".claude/skills").unwrap_err();
        assert!(err.to_string().contains("project_roots"));

        let bad_subdir = resolve_project_target(&raw, "evil/../../x");
        assert!(bad_subdir.is_err());
    }

    #[test]
    fn legacy_project_agent_id_roundtrip() {
        let project = unique_tmp("legacy");
        let sandbox = Sandbox::new(&[project.as_path()]);
        let raw = project.to_string_lossy().replace('\\', "/");
        make_skill(&project.join(".agents/skills"), "demo-skill", "x");

        let parsed = parse_legacy_project_agent_id(&format!("project:{}", raw));
        assert_eq!(parsed.as_deref(), Some(raw.as_str()));

        let target = resolve_legacy_project_target(&raw, "demo-skill").unwrap();
        assert!(target.is_project());
        assert_eq!(
            target.skills_dir,
            sandbox.project_skill_dir(".agents/skills")
        );
    }

    #[test]
    fn is_within_any_configured_project_bounds_paths() {
        let project = unique_tmp("within");
        let _sandbox = Sandbox::new(&[project.as_path()]);
        let inside = project.join(".claude/skills/some-skill");
        assert!(is_within_any_configured_project(Path::new(&inside)));
        assert!(!is_within_any_configured_project(Path::new("/etc")));
    }
}
