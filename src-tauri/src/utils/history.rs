use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use uuid::Uuid;

use crate::errors::VibeError;
use crate::models::agent::Agent;
use crate::models::history::{HistoryAction, HistoryEntry, HistoryStore};
use crate::models::sync::LinkTarget;
use crate::utils::config::{load_agents, load_config};
use crate::utils::datetime;
use crate::utils::fs as vibe_fs;
use crate::utils::path::vibe_skills_dir;
use crate::utils::target;

const HISTORY_FILE: &str = ".vibe-history.json";

/// 进程级历史文件互斥锁：record/mark/clear 的 load→改→save 周期必须串行，
/// 否则两个并发写者会互相覆盖丢失条目（M2）。
static HISTORY_IO_LOCK: Mutex<()> = Mutex::new(());
/// tmp 文件唯一后缀计数器，避免固定 tmp 名在并发下互相踩踏
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn history_path() -> Result<std::path::PathBuf, VibeError> {
    Ok(vibe_skills_dir()?.join(HISTORY_FILE))
}

/// 加载历史记录
pub fn load_history() -> Result<HistoryStore, VibeError> {
    let path = history_path()?;
    if !path.exists() {
        return Ok(HistoryStore::default());
    }

    let content = fs::read_to_string(&path)?;
    let store: HistoryStore =
        serde_json::from_str(&content).map_err(|e| VibeError::History(e.to_string()))?;
    Ok(store)
}

/// 保存历史记录（P5：临时文件 + 原子 rename；M2：唯一 tmp 名避免并发踩踏）
pub fn save_history(store: &HistoryStore) -> Result<(), VibeError> {
    let path = history_path()?;
    let dir = vibe_skills_dir()?;
    if !dir.exists() {
        fs::create_dir_all(&dir)?;
    }

    let content =
        serde_json::to_string_pretty(store).map_err(|e| VibeError::History(e.to_string()))?;

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{}.{}.{}.tmp", HISTORY_FILE, std::process::id(), seq));
    fs::write(&tmp, &content)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

/// 记录一条操作历史
pub fn record_action(
    action: HistoryAction,
    skill_id: &str,
    agent_id: Option<&str>,
    mode: Option<&str>,
) -> Result<HistoryEntry, VibeError> {
    record_action_with_source(action, skill_id, None, agent_id, mode, None)
}

/// 记录一条操作历史（批量/同步操作可携带受影响的 skill 列表）
pub fn record_action_with_skills(
    action: HistoryAction,
    skill_id: &str,
    skill_ids: Option<Vec<String>>,
    agent_id: Option<&str>,
    mode: Option<&str>,
) -> Result<HistoryEntry, VibeError> {
    record_action_with_source(action, skill_id, skill_ids, agent_id, mode, None)
}

pub fn record_action_with_source(
    action: HistoryAction,
    skill_id: &str,
    skill_ids: Option<Vec<String>>,
    agent_id: Option<&str>,
    mode: Option<&str>,
    source_path: Option<&str>,
) -> Result<HistoryEntry, VibeError> {
    record_action_full(
        action,
        skill_id,
        skill_ids,
        agent_id,
        mode,
        source_path,
        None,
        None,
    )
}

/// v0.4：记录携带项目目标结构化字段的条目（评审 P1-2：不编码进 agent_id）。
pub fn record_action_for_project(
    action: HistoryAction,
    skill_id: &str,
    skill_ids: Option<Vec<String>>,
    mode: Option<&str>,
    source_path: Option<&str>,
    target_root: Option<&str>,
    target_subdir: Option<&str>,
) -> Result<HistoryEntry, VibeError> {
    record_action_full(
        action,
        skill_id,
        skill_ids,
        None,
        mode,
        source_path,
        target_root,
        target_subdir,
    )
}

#[allow(clippy::too_many_arguments)]
fn record_action_full(
    action: HistoryAction,
    skill_id: &str,
    skill_ids: Option<Vec<String>>,
    agent_id: Option<&str>,
    mode: Option<&str>,
    source_path: Option<&str>,
    target_root: Option<&str>,
    target_subdir: Option<&str>,
) -> Result<HistoryEntry, VibeError> {
    // M2：load→改→save 全程持锁，防止并发写者互相覆盖
    let _guard = HISTORY_IO_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let mut store = load_history()?;

    // 超出限制时删除最旧的（钳制下限，手改配置 max_entries<=0 不会触发 remove(0) panic）
    let config = load_config()?;
    let max = (config.history.max_entries as usize).max(1);
    while store.entries.len() >= max {
        store.entries.remove(0);
    }

    let entry = HistoryEntry {
        id: Uuid::new_v4().to_string(),
        timestamp: datetime::chrono_now(),
        action,
        skill_id: skill_id.to_string(),
        skill_ids: skill_ids.unwrap_or_default(),
        agent_id: agent_id.map(|s| s.to_string()),
        source_path: source_path.map(|s| s.to_string()),
        mode: mode.map(|s| s.to_string()),
        target_root: target_root.map(|s| s.to_string()),
        target_subdir: target_subdir.map(|s| s.to_string()),
        undone: false,
    };

    store.entries.push(entry.clone());
    save_history(&store)?;
    Ok(entry)
}

/// 获取最后一条未撤销的记录（用于撤销）
pub fn last_active_for_undo() -> Result<Option<HistoryEntry>, VibeError> {
    let store = load_history()?;
    Ok(store.entries.iter().rev().find(|e| !e.undone).cloned())
}

/// 获取最后一条已撤销的记录（用于重做）
pub fn last_undone_for_redo() -> Result<Option<HistoryEntry>, VibeError> {
    let store = load_history()?;
    Ok(store.entries.iter().rev().find(|e| e.undone).cloned())
}

/// 标记记录为已撤销
pub fn mark_undone(id: &str, undone: bool) -> Result<(), VibeError> {
    let _guard = HISTORY_IO_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut store = load_history()?;
    if let Some(entry) = store.entries.iter_mut().find(|e| e.id == id) {
        entry.undone = undone;
    }
    save_history(&store)
}

/// 清空所有历史记录
pub fn clear_history() -> Result<(), VibeError> {
    let _guard = HISTORY_IO_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // 写入空 store 即完成清空（原子 rename 保证不会留下半截文件）
    let empty_store = HistoryStore::default();
    save_history(&empty_store)
}

/// 根据 agent_id 解析 Agent 对象
pub fn resolve_agent(agent_id: &str) -> Result<Agent, VibeError> {
    let agents = load_agents()?;
    agents
        .into_iter()
        .find(|a| a.id == agent_id)
        .ok_or_else(|| VibeError::AgentNotFound {
            agent_id: agent_id.to_string(),
        })
}

// ===== 目标解析与路径校验 =====

/// v0.4（§4.3）：由历史条目解析 LinkTarget。
/// 优先结构化字段 target_root/target_subdir（root 校验比对 normalize+expand 后的
/// `config.project_roots` 列表——项目根临时未挂载时历史仍可回放）；
/// 仅对历史遗留 `project:` 前缀 agent_id 做兜底反解；其余按 agent 反查（行为不变——
/// 自定义 agent id 由 `[a-z0-9-]` 归一，不可能与 `project:` 前缀混淆）。
pub fn resolve_target(entry: &HistoryEntry) -> Result<LinkTarget, VibeError> {
    if let (Some(root), Some(subdir)) = (entry.target_root.as_deref(), entry.target_subdir.as_deref()) {
        if !root.trim().is_empty() && !subdir.trim().is_empty() {
            return target::resolve_project_target(root, subdir);
        }
    }
    let agent_id = entry.agent_id.as_deref().ok_or_else(|| {
        VibeError::History(format!("entry {} 缺少目标信息（agent_id/target_root）", entry.id))
    })?;
    if let Some(root) = target::parse_legacy_project_agent_id(agent_id) {
        return target::resolve_legacy_project_target(&root, &entry.skill_id);
    }
    let agent = resolve_agent(agent_id)?;
    Ok(LinkTarget::from_agent(&agent))
}

// ===== 原子文件操作 =====

/// 回放路径的入口校验：历史文件可能被手改，entry.skill_id/source_path 必须先过
/// 纯名段/相对段校验才能参与路径拼接（M9：命令侧有守卫而回放侧此前完全裸奔）。
///
/// v0.4 修复（评审 P1-3，连带现网 bug）：绝对 source_path 不再一刀切拒绝——
/// 前端 remove_link/sync_to_vibe/relink 记录的就是绝对路径，此类历史条目 undo
/// 此前必然报错。放行条件：给定目标沙箱 `base` 时，绝对路径必须位于 base 内
/// （`is_path_within_allow_final_link`）；无 base 的绝对路径仍拒绝（回放不得借
/// source_path 触达任意位置）。
fn validate_entry_paths(
    skill_id: &str,
    source_path: Option<&str>,
    base: Option<&Path>,
) -> Result<(), VibeError> {
    crate::utils::path::validate_skill_id(skill_id)?;
    if let Some(p) = source_path {
        if !p.trim().is_empty() {
            let path = Path::new(p);
            let has_parent = path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir));
            if has_parent {
                return Err(VibeError::Path(format!(
                    "history.source_path 不允许包含 '..' 父目录组件: {}",
                    p
                )));
            }
            if path.is_absolute() {
                match base {
                    Some(base) => {
                        if !vibe_fs::is_path_within_allow_final_link(path, base) {
                            return Err(VibeError::Path(format!(
                                "history.source_path 越出目标目录: {}",
                                p
                            )));
                        }
                    }
                    None => {
                        return Err(VibeError::Path(format!(
                            "history.source_path 为绝对路径但回放分支无目标沙箱: {}",
                            p
                        )));
                    }
                }
            } else {
                crate::utils::path::validate_relative_segment("history.source_path", p)?;
            }
        }
    }
    Ok(())
}

fn resolve_link_path(target: &LinkTarget, skill_id: &str, source_path: Option<&str>) -> PathBuf {
    source_path
        .filter(|p| !p.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| target.skills_dir.join(skill_id))
}

fn do_link(skill_id: &str, target: &LinkTarget, source_path: Option<&str>) -> Result<(), VibeError> {
    validate_entry_paths(skill_id, source_path, Some(&target.skills_dir))?;
    let vibe_dir = vibe_skills_dir()?;
    let skill_path = vibe_dir.join(skill_id);
    let link_path = resolve_link_path(target, skill_id, source_path);
    if skill_path.exists() {
        if target.is_project() {
            vibe_fs::create_symlink_no_junction(&skill_path, &link_path)?;
        } else {
            vibe_fs::create_symlink(&skill_path, &link_path)?;
        }
    }
    Ok(())
}

/// 摘除链接。H1：只允许移除「确实是链接」的目标——
/// 用户在操作后手动放置的真实文件/目录绝不能被 undo 静默删除；
/// 目标不存在时视为幂等成功；是真实实体时报错让用户知情。
fn do_unlink(skill_id: &str, target: &LinkTarget, source_path: Option<&str>) -> Result<(), VibeError> {
    validate_entry_paths(skill_id, source_path, Some(&target.skills_dir))?;
    let link_path = resolve_link_path(target, skill_id, source_path);
    if !link_path.exists() && !vibe_fs::is_link(&link_path) {
        return Ok(()); // 已不存在：幂等
    }
    if !vibe_fs::is_link(&link_path) {
        return Err(VibeError::Path(format!(
            "撤销中止：{} 当前不是符号链接（可能是真实文件/目录），拒绝自动删除",
            link_path.display()
        )));
    }
    vibe_fs::remove_symlink(&link_path)?;
    Ok(())
}

/// 把真实目录/文件快照进 trash 后删除原位置（H2：undo 回放不得无快照地整棵删除）。
/// 返回 trash 落点。v0.4：项目命令侧复用（bucket = "project-deploys"），
/// 与删除桶 "project-sources" 分离（评审 P2-2：find_latest_snapshot 前缀歧义）。
pub fn snapshot_into_trash(target: &Path, bucket: &str, name: &str) -> Result<PathBuf, VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let trash_root = vibe_dir.join(".trash").join(bucket);
    fs::create_dir_all(&trash_root)?;
    let mut dest = trash_root.join(format!("{}-{}", name, stamp));
    let mut suffix = 1;
    while dest.exists() {
        dest = trash_root.join(format!("{}-{}-{}", name, stamp, suffix));
        suffix += 1;
    }

    // 优先同卷原子 rename；跨卷失败再退化为「先复制成功、后删源」（顺序不可颠倒：
    // 先删后复制一旦复制失败即数据丢失）
    match fs::rename(target, &dest) {
        Ok(()) => Ok(dest),
        Err(_rename_error) => {
            if target.is_dir() && !vibe_fs::is_link(target) {
                vibe_fs::copy_dir_all(target, &dest)?;
                fs::remove_dir_all(target)?;
            } else {
                fs::copy(target, &dest).map_err(VibeError::Io)?;
                if vibe_fs::is_link(target) {
                    vibe_fs::remove_symlink(target)?;
                } else {
                    fs::remove_file(target)?;
                }
            }
            Ok(dest)
        }
    }
}

/// 在 `dir` 下找 `{prefix}-*` 形态的最新快照（时间戳后缀最大者）
pub fn find_latest_snapshot(dir: &Path, prefix: &str) -> Option<PathBuf> {
    let mut best: Option<(String, PathBuf)> = None;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if let Some(stamp) = name.strip_prefix(&format!("{}-", prefix)) {
            // 只认纯数字时间戳后缀，避免误匹配 `{id}_{stamp}_stale` 之外的目录
            if !stamp.is_empty()
                && stamp.chars().all(|c| c.is_ascii_digit())
                && best.as_ref().map_or(true, |(b, _)| stamp > b.as_str())
            {
                best = Some((stamp.to_string(), entry.path()));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// 从快照恢复到目标位置；目标已存在时先归档现目录（M4：不与旧快照杂交），
/// 成功后删除已用掉的快照。
/// v0.4：快照本身是链接（如删除项目死链/项目链接位后撤销）时，重建链接而非
/// 复制内容——恢复「删掉的那个东西」的原始形态。
pub fn restore_snapshot(snapshot: &Path, dest: &Path) -> Result<(), VibeError> {
    if !snapshot.exists() && !vibe_fs::is_link(snapshot) {
        return Err(VibeError::Path(format!(
            "快照不存在，无法恢复：{}",
            snapshot.display()
        )));
    }
    if dest.exists() || vibe_fs::is_link(dest) {
        let parent = dest.parent().ok_or_else(|| {
            VibeError::Path(format!("无效的恢复目标：{}", dest.display()))
        })?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let archived = parent.join(format!(
            "{}.pre-restore-{}",
            dest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            stamp
        ));
        if dest.is_dir() && !vibe_fs::is_link(dest) {
            fs::rename(dest, &archived)?;
        } else if vibe_fs::is_link(dest) {
            vibe_fs::remove_symlink(dest)?;
        } else {
            fs::rename(dest, &archived)?;
        }
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if vibe_fs::is_link(snapshot) {
        // 快照是链接（symlink 或 Windows junction）：按其记录的目标重建原形态，
        // 不物化成目录副本（审查 P2-1）。恢复落点位于项目沙箱内时禁用 junction
        // 回退（§6.3-4 项目语义不因撤销而破口）；悬空链接也允许恢复。
        let link_target = vibe_fs::read_link_target(snapshot)?;
        vibe_fs::remove_symlink(snapshot)?;
        if target::is_within_any_configured_project(dest) {
            vibe_fs::create_symlink_no_junction(&link_target, dest)?;
        } else {
            vibe_fs::create_symlink(&link_target, dest)?;
        }
        return Ok(());
    }
    if snapshot.is_dir() {
        vibe_fs::copy_dir_all(snapshot, dest)?;
        let _ = fs::remove_dir_all(snapshot);
    } else {
        fs::copy(snapshot, dest).map_err(VibeError::Io)?;
        let _ = fs::remove_file(snapshot);
    }
    Ok(())
}

fn do_detach_keep_copy(skill_id: &str, target: &LinkTarget, source_path: Option<&str>) -> Result<(), VibeError> {
    validate_entry_paths(skill_id, source_path, Some(&target.skills_dir))?;
    let link_path = resolve_link_path(target, skill_id, source_path);
    if link_path.exists() || vibe_fs::is_link(&link_path) {
        vibe_fs::detach_link_keep_copy(&link_path)?;
    }
    Ok(())
}

fn do_delete_skill(skill_id: &str) -> Result<(), VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    let skill_path = vibe_dir.join(skill_id);
    if skill_path.exists() {
        // L4：撤销安装前先快照到 trash，避免安装后本地改动无法找回
        let trash_root = vibe_dir.join(".trash");
        fs::create_dir_all(&trash_root)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let snapshot = trash_root.join(format!("undo-install-{}-{}", skill_id, stamp));
        let _ = crate::utils::fs::copy_dir_all(&skill_path, &snapshot);
        fs::remove_dir_all(&skill_path)?;
    }
    Ok(())
}

// ===== 顶层分发函数 =====

/// 受影响的 skill 列表：批量/同步操作优先用 `skill_ids`，否则回退到单值 `skill_id`
fn affected_skills(entry: &HistoryEntry) -> Vec<String> {
    if !entry.skill_ids.is_empty() {
        entry.skill_ids.clone()
    } else {
        vec![entry.skill_id.clone()]
    }
}

/// v0.4 共用：删除/移除撤销后的项目副本——「是链接才摘、有实体才快照后删」。
/// 幂等：位置不存在时直接成功。返回是否实际移除了内容（供日志）。
fn remove_project_copy(dest: &Path, skill_id: &str) -> Result<(), VibeError> {
    if vibe_fs::is_link(dest) {
        vibe_fs::remove_symlink(dest)?;
        crate::utils::config::invalidate_agents_cache();
        return Ok(());
    }
    if dest.exists() {
        snapshot_into_trash(dest, "project-deploys", skill_id)?;
    }
    crate::utils::config::invalidate_agents_cache();
    Ok(())
}

/// 执行撤销操作（内部使用，被 undo() 和 undo_by_id() 共用）
pub fn perform_undo(entry: &HistoryEntry) -> Result<(), VibeError> {
    match entry.action {
        HistoryAction::Link => {
            let target = resolve_target(entry)?;
            do_unlink(&entry.skill_id, &target, entry.source_path.as_deref())
        }
        HistoryAction::Unlink => {
            let target = resolve_target(entry)?;
            let vibe_dir = vibe_skills_dir()?;
            let skill_path = vibe_dir.join(&entry.skill_id);
            if skill_path.exists() {
                do_link(&entry.skill_id, &target, entry.source_path.as_deref())
            } else {
                Ok(())
            }
        }
        HistoryAction::DetachKeepLocalCopy => {
            let target = resolve_target(entry)?;
            validate_entry_paths(
                &entry.skill_id,
                entry.source_path.as_deref(),
                Some(&target.skills_dir),
            )?;
            let vibe_dir = vibe_skills_dir()?;
            let skill_path = vibe_dir.join(&entry.skill_id);
            if skill_path.exists() {
                let link_path =
                    resolve_link_path(&target, &entry.skill_id, entry.source_path.as_deref());
                // H2：detach 后原位置可能已被用户替换为真实目录/文件——
                // undo 必须先快照进 trash 而不是 remove_dir_all 直接销毁
                if link_path.exists() && !vibe_fs::is_link(&link_path) {
                    snapshot_into_trash(&link_path, "undo-detach", &entry.skill_id)?;
                } else if vibe_fs::is_link(&link_path) {
                    vibe_fs::remove_symlink(&link_path)?;
                }
                do_link(&entry.skill_id, &target, entry.source_path.as_deref())
            } else {
                Ok(())
            }
        }
        HistoryAction::Install => do_delete_skill(&entry.skill_id),
        HistoryAction::Delete => {
            use crate::commands::skills::restore_from_trash;
            restore_from_trash(&entry.skill_id)
        }
        HistoryAction::RemoveAgentCopy => {
            // 从 .trash/agent-copies/{agent}/{skill}-* 最新快照恢复
            let target = resolve_target(entry)?;
            // H4 回放硬化（评审 P1-3 同族）：source_path 绝对路径必须位于目标目录内
            validate_entry_paths(
                &entry.skill_id,
                entry.source_path.as_deref(),
                Some(&target.skills_dir),
            )?;
            let vibe_dir = vibe_skills_dir()?;
            let bucket = vibe_dir.join(".trash").join("agent-copies").join(&target.id);
            let snapshot = find_latest_snapshot(&bucket, &entry.skill_id).ok_or_else(|| {
                VibeError::Path(format!(
                    "未找到 '{}' 在目标 '{}' 的删除快照，无法撤销",
                    entry.skill_id, target.id
                ))
            })?;
            let dest = entry
                .source_path
                .as_deref()
                .filter(|p| !p.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| target.skills_dir.join(&entry.skill_id));
            restore_snapshot(&snapshot, &dest)?;
            crate::utils::config::invalidate_agents_cache();
            Ok(())
        }
        HistoryAction::DeleteProjectSource => {
            // 从 .trash/project-sources/{skill_id}-* 最新快照恢复到记录的原路径
            let original = entry.source_path.as_deref().ok_or_else(|| {
                VibeError::History("DeleteProjectSource entry missing source_path".to_string())
            })?;
            validate_entry_paths(&entry.skill_id, None, None)?;
            let path = Path::new(original);
            // 回放沙箱：恢复目的地必须仍位于配置的某个项目根内（根被移除 → 友好错误）
            if !target::is_within_any_configured_project(path) {
                return Err(VibeError::Path(format!(
                    "撤销中止：项目根已被移除或路径越界，无法恢复 {}",
                    original
                )));
            }
            let vibe_dir = vibe_skills_dir()?;
            let bucket = vibe_dir.join(".trash").join("project-sources");
            let snapshot = find_latest_snapshot(&bucket, &entry.skill_id).ok_or_else(|| {
                VibeError::Path(format!(
                    "未找到项目来源 '{}' 的删除快照，无法撤销",
                    entry.skill_id
                ))
            })?;
            restore_snapshot(&snapshot, path)
        }
        HistoryAction::Update => {
            // 恢复更新前快照（redo 不支持，见 perform_redo）
            let snapshot = entry.source_path.as_deref().ok_or_else(|| {
                VibeError::History("Update entry missing pre-update snapshot".to_string())
            })?;
            validate_entry_paths(&entry.skill_id, None, None)?;
            let vibe_dir = vibe_skills_dir()?;
            let skill_path = vibe_dir.join(&entry.skill_id);
            if vibe_fs::is_link(&skill_path) {
                return Err(VibeError::Path(
                    "技能库中该位置现在是链接，无法用更新前内容覆盖".to_string(),
                ));
            }
            restore_snapshot(Path::new(snapshot), &skill_path)
        }
        HistoryAction::InstallToProject => {
            // v0.4 动作1/6/7 的撤销：项目位置（由 target_* + skill_id 推导，
            // source_path 只是来源展示路径不是还原目的地）——是链接才摘、
            // 真实副本先快照进 .trash/project-deploys/ 再移除
            let target = resolve_target(entry)?;
            validate_entry_paths(&entry.skill_id, None, None)?;
            let dest = target.skills_dir.join(&entry.skill_id);
            remove_project_copy(&dest, &entry.skill_id)
        }
        HistoryAction::UpdateProjectCopy => {
            // v0.4 动作2 的撤销：恢复覆盖前的项目副本快照（目的地由 target_* 推导）
            let snapshot = entry.source_path.as_deref().ok_or_else(|| {
                VibeError::History("UpdateProjectCopy entry missing snapshot".to_string())
            })?;
            let target = resolve_target(entry)?;
            validate_entry_paths(&entry.skill_id, None, None)?;
            let dest = target.skills_dir.join(&entry.skill_id);
            restore_snapshot(Path::new(snapshot), &dest)?;
            crate::utils::config::invalidate_agents_cache();
            Ok(())
        }
        HistoryAction::ImportProjectLinked => {
            // v0.4 动作4 的撤销（评审 P1-1 单一变体自带完整 undo）：
            // ① 摘项目位链接 → ② 从快照恢复项目真实副本 → ③ 删库副本
            let snapshot = entry.source_path.as_deref().ok_or_else(|| {
                VibeError::History("ImportProjectLinked entry missing project copy snapshot".to_string())
            })?;
            let target = resolve_target(entry)?;
            validate_entry_paths(&entry.skill_id, None, None)?;
            let dest = target.skills_dir.join(&entry.skill_id);
            if vibe_fs::is_link(&dest) {
                vibe_fs::remove_symlink(&dest)?;
            } else if dest.exists() {
                // 撤销前用户又放了真实目录：先归档不静默销毁
                snapshot_into_trash(&dest, "undo-import-linked", &entry.skill_id)?;
            }
            // 审查 P2-9：重试安全——若快照已被上一次半途 undo 消费（restore 成功、
            // 删库失败后重放），且 dest 已有内容，则跳过恢复直接进入收尾删库；
            // 快照不存在且 dest 空才报致命错误
            let snapshot_path = Path::new(snapshot);
            if snapshot_path.exists() || vibe_fs::is_link(snapshot_path) {
                restore_snapshot(snapshot_path, &dest)?;
            } else if !dest.exists() {
                return Err(VibeError::Path(format!(
                    "快照不存在且项目位置为空，无法安全恢复：{}",
                    snapshot
                )));
            }
            do_delete_skill(&entry.skill_id)?;
            crate::utils::config::invalidate_agents_cache();
            Ok(())
        }
        HistoryAction::BatchLink => {
            let target = resolve_target(entry)?;
            for skill_id in affected_skills(entry) {
                do_unlink(&skill_id, &target, None)?;
            }
            Ok(())
        }
        HistoryAction::BatchUnlink => {
            let target = resolve_target(entry)?;
            let vibe_dir = vibe_skills_dir()?;
            for skill_id in affected_skills(entry) {
                let skill_path = vibe_dir.join(&skill_id);
                if skill_path.exists() {
                    do_link(&skill_id, &target, None)?;
                }
            }
            Ok(())
        }
        HistoryAction::Unknown => Err(VibeError::History(
            "该操作由更新版本的 QS-Vibe 记录，当前版本无法撤销".to_string(),
        )),
    }
}

/// 执行重做操作（内部使用，被 redo() 和 redo_by_id() 共用）
pub fn perform_redo(entry: &HistoryEntry) -> Result<(), VibeError> {
    match entry.action {
        HistoryAction::Link => {
            let target = resolve_target(entry)?;
            let vibe_dir = vibe_skills_dir()?;
            let skill_path = vibe_dir.join(&entry.skill_id);
            if skill_path.exists() {
                do_link(&entry.skill_id, &target, entry.source_path.as_deref())
            } else {
                Ok(())
            }
        }
        HistoryAction::Unlink => {
            let target = resolve_target(entry)?;
            do_unlink(&entry.skill_id, &target, entry.source_path.as_deref())
        }
        HistoryAction::DetachKeepLocalCopy => {
            let target = resolve_target(entry)?;
            do_detach_keep_copy(&entry.skill_id, &target, entry.source_path.as_deref())
        }
        HistoryAction::Install => Err(VibeError::History(
            "Cannot redo install operation".to_string(),
        )),
        HistoryAction::Delete => {
            use crate::commands::skills::move_to_trash;
            move_to_trash(&entry.skill_id)
        }
        HistoryAction::RemoveAgentCopy => {
            // redo 删除：把当前目标侧内容重新移入 trash
            let target = resolve_target(entry)?;
            validate_entry_paths(
                &entry.skill_id,
                entry.source_path.as_deref(),
                Some(&target.skills_dir),
            )?;
            let dest = entry
                .source_path
                .as_deref()
                .filter(|p| !p.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| target.skills_dir.join(&entry.skill_id));
            if !dest.exists() && !vibe_fs::is_link(&dest) {
                return Ok(()); // 已不存在：幂等
            }
            if vibe_fs::is_link(&dest) {
                vibe_fs::remove_symlink(&dest)?;
            } else {
                // 与 undo 的查找路径一致：.trash/agent-copies/{agent_id}/{skill_id}-*
                let bucket = Path::new("agent-copies").join(&target.id);
                let bucket_str = bucket.to_string_lossy().to_string();
                snapshot_into_trash(&dest, &bucket_str, &entry.skill_id)?;
            }
            crate::utils::config::invalidate_agents_cache();
            Ok(())
        }
        HistoryAction::DeleteProjectSource => {
            let original = entry.source_path.as_deref().ok_or_else(|| {
                VibeError::History("DeleteProjectSource entry missing source_path".to_string())
            })?;
            validate_entry_paths(&entry.skill_id, None, None)?;
            // 回放沙箱（与 undo 对称）：redo 的删除目的地必须仍位于配置项目根内
            let path = Path::new(original);
            if !target::is_within_any_configured_project(path) {
                return Err(VibeError::Path(format!(
                    "重做中止：项目根已被移除或路径越界，无法删除 {}",
                    original
                )));
            }
            if !path.exists() && !vibe_fs::is_link(path) {
                return Ok(());
            }
            snapshot_into_trash(path, "project-sources", &entry.skill_id)?;
            Ok(())
        }
        HistoryAction::Update => Err(VibeError::History(
            "Cannot redo update operation（更新不可重做）".to_string(),
        )),
        HistoryAction::InstallToProject => Err(VibeError::History(
            "项目部署不可重做（请重新执行分发）".to_string(),
        )),
        HistoryAction::UpdateProjectCopy => Err(VibeError::History(
            "项目副本更新不可重做（请重新执行更新）".to_string(),
        )),
        HistoryAction::ImportProjectLinked => Err(VibeError::History(
            "并入并转链不可重做（请重新执行并入）".to_string(),
        )),
        HistoryAction::BatchLink => {
            let target = resolve_target(entry)?;
            let vibe_dir = vibe_skills_dir()?;
            for skill_id in affected_skills(entry) {
                let skill_path = vibe_dir.join(&skill_id);
                if skill_path.exists() {
                    do_link(&skill_id, &target, None)?;
                }
            }
            Ok(())
        }
        HistoryAction::BatchUnlink => {
            let target = resolve_target(entry)?;
            for skill_id in affected_skills(entry) {
                do_unlink(&skill_id, &target, None)?;
            }
            Ok(())
        }
        HistoryAction::Unknown => Err(VibeError::History(
            "该操作由更新版本的 QS-Vibe 记录，当前版本无法重做".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::history::{HistoryAction, HistoryEntry};
    use crate::utils::test_env::Sandbox;

    fn entry(
        action: HistoryAction,
        skill_id: &str,
        agent_id: Option<&str>,
        source_path: Option<&str>,
        root: Option<&str>,
        subdir: Option<&str>,
    ) -> HistoryEntry {
        HistoryEntry {
            id: "t-1".into(),
            timestamp: "2026-01-01T00:00:00Z".into(),
            action,
            skill_id: skill_id.into(),
            skill_ids: vec![],
            agent_id: agent_id.map(|s| s.to_string()),
            source_path: source_path.map(|s| s.to_string()),
            mode: None,
            target_root: root.map(|s| s.to_string()),
            target_subdir: subdir.map(|s| s.to_string()),
            undone: false,
        }
    }

    #[test]
    fn validate_entry_paths_absolute_within_base_passes_outside_fails() {
        // 评审 P1-3 现网回归：绝对 source_path（前端 remove_link/sync_to_vibe/relink
        // 传的就是绝对路径）——在目标沙箱内必须放行，越界必须拒绝
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base = std::env::temp_dir().join(format!("qs-vibe-hist-base-{}", stamp));
        std::fs::create_dir_all(&base).unwrap();
        let inside = base.join("my-skill");
        assert!(validate_entry_paths("my-skill", Some(inside.to_str().unwrap()), Some(&base)).is_ok());
        assert!(validate_entry_paths(
            "my-skill",
            Some("/etc/passwd"),
            Some(Path::new("/definitely/not/inside"))
        )
        .is_err());
        // 无沙箱的绝对路径仍拒绝（回放不得借 source_path 触达任意位置）
        assert!(validate_entry_paths("my-skill", Some("/tmp/whatever"), None).is_err());
        // 相对段与 .. 行为不变
        assert!(validate_entry_paths("my-skill", Some("nested/dir/my-skill"), None).is_ok());
        assert!(validate_entry_paths("my-skill", Some("../escape"), Some(&base)).is_err());
        assert!(validate_entry_paths("../evil", None, None).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unknown_action_entries_fail_friendly() {
        let e = entry(HistoryAction::Unknown, "s", None, None, None, None);
        assert!(perform_undo(&e).is_err());
        assert!(perform_redo(&e).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn legacy_project_prefixed_link_entry_replays_via_fallback() {
        let project = std::env::temp_dir().join(format!(
            "qs-vibe-hist-legacy-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&project);
        let sandbox = Sandbox::new(&[project.as_path()]);
        let root_raw = project.to_string_lossy().replace('\\', "/");
        let skills_dir = project.join(".claude/skills");
        std::fs::create_dir_all(&skills_dir).unwrap();
        let link = skills_dir.join("alpha");
        std::os::unix::fs::symlink(sandbox.vibe_skill("alpha"), &link).unwrap();

        let e = entry(HistoryAction::Link, "alpha", Some(&format!("project:{}", root_raw)), None, None, None);
        perform_undo(&e).expect("legacy project Link undo (resolve_target 兜底反解)");
        assert!(!vibe_fs::is_link(&link));
    }

    #[test]
    fn removed_root_project_entry_reports_friendly_error() {
        let e = entry(
            HistoryAction::InstallToProject,
            "alpha",
            None,
            None,
            Some("/no/such/configured/root"),
            Some(".claude/skills"),
        );
        let err = perform_undo(&e).unwrap_err();
        assert!(err.to_string().contains("project_roots"), "{:?}", err);
    }

    #[test]
    fn delete_project_source_undo_requires_root_still_configured() {
        let e = entry(
            HistoryAction::DeleteProjectSource,
            "alpha",
            None,
            Some("/etc/skills/alpha"),
            None,
            None,
        );
        let err = perform_undo(&e).unwrap_err();
        assert!(err.to_string().contains("项目根已被移除或路径越界"), "{:?}", err);
    }

    #[test]
    fn install_to_project_undo_rejects_when_root_removed_from_config() {
        let e = entry(
            HistoryAction::InstallToProject,
            "alpha",
            None,
            None,
            Some("~/definitely-not-a-configured-root-xyz"),
            Some("skills"),
        );
        assert!(perform_undo(&e).is_err());
    }
}
