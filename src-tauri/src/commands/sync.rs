use std::fs;
use std::path::{Path, PathBuf};

use tracing::warn;

use crate::errors::VibeError;
use crate::models::history::HistoryAction;
use crate::models::skill::Skill;
use crate::models::sync::{LinkTarget, SyncResult};
use crate::utils::config::{invalidate_agents_cache, load_agents};
use crate::utils::fs::{self as vibe_fs, LinkCreationReport, copy_skill_dir_all};
use crate::utils::hash::dir_hash;
use crate::utils::history::{record_action, record_action_with_skills, record_action_with_source};
use crate::utils::path::vibe_skills_dir;

/// M1：校验相对路径段不含 `..` 父目录组件或绝对路径，防止路径穿越到目标目录外
fn validate_relative_segment(segment: &str, what: &str) -> Result<(), VibeError> {
    let path = Path::new(segment);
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

/// 仅创建符号链接（链接方向：vibe-lib → 目标技能目录），不记录历史。
/// v0.4：`&Agent` 收敛为 `&LinkTarget`——项目作用域禁用 junction 回退（D1/评审 P1-4）。
fn link_skill(skill_id: &str, target: &LinkTarget) -> Result<LinkCreationReport, VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    let skill_path = vibe_dir.join(skill_id);
    if !skill_path.exists() {
        return Err(VibeError::SkillNotFound {
            skill_id: skill_id.to_string(),
        });
    }
    let link_path = target.skills_dir.join(skill_id);
    let report = if target.is_project() {
        vibe_fs::create_symlink_no_junction(&skill_path, &link_path)?
    } else {
        vibe_fs::create_symlink_with_report(&skill_path, &link_path)?
    };
    invalidate_agents_cache();
    Ok(report)
}

fn action_report(mode: &str) -> LinkCreationReport {
    LinkCreationReport {
        mode: mode.to_string(),
        warning: None,
    }
}

fn format_link_report(report: &LinkCreationReport) -> String {
    match &report.warning {
        Some(warning) => format!("{}: {}", report.mode, warning),
        None => report.mode.clone(),
    }
}

fn push_link_warning(result: &mut SyncResult, context: &str, report: &LinkCreationReport) {
    if let Some(warning) = &report.warning {
        result.warnings.push(format!("{}: {}", context, warning));
    }
}

/// 仅移除符号链接（链接方向：vibe-lib → 目标技能目录），不记录历史
fn unlink_skill(skill_id: &str, target: &LinkTarget, source_path: Option<&str>) -> Result<(), VibeError> {
    let link_path = resolve_target_skill_path(target, skill_id, source_path, false)?;
    if !vibe_fs::is_link(&link_path) {
        return Err(VibeError::LinkNotFound {
            skill_id: skill_id.to_string(),
            agent_id: target.id.clone(),
        });
    }
    vibe_fs::remove_symlink(&link_path)?;
    invalidate_agents_cache();
    Ok(())
}

/// 在目标技能目录内定位 skill 路径。守卫语义（vibe→agent 链接的「机制性项目禁入」）
/// 由 `agent.skills_dir` 泛化为 `target.skills_dir`——项目目标经 resolve_project_target
/// 沙箱后才进入本函数，边界不变（设计 §4.2）。
fn resolve_target_skill_path(
    target: &LinkTarget,
    skill_id: &str,
    source_path: Option<&str>,
    require_skill_md: bool,
) -> Result<PathBuf, VibeError> {
    let skills_dir = target.skills_dir.as_path();

    if let Some(path) = source_path.filter(|p| !p.trim().is_empty()) {
        // M1：拒绝 `..` 父目录组件，防止拼接后逃逸目标目录
        let has_parent = Path::new(path)
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir));
        if has_parent {
            return Err(VibeError::Path(format!(
                "Source path contains '..' parent component: {}",
                path
            )));
        }
        let candidate = PathBuf::from(path);
        if !vibe_fs::is_path_within_allow_final_link(&candidate, skills_dir) {
            return Err(VibeError::Path(format!(
                "Source path is outside skills directory ({}): {}",
                target.id, path
            )));
        }
        if !require_skill_md
            || candidate.join("SKILL.md").exists()
            || vibe_fs::is_link(&candidate)
        {
            return Ok(candidate);
        }
    }

    let direct = skills_dir.join(skill_id);
    if direct.exists() || vibe_fs::is_link(&direct) {
        if !require_skill_md || direct.join("SKILL.md").exists() || vibe_fs::is_link(&direct) {
            return Ok(direct);
        }
    }

    find_skill_path_recursive(skills_dir, skill_id).ok_or_else(|| VibeError::SkillNotFound {
        skill_id: skill_id.to_string(),
    })
}

/// 将目标的 skill 同步到技能库（复制 + 创建 symlink），不记录历史。
/// 当 force=true 时，如果技能库已有同名 skill 且内容不同，会用目标的版本覆盖技能库的版本。
/// v0.4：`&Agent` → `&LinkTarget`（项目作用域的「并入并转链」走 commands/project.rs
/// 的专用实现，不复用本函数——历史记录变体不同）。
fn sync_to_vibe_impl(
    skill_id: &str,
    target: &LinkTarget,
    force: bool,
    source_path: Option<&str>,
) -> Result<LinkCreationReport, VibeError> {
    let source_path = resolve_target_skill_path(target, skill_id, source_path, true)?;

    // 如果是 symlink，读取真实路径
    let real_source = if vibe_fs::is_link(&source_path) {
        vibe_fs::read_link_target(&source_path)?
    } else {
        source_path.clone()
    };

    let vibe_dir = vibe_skills_dir()?;
    let vibe_path = vibe_dir.join(skill_id);
    let vibe_real_path = if vibe_fs::is_link(&vibe_path) {
        vibe_fs::read_link_target(&vibe_path)?
    } else {
        vibe_path.clone()
    };

    // 如果技能库已有此 skill，检查内容是否一致
    if vibe_path.exists() {
        let source_hash = dir_hash(&real_source);
        let vibe_hash = dir_hash(&vibe_real_path);

        if source_hash != vibe_hash {
            if !force {
                return Err(VibeError::Conflict {
                    skill_id: skill_id.to_string(),
                    details: "技能库已有同名 skill，内容不同".to_string(),
                });
            }
            // 评审 P1-7 守卫（惠及用户级 force）：库位本身是链接（reference 安装指向
            // 源仓库）时，clear_skill_dir_contents 会穿透链接清空被引用的源仓库——拒绝。
            if vibe_fs::is_link(&vibe_path) {
                return Err(VibeError::Path(format!(
                    "技能库中 '{}' 是指向来源的链接（引用安装），拒绝 force 覆盖（会清空被引用仓库）。请先在详情页解除链接（转为独立副本）后重试",
                    skill_id
                )));
            }
            // force=true：用目标的版本覆盖技能库
            tracing::info!(
                "sync_to_vibe_impl: force overwriting vibe library copy of {}",
                skill_id
            );
            vibe_fs::clear_skill_dir_contents(&vibe_real_path)?;
            vibe_fs::copy_skill_dir_all(&real_source, &vibe_real_path)?;
        }

        // 内容一致（或已强制覆盖），只需创建 symlink
        if vibe_fs::is_link(&source_path) {
            vibe_fs::remove_symlink(&source_path)?;
        } else {
            // B2：并入技能库后删除副本先进 trash，可恢复
            trash_target_copy(target, &source_path, skill_id)?;
        }

        let report = vibe_fs::create_symlink_with_report(&vibe_path, &source_path)?;
        invalidate_agents_cache();
        return Ok(report);
    }

    // 技能库没有此 skill，复制过去
    vibe_fs::copy_skill_dir_all(&real_source, &vibe_real_path)?;

    // 如果源是 symlink，删除旧 symlink；如果是独立副本，B2：先进 trash 再删除
    if vibe_fs::is_link(&source_path) {
        vibe_fs::remove_symlink(&source_path)?;
    } else {
        trash_target_copy(target, &source_path, skill_id)?;
    }

    // 创建新 symlink 指向技能库
    let report = vibe_fs::create_symlink_with_report(&vibe_path, &source_path)?;
    invalidate_agents_cache();
    Ok(report)
}

/// 重新链接：如果技能库没有则先同步，然后创建 symlink 指向技能库，不记录历史
fn relink_impl(
    skill_id: &str,
    target: &LinkTarget,
    source_path: Option<&str>,
) -> Result<LinkCreationReport, VibeError> {
    let skills_dir = target.skills_dir.as_path();
    let link_path = resolve_target_skill_path(target, skill_id, source_path, false)?;
    let vibe_dir = vibe_skills_dir()?;
    let vibe_path = vibe_dir.join(skill_id);

    // 技能库没有此 skill，先从目标复制过去
    if !vibe_path.exists() {
        let real_source = if vibe_fs::is_link(&link_path) {
            vibe_fs::read_link_target(&link_path)?
        } else if link_path.exists() && link_path.join("SKILL.md").exists() {
            link_path.clone()
        } else {
            find_skill_path_recursive(skills_dir, skill_id).ok_or_else(|| {
                VibeError::SkillNotFound {
                    skill_id: skill_id.to_string(),
                }
            })?
        };

        vibe_fs::copy_skill_dir_all(&real_source, &vibe_path)?;
    }

    // 删除旧的 symlink（如果存在）；真实目录则先进 trash（M3：否则后续建链必撞
    // LinkAlreadyExists，命令报错收场但库里已留下孤儿拷贝）
    if vibe_fs::is_link(&link_path) {
        vibe_fs::remove_symlink(&link_path)?;
    } else if link_path.is_dir() && link_path != vibe_path {
        trash_target_copy(target, &link_path, skill_id)?;
    } else if link_path.exists() && link_path != vibe_path {
        fs::remove_file(&link_path)?;
    }

    // 创建新 symlink 指向技能库
    let report = vibe_fs::create_symlink_with_report(&vibe_path, &link_path)?;
    invalidate_agents_cache();
    Ok(report)
}

fn replace_with_library_impl(
    skill_id: &str,
    target: &LinkTarget,
    source_path: Option<&str>,
) -> Result<LinkCreationReport, VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    let vibe_path = vibe_dir.join(skill_id);
    if !vibe_path.exists() {
        return Err(VibeError::SkillNotFound {
            skill_id: skill_id.to_string(),
        });
    }

    let link_path = resolve_target_skill_path(target, skill_id, source_path, false)?;
    if vibe_fs::is_link(&link_path) {
        vibe_fs::remove_symlink(&link_path)?;
    } else if link_path.is_dir() {
        // B1：独立副本先进 trash，不再直接删除——撤销/找回不丢数据
        trash_target_copy(target, &link_path, skill_id)?;
    } else if link_path.exists() {
        fs::remove_file(&link_path)?;
    }
    let report = vibe_fs::create_symlink_with_report(&vibe_path, &link_path)?;
    invalidate_agents_cache();
    Ok(report)
}

fn remove_agent_skill_copy_impl(
    skill_id: &str,
    target: &LinkTarget,
    source_path: &str,
) -> Result<(), VibeError> {
    let original_path = source_path;
    let target_path = resolve_target_skill_path(target, skill_id, Some(source_path), false)?;
    if target_path.file_name().and_then(|name| name.to_str()) != Some(skill_id) {
        return Err(VibeError::Path(format!(
            "Source path does not point to skill folder '{}': {}",
            skill_id, original_path
        )));
    }

    if vibe_fs::is_link(&target_path) {
        vibe_fs::remove_symlink(&target_path)?;
        invalidate_agents_cache();
        return Ok(());
    }

    if !target_path.exists() {
        return Err(VibeError::SkillNotFound {
            skill_id: skill_id.to_string(),
        });
    }

    trash_target_copy(target, &target_path, skill_id)?;
    invalidate_agents_cache();
    Ok(())
}

/// 将目标的独立本地副本移入 trash（替代直接删除，保证可恢复）。
/// 优先 rename（同卷原子）；跨卷失败时退化为复制+删除，复制失败则中止不删。
/// v0.4：按 scope 分桶（评审 P2-2）——用户级 `.trash/agent-copies/{agent_id}/`；
/// 项目级部署/转链快照 `.trash/project-deploys/`（与删除桶 `.trash/project-sources/`
/// 分离，避免 find_latest_snapshot 前缀歧义）。
fn trash_target_copy(target: &LinkTarget, target_path: &Path, skill_id: &str) -> Result<(), VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    let bucket_rel = if target.is_project() {
        "project-deploys".to_string()
    } else {
        format!("agent-copies/{}", target.id)
    };
    let trash_root = vibe_dir.join(".trash").join(bucket_rel);
    fs::create_dir_all(&trash_root)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut trash_path = trash_root.join(format!("{}-{}", skill_id, stamp));
    let mut suffix = 1;
    while trash_path.exists() {
        trash_path = trash_root.join(format!("{}-{}-{}", skill_id, stamp, suffix));
        suffix += 1;
    }

    match fs::rename(target_path, &trash_path) {
        Ok(()) => Ok(()),
        Err(rename_error) => {
            // 跨卷（vibe 目录与目标目录在不同盘）时 rename 失败 → 先复制、后删源。
            // M6：保留复制阶段的真实错误，不再被 rename 错误覆盖
            let copy_result: Result<(), VibeError> = if target_path.is_dir() && !vibe_fs::is_link(target_path) {
                copy_skill_dir_all(target_path, &trash_path)
            } else {
                fs::copy(target_path, &trash_path)
                    .map(|_| ())
                    .map_err(VibeError::Io)
            };
            if let Err(copy_error) = copy_result {
                // 复制失败：清掉半截快照，上报两个错误的合并上下文
                let _ = fs::remove_dir_all(&trash_path);
                let _ = fs::remove_file(&trash_path);
                return Err(VibeError::Path(format!(
                    "跨卷快照失败：rename: {}；copy: {}",
                    rename_error, copy_error
                )));
            }

            // 复制已成功：删除源失败则回滚（删快照）保持原状并报错，
            // 避免留下「源还在 + 快照也在」的双份状态
            let remove_result: Result<(), VibeError> = if target_path.is_dir() && !vibe_fs::is_link(target_path) {
                fs::remove_dir_all(target_path).map_err(VibeError::Io)
            } else if vibe_fs::is_link(target_path) {
                vibe_fs::remove_symlink(target_path)
            } else {
                fs::remove_file(target_path).map_err(VibeError::Io)
            };
            if let Err(remove_error) = remove_result {
                tracing::warn!(
                    "trash_target_copy: 删除源失败（数据安全，已在 trash）：{}",
                    remove_error
                );
                let _ = fs::remove_dir_all(&trash_path);
                return Err(VibeError::Path(format!(
                    "快照已建立但删除原目录失败（未做任何变更）：{}",
                    remove_error
                )));
            }
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn create_link(skill_id: String, agent_id: String) -> Result<String, VibeError> {
    tauri::async_runtime::spawn_blocking(move || create_link_sync(skill_id, agent_id))
        .await
        .map_err(|error| VibeError::Path(format!("create_link task failed: {}", error)))?
}

fn create_link_sync(skill_id: String, agent_id: String) -> Result<String, VibeError> {
    tracing::info!("create_link: skill={}, agent={}", skill_id, agent_id);
    crate::utils::path::validate_skill_id(&skill_id)?;

    let agents = load_agents()?;
    let agent = agents.iter().find(|a| a.id == agent_id).ok_or_else(|| {
        tracing::error!("create_link: agent not found: {}", agent_id);
        VibeError::AgentNotFound {
            agent_id: agent_id.clone(),
        }
    })?;

    let target = LinkTarget::from_agent(agent);
    let report = link_skill(&skill_id, &target)?;
    tracing::info!("create_link: success");

    if let Err(e) = record_action(
        HistoryAction::Link,
        &skill_id,
        Some(&agent_id),
        Some(&report.mode),
    ) {
        warn!("Failed to record Link action: {}", e);
    }

    Ok(format_link_report(&report))
}

#[tauri::command]
pub async fn remove_link(
    skill_id: String,
    agent_id: String,
    source_path: Option<String>,
) -> Result<(), VibeError> {
    tauri::async_runtime::spawn_blocking(move || remove_link_sync(skill_id, agent_id, source_path))
        .await
        .map_err(|error| VibeError::Path(format!("remove_link task failed: {}", error)))?
}

fn remove_link_sync(
    skill_id: String,
    agent_id: String,
    source_path: Option<String>,
) -> Result<(), VibeError> {
    tracing::info!("remove_link: skill={}, agent={}", skill_id, agent_id);
    crate::utils::path::validate_skill_id(&skill_id)?;

    let agents = load_agents()?;
    let agent = agents.iter().find(|a| a.id == agent_id).ok_or_else(|| {
        tracing::error!("remove_link: agent not found: {}", agent_id);
        VibeError::AgentNotFound {
            agent_id: agent_id.clone(),
        }
    })?;

    let target = LinkTarget::from_agent(agent);
    unlink_skill(&skill_id, &target, source_path.as_deref())?;
    tracing::info!("remove_link: success");

    if let Err(e) = record_action_with_source(
        HistoryAction::Unlink,
        &skill_id,
        None,
        Some(&agent_id),
        Some("symlink"),
        source_path.as_deref(),
    ) {
        warn!("Failed to record Unlink action: {}", e);
    }

    Ok(())
}

#[tauri::command]
pub async fn detach_keep_local_copy(
    skill_id: String,
    agent_id: String,
    source_path: Option<String>,
) -> Result<String, VibeError> {
    tauri::async_runtime::spawn_blocking(move || detach_keep_local_copy_sync(skill_id, agent_id, source_path))
        .await
        .map_err(|error| VibeError::Path(format!("detach_keep_local_copy task failed: {}", error)))?
}

fn detach_keep_local_copy_sync(
    skill_id: String,
    agent_id: String,
    source_path: Option<String>,
) -> Result<String, VibeError> {
    tracing::info!(
        "detach_keep_local_copy: skill={}, agent={}",
        skill_id,
        agent_id
    );
    crate::utils::path::validate_skill_id(&skill_id)?;

    let agents = load_agents()?;
    let agent = agents.iter().find(|a| a.id == agent_id).ok_or_else(|| {
        tracing::error!("detach_keep_local_copy: agent not found: {}", agent_id);
        VibeError::AgentNotFound {
            agent_id: agent_id.clone(),
        }
    })?;

    let target = LinkTarget::from_agent(agent);
    let link_path = resolve_target_skill_path(&target, &skill_id, source_path.as_deref(), false)?;
    if !vibe_fs::is_link(&link_path) {
        return Err(VibeError::LinkNotFound {
            skill_id: skill_id.clone(),
            agent_id: agent_id.clone(),
        });
    }

    vibe_fs::detach_link_keep_copy(&link_path)?;
    invalidate_agents_cache();
    let recorded_source_path = link_path.to_string_lossy().to_string();

    if let Err(e) = record_action_with_source(
        HistoryAction::DetachKeepLocalCopy,
        &skill_id,
        Some(vec![skill_id.clone()]),
        Some(&agent_id),
        Some("copy"),
        Some(&recorded_source_path),
    ) {
        warn!("Failed to record DetachKeepLocalCopy action: {}", e);
    }

    Ok("copy".to_string())
}

#[tauri::command]
pub async fn remove_agent_skill_copy(
    skill_id: String,
    agent_id: String,
    source_path: String,
) -> Result<(), VibeError> {
    tauri::async_runtime::spawn_blocking(move || remove_agent_skill_copy_sync(skill_id, agent_id, source_path))
        .await
        .map_err(|error| VibeError::Path(format!("remove_agent_skill_copy task failed: {}", error)))?
}

fn remove_agent_skill_copy_sync(
    skill_id: String,
    agent_id: String,
    source_path: String,
) -> Result<(), VibeError> {
    tracing::info!(
        "remove_agent_skill_copy: skill={}, agent={}, source={}",
        skill_id,
        agent_id,
        source_path
    );

    let agents = load_agents()?;
    let agent = agents.iter().find(|a| a.id == agent_id).ok_or_else(|| {
        tracing::error!("remove_agent_skill_copy: agent not found: {}", agent_id);
        VibeError::AgentNotFound {
            agent_id: agent_id.clone(),
        }
    })?;

    // SEC：skill_id 参与路径拼接，必须是纯目录名
    crate::utils::path::validate_skill_id(&skill_id)?;

    let target = LinkTarget::from_agent(agent);
    let original_path = source_path.clone();
    remove_agent_skill_copy_impl(&skill_id, &target, &source_path)?;

    // H4：删除 agent 副本是变更操作，必须记录历史（undo 从 .trash/agent-copies 恢复）
    if let Err(e) = record_action_with_source(
        HistoryAction::RemoveAgentCopy,
        &skill_id,
        None,
        Some(&agent_id),
        Some("delete"),
        Some(&original_path),
    ) {
        warn!("Failed to record RemoveAgentCopy action: {}", e);
    }

    Ok(())
}

#[tauri::command]
pub async fn batch_link(skill_ids: Vec<String>, agent_id: String) -> Result<Vec<String>, VibeError> {
    tauri::async_runtime::spawn_blocking(move || batch_link_sync(skill_ids, agent_id))
        .await
        .map_err(|error| VibeError::Path(format!("batch_link task failed: {}", error)))?
}

fn batch_link_sync(skill_ids: Vec<String>, agent_id: String) -> Result<Vec<String>, VibeError> {
    for id in &skill_ids {
        crate::utils::path::validate_skill_id(id)?;
    }
    let agents = load_agents()?;
    let agent = agents.iter().find(|a| a.id == agent_id).ok_or_else(|| {
        VibeError::AgentNotFound {
            agent_id: agent_id.clone(),
        }
    })?;

    let target = LinkTarget::from_agent(agent);
    let mut errors = Vec::new();
    let mut linked = Vec::new();

    for skill_id in &skill_ids {
        match link_skill(skill_id, &target) {
            Ok(report) => {
                if let Some(warning) = report.warning {
                    errors.push(format!("{}: warning: {}", skill_id, warning));
                }
                linked.push(skill_id.clone());
            }
            Err(e) => errors.push(format!("{}: {}", skill_id, e)),
        }
    }

    // 仅记录一条批量历史（携带实际受影响的 skill 列表），避免逐条重复记录
    if !linked.is_empty() {
        if let Err(e) = record_action_with_skills(
            HistoryAction::BatchLink,
            &linked.join(","),
            Some(linked),
            Some(&agent_id),
            Some("symlink"),
        ) {
            warn!("Failed to record BatchLink action: {}", e);
        }
    }

    Ok(errors)
}

#[tauri::command]
pub async fn batch_unlink(skill_ids: Vec<String>, agent_id: String) -> Result<Vec<String>, VibeError> {
    tauri::async_runtime::spawn_blocking(move || batch_unlink_sync(skill_ids, agent_id))
        .await
        .map_err(|error| VibeError::Path(format!("batch_unlink task failed: {}", error)))?
}

fn batch_unlink_sync(skill_ids: Vec<String>, agent_id: String) -> Result<Vec<String>, VibeError> {
    for id in &skill_ids {
        crate::utils::path::validate_skill_id(id)?;
    }
    let agents = load_agents()?;
    let agent = agents.iter().find(|a| a.id == agent_id).ok_or_else(|| {
        VibeError::AgentNotFound {
            agent_id: agent_id.clone(),
        }
    })?;

    let target = LinkTarget::from_agent(agent);
    let mut errors = Vec::new();
    let mut unlinked = Vec::new();

    for skill_id in &skill_ids {
        match unlink_skill(skill_id, &target, None) {
            Ok(()) => unlinked.push(skill_id.clone()),
            Err(e) => errors.push(format!("{}: {}", skill_id, e)),
        }
    }

    if !unlinked.is_empty() {
        if let Err(e) = record_action_with_skills(
            HistoryAction::BatchUnlink,
            &unlinked.join(","),
            Some(unlinked),
            Some(&agent_id),
            Some("symlink"),
        ) {
            warn!("Failed to record BatchUnlink action: {}", e);
        }
    }

    Ok(errors)
}

/// 将 agent 的所有 skills 层级同步到 ~/.vibe-skills/{agent_id}/
/// 冗余清理：前端零调用，保留实现但不再注册（镜像操作不进 undo 链）
#[allow(dead_code)]
#[tauri::command]
pub async fn sync_agent_to_vibe(agent_id: String) -> Result<SyncResult, VibeError> {
    tauri::async_runtime::spawn_blocking(move || sync_agent_to_vibe_sync(agent_id))
        .await
        .map_err(|error| VibeError::Path(format!("sync_agent_to_vibe task failed: {}", error)))?
}

fn sync_agent_to_vibe_sync(agent_id: String) -> Result<SyncResult, VibeError> {
    let agents = load_agents()?;
    let agent = agents
        .iter()
        .find(|a| a.id == agent_id)
        .ok_or_else(|| VibeError::AgentNotFound {
            agent_id: agent_id.clone(),
        })?;

    let source_dir = Path::new(&agent.skills_dir);
    if !source_dir.exists() {
        return Err(VibeError::Path(format!(
            "Source directory does not exist: {}",
            agent.skills_dir
        )));
    }

    let vibe_dir = vibe_skills_dir()?;
    let target_dir = vibe_dir.join(&agent_id);

    let mut result = SyncResult {
        synced_count: 0,
        errors: Vec::new(),
        warnings: Vec::new(),
    };

    sync_directory_recursive(source_dir, &target_dir, &mut result)?;

    // 镜像同步类操作不进 undo 链：undo 按 agent 重链与删除镜像链接的目标对不上，撤销结果不可预期

    Ok(result)
}

/// 将 agent 的特定分类同步到 ~/.vibe-skills/{agent_id}/{category}/
/// 冗余清理：前端零调用，保留实现但不再注册（镜像操作不进 undo 链）
#[allow(dead_code)]
#[tauri::command]
pub async fn sync_category_to_vibe(
    agent_id: String,
    category_path: String,
) -> Result<SyncResult, VibeError> {
    tauri::async_runtime::spawn_blocking(move || sync_category_to_vibe_sync(agent_id, category_path))
        .await
        .map_err(|error| VibeError::Path(format!("sync_category_to_vibe task failed: {}", error)))?
}

fn sync_category_to_vibe_sync(
    agent_id: String,
    category_path: String,
) -> Result<SyncResult, VibeError> {
    let agents = load_agents()?;
    let agent = agents
        .iter()
        .find(|a| a.id == agent_id)
        .ok_or_else(|| VibeError::AgentNotFound {
            agent_id: agent_id.clone(),
        })?;

    let source_dir = Path::new(&agent.skills_dir);
    // M1：拒绝 `..` 父目录组件与绝对路径，防止穿越到 agent 目录外
    validate_relative_segment(&category_path, "Category path")?;
    let category_dir = source_dir.join(&category_path);

    if !category_dir.exists() {
        return Err(VibeError::Path(format!(
            "Category directory does not exist: {}",
            category_path
        )));
    }

    let vibe_dir = vibe_skills_dir()?;
    let target_dir = vibe_dir.join(&agent_id).join(&category_path);

    let mut result = SyncResult {
        synced_count: 0,
        errors: Vec::new(),
        warnings: Vec::new(),
    };

    sync_directory_recursive(&category_dir, &target_dir, &mut result)?;

    // 镜像同步类操作不进 undo 链

    Ok(result)
}

/// 移除软连接
/// 冗余清理：前端零调用，保留实现但不再注册
#[allow(dead_code)]
#[tauri::command]
pub async fn remove_sync(agent_id: String, path: Option<String>) -> Result<(), VibeError> {
    tauri::async_runtime::spawn_blocking(move || remove_sync_sync(agent_id, path))
        .await
        .map_err(|error| VibeError::Path(format!("remove_sync task failed: {}", error)))?
}

fn remove_sync_sync(agent_id: String, path: Option<String>) -> Result<(), VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    let target_base = vibe_dir.join(&agent_id);

    if !target_base.exists() {
        return Ok(());
    }

    match &path {
        Some(p) => {
            // M1：拒绝 `..` 父目录组件与绝对路径
            validate_relative_segment(p, "Sync path")?;
            let target = target_base.join(p);
            if target.exists() {
                let _ = remove_symlinks_recursive(&target)?;
            }
        }
        None => {
            let _ = remove_symlinks_recursive(&target_base)?;
            let _ = fs::remove_dir(&target_base);
        }
    }

    // 镜像同步类操作不进 undo 链：undo 按 agent 遍历重链与删除镜像链接的目标对不上，撤销结果不可预期

    Ok(())
}

/// 递归同步目录：对每个 skill 创建软连接
fn sync_directory_recursive(
    source_dir: &Path,
    target_dir: &Path,
    result: &mut SyncResult,
) -> Result<(), VibeError> {
    if !target_dir.exists() {
        fs::create_dir_all(target_dir)?;
    }

    for entry in fs::read_dir(source_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }

        let has_skill_md = path.join("SKILL.md").exists();
        let link_target = target_dir.join(&name);

        if has_skill_md {
            if vibe_fs::is_link(&link_target) {
                result.synced_count += 1;
                continue;
            }
            if link_target.exists() {
                result.synced_count += 1;
                continue;
            }

            match vibe_fs::create_symlink_with_report(&path, &link_target) {
                Ok(report) => {
                    push_link_warning(result, &name, &report);
                    result.synced_count += 1;
                }
                Err(e) => result.errors.push(format!("{}: {}", name, e)),
            }
        } else {
            sync_directory_recursive(&path, &link_target, result)?;
        }
    }

    Ok(())
}

/// 按 skill 名称列表删除目标端 symlink
/// 冗余清理：前端零调用，保留实现但不再注册
#[allow(dead_code)]
#[tauri::command]
pub async fn remove_sync_skills(
    agent_id: String,
    skill_names: Vec<String>,
) -> Result<SyncResult, VibeError> {
    tauri::async_runtime::spawn_blocking(move || remove_sync_skills_sync(agent_id, skill_names))
        .await
        .map_err(|error| VibeError::Path(format!("remove_sync_skills task failed: {}", error)))?
}

fn remove_sync_skills_sync(
    agent_id: String,
    skill_names: Vec<String>,
) -> Result<SyncResult, VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    let target_base = vibe_dir.join(&agent_id);

    let mut result = SyncResult {
        synced_count: 0,
        errors: Vec::new(),
        warnings: Vec::new(),
    };

    for name in &skill_names {
        // M1：拒绝 `..` 父目录组件与绝对路径
        validate_relative_segment(name, "Skill name")?;
        let target = target_base.join(name);
        if !target.exists() {
            continue;
        }
        if vibe_fs::is_link(&target) {
            match vibe_fs::remove_symlink(&target) {
                Ok(()) => result.synced_count += 1,
                Err(e) => result.errors.push(format!("{}: {}", name, e)),
            }
        } else if target.is_dir() {
            match fs::remove_dir_all(&target) {
                Ok(()) => result.synced_count += 1,
                Err(e) => result.errors.push(format!("{}: {}", name, e)),
            }
        }
    }

    // 镜像同步类操作不进 undo 链

    Ok(result)
}

/// 递归移除软连接，返回移除数量
fn remove_symlinks_recursive(dir: &Path) -> Result<usize, VibeError> {
    if !dir.exists() {
        return Ok(0);
    }

    let mut count = 0;

    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();

        if vibe_fs::is_link(&path) {
            vibe_fs::remove_symlink(&path)?;
            count += 1;
        } else if path.is_dir() {
            count += remove_symlinks_recursive(&path)?;
        }
    }

    // 如果目录空了，尝试删除
    if count > 0 {
        let _ = fs::remove_dir(dir);
    }

    Ok(count)
}

/// 将 agent 的 skill 同步到技能库（命令入口，记录单条 Link 历史）
#[tauri::command]
pub async fn sync_to_vibe(
    skill_id: String,
    agent_id: String,
    force: bool,
    source_path: Option<String>,
) -> Result<String, VibeError> {
    tauri::async_runtime::spawn_blocking(move || sync_to_vibe_sync(skill_id, agent_id, force, source_path))
        .await
        .map_err(|error| VibeError::Path(format!("sync_to_vibe task failed: {}", error)))?
}

fn sync_to_vibe_sync(
    skill_id: String,
    agent_id: String,
    force: bool,
    source_path: Option<String>,
) -> Result<String, VibeError> {
    tracing::info!("sync_to_vibe: skill={}, agent={}, force={}", skill_id, agent_id, force);
    crate::utils::path::validate_skill_id(&skill_id)?;

    let agents = load_agents()?;
    let agent = agents.iter().find(|a| a.id == agent_id).ok_or_else(|| {
        tracing::error!("sync_to_vibe: agent not found: {}", agent_id);
        VibeError::AgentNotFound {
            agent_id: agent_id.clone(),
        }
    })?;

    let target = LinkTarget::from_agent(agent);
    let report = sync_to_vibe_impl(&skill_id, &target, force, source_path.as_deref())?;
    tracing::info!("sync_to_vibe: sync completed successfully");

    if let Err(e) = record_action_with_source(
        HistoryAction::Link,
        &skill_id,
        Some(vec![skill_id.clone()]),
        Some(&agent_id),
        Some(&report.mode),
        source_path.as_deref(),
    ) {
        warn!("Failed to record Link action: {}", e);
    }

    Ok(format_link_report(&report))
}

/// 重新链接（命令入口，记录单条 Link 历史）
#[tauri::command]
pub async fn relink(
    skill_id: String,
    agent_id: String,
    source_path: Option<String>,
) -> Result<String, VibeError> {
    tauri::async_runtime::spawn_blocking(move || relink_sync(skill_id, agent_id, source_path))
        .await
        .map_err(|error| VibeError::Path(format!("relink task failed: {}", error)))?
}

fn relink_sync(
    skill_id: String,
    agent_id: String,
    source_path: Option<String>,
) -> Result<String, VibeError> {
    tracing::info!("relink: skill={}, agent={}", skill_id, agent_id);
    crate::utils::path::validate_skill_id(&skill_id)?;

    let agents = load_agents()?;
    let agent = agents.iter().find(|a| a.id == agent_id).ok_or_else(|| {
        tracing::error!("relink: agent not found: {}", agent_id);
        VibeError::AgentNotFound {
            agent_id: agent_id.clone(),
        }
    })?;

    let target = LinkTarget::from_agent(agent);
    let report = relink_impl(&skill_id, &target, source_path.as_deref())?;
    tracing::info!("relink: relink completed successfully");

    if let Err(e) = record_action_with_source(
        HistoryAction::Link,
        &skill_id,
        Some(vec![skill_id.clone()]),
        Some(&agent_id),
        Some(&report.mode),
        source_path.as_deref(),
    ) {
        warn!("Failed to record Link action: {}", e);
    }

    Ok(format_link_report(&report))
}

#[tauri::command]
pub async fn replace_with_library(
    skill_id: String,
    agent_id: String,
    source_path: Option<String>,
) -> Result<String, VibeError> {
    tauri::async_runtime::spawn_blocking(move || replace_with_library_sync(skill_id, agent_id, source_path))
        .await
        .map_err(|error| VibeError::Path(format!("replace_with_library task failed: {}", error)))?
}

fn replace_with_library_sync(
    skill_id: String,
    agent_id: String,
    source_path: Option<String>,
) -> Result<String, VibeError> {
    tracing::info!("replace_with_library: skill={}, agent={}", skill_id, agent_id);
    crate::utils::path::validate_skill_id(&skill_id)?;

    let agents = load_agents()?;
    let agent = agents.iter().find(|a| a.id == agent_id).ok_or_else(|| {
        tracing::error!("replace_with_library: agent not found: {}", agent_id);
        VibeError::AgentNotFound {
            agent_id: agent_id.clone(),
        }
    })?;

    let target = LinkTarget::from_agent(agent);
    let report = replace_with_library_impl(&skill_id, &target, source_path.as_deref())?;

    if let Err(e) = record_action_with_source(
        HistoryAction::Link,
        &skill_id,
        Some(vec![skill_id.clone()]),
        Some(&agent_id),
        Some(&report.mode),
        source_path.as_deref(),
    ) {
        warn!("Failed to record Link action: {}", e);
    }

    Ok(format_link_report(&report))
}

/// 递归查找 skill 路径（L1：带 visited 环保护，symlink 环不会无限递归）
fn find_skill_path_recursive(dir: &Path, skill_id: &str) -> Option<PathBuf> {
    if !dir.exists() {
        return None;
    }

    let mut visited: std::collections::HashSet<std::path::PathBuf> =
        std::collections::HashSet::new();

    fn walk(
        dir: &Path,
        skill_id: &str,
        depth: usize,
        visited: &mut std::collections::HashSet<std::path::PathBuf>,
    ) -> Option<PathBuf> {
        const MAX_DEPTH: usize = 12;
        if depth > MAX_DEPTH || !visited.insert(vibe_fs::normalize_path(dir)) {
            return None;
        }

        // 直接检查当前目录
        let direct = dir.join(skill_id);
        if (direct.exists() && direct.join("SKILL.md").exists()) || vibe_fs::is_link(&direct) {
            return Some(direct);
        }

        // 递归搜索子目录
        for entry in fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let path = entry.path();
            let name = path.file_name().map(|n| n.to_string_lossy().to_string());
            if name.as_deref() == Some(skill_id)
                && ((path.exists() && path.join("SKILL.md").exists()) || vibe_fs::is_link(&path))
            {
                return Some(path);
            }
            if path.is_dir() {
                if let Some(found) = walk(&path, skill_id, depth + 1, visited) {
                    return Some(found);
                }
            }
        }

        None
    }

    walk(dir, skill_id, 0, &mut visited)
}

/// 批量操作：对同一个 skill 执行多个 agent 的操作（每个 agent 记录独立历史，撤销/重做精确生效）
#[tauri::command]
pub async fn batch_skill_action(
    skill_id: String,
    agent_ids: Vec<String>,
    action: String,
) -> Result<SyncResult, VibeError> {
    tauri::async_runtime::spawn_blocking(move || batch_skill_action_sync(skill_id, agent_ids, action))
        .await
        .map_err(|error| VibeError::Path(format!("batch_skill_action task failed: {}", error)))?
}

fn batch_skill_action_sync(
    skill_id: String,
    agent_ids: Vec<String>,
    action: String,
) -> Result<SyncResult, VibeError> {
    crate::utils::path::validate_skill_id(&skill_id)?;
    tracing::info!(
        "batch_skill_action: skill={}, agents={}, action={}",
        skill_id,
        agent_ids.join(","),
        action
    );

    let agents = load_agents()?;

    let mut result = SyncResult {
        synced_count: 0,
        errors: Vec::new(),
        warnings: Vec::new(),
    };

    // M11：sync_from_plugin 的插件列表只需扫描一次（提出 agent 循环外）
    let plugin_skills = if action == "sync_from_plugin" {
        Some(crate::commands::skills::list_plugin_skills_sync()?)
    } else {
        None
    };

    for agent_id in &agent_ids {
        let agent = match agents.iter().find(|a| a.id == *agent_id) {
            Some(a) => a,
            None => {
                result.errors.push(format!("{}: agent not found", agent_id));
                continue;
            }
        };
        let target = LinkTarget::from_agent(agent);

        let op_result: Result<LinkCreationReport, VibeError> = match action.as_str() {
            "link" => link_skill(&skill_id, &target),
            "unlink" => unlink_skill(&skill_id, &target, None).map(|_| action_report("unlink")),
            // H3：批量不再硬编码 force=true——库内已有同名不同内容时返回 Conflict，
            // 与批量面板「冲突将失败」的确认文案保持一致（诚实失败）
            "sync_to_vibe" => sync_to_vibe_impl(&skill_id, &target, false, None),
            "replace_with_library" => replace_with_library_impl(&skill_id, &target, None),
            "relink" => relink_impl(&skill_id, &target, None),
            "remove_dangling" => {
                unlink_skill(&skill_id, &target, None).map(|_| action_report("unlink"))
            }
            "sync_from_plugin" => match &plugin_skills {
                Some(list) => sync_from_plugin_impl(&skill_id, list),
                None => Err(VibeError::Path(
                    "sync_from_plugin: plugin skills were not preloaded".to_string(),
                )),
            },
            _ => {
                result.errors.push(format!("Unknown action: {}", action));
                continue;
            }
        };

        match op_result {
            Ok(report) => {
                result.synced_count += 1;
                push_link_warning(&mut result, agent_id, &report);
                // 链接方向（创建链接）记为 Link，移除方向记为 Unlink
                let history_action = match action.as_str() {
                    "link" | "relink" | "sync_to_vibe" => HistoryAction::Link,
                    _ => HistoryAction::Unlink,
                };
                if let Err(e) = record_action(
                    history_action,
                    &skill_id,
                    Some(agent_id),
                    Some(&report.mode),
                ) {
                    warn!("Failed to record batch action: {}", e);
                }
            }
            Err(e) => result.errors.push(format!("{}: {}", agent_id, e)),
        }
    }

    Ok(result)
}

/// 从 plugin 同步 skill 到中心库
fn sync_from_plugin_impl(skill_id: &str, plugin_skills: &[Skill]) -> Result<LinkCreationReport, VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    let skill_path = vibe_dir.join(skill_id);

    // 如果中心库已存在，直接返回成功
    if skill_path.exists() {
        return Ok(action_report("sync_from_plugin"));
    }

    // 从预取的 plugin skills 列表中查找来源路径
    let skill = plugin_skills.iter().find(|s| s.id == skill_id).ok_or_else(|| {
        VibeError::SkillNotFound {
            skill_id: skill_id.to_string(),
        }
    })?;

    let plugin_source = skill.sources.iter().find(|s| {
        s.source_kind == "marketplace"
            || s.from.starts_with("claude-plugin:")
            || s.from.starts_with("codex-plugin:")
    }).ok_or_else(|| {
        VibeError::Path(format!("No plugin source found for skill {}", skill_id))
    })?;

    let source_path = Path::new(&plugin_source.path);
    if !source_path.exists() {
        return Err(VibeError::Path(format!(
            "Plugin source path does not exist: {}",
            source_path.display()
        )));
    }

    // 复制到中心库
    copy_skill_dir_all(source_path, &skill_path)?;

    Ok(action_report("sync_from_plugin"))
}
