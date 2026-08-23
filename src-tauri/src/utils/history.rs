use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use uuid::Uuid;

use crate::errors::VibeError;
use crate::models::agent::Agent;
use crate::models::history::{HistoryAction, HistoryEntry, HistoryStore};
use crate::utils::config::{load_agents, load_config};
use crate::utils::datetime;
use crate::utils::fs as vibe_fs;
use crate::utils::path::vibe_skills_dir;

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

// ===== 原子文件操作 =====

/// 回放路径的入口校验：历史文件可能被手改，entry.skill_id/source_path 必须先过
/// 纯名段/相对段校验才能参与路径拼接（M9：命令侧有守卫而回放侧此前完全裸奔）
fn validate_entry_paths(skill_id: &str, source_path: Option<&str>) -> Result<(), VibeError> {
    crate::utils::path::validate_skill_id(skill_id)?;
    if let Some(p) = source_path {
        if !p.trim().is_empty() {
            crate::utils::path::validate_relative_segment("history.source_path", p)?;
        }
    }
    Ok(())
}

fn resolve_link_path(agent: &Agent, skill_id: &str, source_path: Option<&str>) -> PathBuf {
    source_path
        .filter(|p| !p.trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(&agent.skills_dir).join(skill_id))
}

fn do_link(skill_id: &str, agent: &Agent, source_path: Option<&str>) -> Result<(), VibeError> {
    validate_entry_paths(skill_id, source_path)?;
    let vibe_dir = vibe_skills_dir()?;
    let skill_path = vibe_dir.join(skill_id);
    let link_path = resolve_link_path(agent, skill_id, source_path);
    if skill_path.exists() {
        vibe_fs::create_symlink(&skill_path, &link_path)?;
    }
    Ok(())
}

/// 摘除链接。H1：只允许移除「确实是链接」的目标——
/// 用户在操作后手动放置的真实文件/目录绝不能被 undo 静默删除；
/// 目标不存在时视为幂等成功；是真实实体时报错让用户知情。
fn do_unlink(skill_id: &str, agent: &Agent, source_path: Option<&str>) -> Result<(), VibeError> {
    validate_entry_paths(skill_id, source_path)?;
    let link_path = resolve_link_path(agent, skill_id, source_path);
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
/// 返回 trash 落点。
fn snapshot_into_trash(target: &Path, bucket: &str, name: &str) -> Result<PathBuf, VibeError> {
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
fn find_latest_snapshot(dir: &Path, prefix: &str) -> Option<PathBuf> {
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
fn restore_snapshot(snapshot: &Path, dest: &Path) -> Result<(), VibeError> {
    if !snapshot.exists() {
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
    if snapshot.is_dir() {
        vibe_fs::copy_dir_all(snapshot, dest)?;
        let _ = fs::remove_dir_all(snapshot);
    } else {
        fs::copy(snapshot, dest).map_err(VibeError::Io)?;
        let _ = fs::remove_file(snapshot);
    }
    Ok(())
}

fn do_detach_keep_copy(skill_id: &str, agent: &Agent, source_path: Option<&str>) -> Result<(), VibeError> {
    validate_entry_paths(skill_id, source_path)?;
    let link_path = resolve_link_path(agent, skill_id, source_path);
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

/// 执行撤销操作（内部使用，被 undo() 和 undo_by_id() 共用）
pub fn perform_undo(entry: &HistoryEntry) -> Result<(), VibeError> {
    match entry.action {
        HistoryAction::Link => {
            let agent = entry.agent_id.as_ref().ok_or_else(|| {
                VibeError::History("Link entry missing agent_id".to_string())
            })?;
            let agent = resolve_agent(agent)?;
            do_unlink(&entry.skill_id, &agent, entry.source_path.as_deref())
        }
        HistoryAction::Unlink => {
            let agent = entry.agent_id.as_ref().ok_or_else(|| {
                VibeError::History("Unlink entry missing agent_id".to_string())
            })?;
            let agent = resolve_agent(agent)?;
            let vibe_dir = vibe_skills_dir()?;
            let skill_path = vibe_dir.join(&entry.skill_id);
            if skill_path.exists() {
                do_link(&entry.skill_id, &agent, entry.source_path.as_deref())
            } else {
                Ok(())
            }
        }
        HistoryAction::DetachKeepLocalCopy => {
            let agent = entry.agent_id.as_ref().ok_or_else(|| {
                VibeError::History("DetachKeepLocalCopy entry missing agent_id".to_string())
            })?;
            validate_entry_paths(&entry.skill_id, entry.source_path.as_deref())?;
            let agent = resolve_agent(agent)?;
            let vibe_dir = vibe_skills_dir()?;
            let skill_path = vibe_dir.join(&entry.skill_id);
            if skill_path.exists() {
                let link_path = resolve_link_path(&agent, &entry.skill_id, entry.source_path.as_deref());
                // H2：detach 后原位置可能已被用户替换为真实目录/文件——
                // undo 必须先快照进 trash 而不是 remove_dir_all 直接销毁
                if link_path.exists() && !vibe_fs::is_link(&link_path) {
                    snapshot_into_trash(&link_path, "undo-detach", &entry.skill_id)?;
                } else if vibe_fs::is_link(&link_path) {
                    vibe_fs::remove_symlink(&link_path)?;
                }
                do_link(&entry.skill_id, &agent, entry.source_path.as_deref())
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
            let agent_ref = entry.agent_id.as_ref().ok_or_else(|| {
                VibeError::History("RemoveAgentCopy entry missing agent_id".to_string())
            })?;
            validate_entry_paths(&entry.skill_id, None)?;
            let agent = resolve_agent(agent_ref)?;
            let vibe_dir = vibe_skills_dir()?;
            let bucket = vibe_dir.join(".trash").join("agent-copies").join(agent_ref);
            let snapshot = find_latest_snapshot(&bucket, &entry.skill_id)
                .ok_or_else(|| {
                    VibeError::Path(format!(
                        "未找到 '{}' 在 agent '{}' 的删除快照，无法撤销",
                        entry.skill_id, agent_ref
                    ))
                })?;
            let dest = entry
                .source_path
                .as_deref()
                .filter(|p| !p.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| Path::new(&agent.skills_dir).join(&entry.skill_id));
            restore_snapshot(&snapshot, &dest)?;
            crate::utils::config::invalidate_agents_cache();
            Ok(())
        }
        HistoryAction::DeleteProjectSource => {
            // 从 .trash/project-sources/{skill_id}-* 最新快照恢复到记录的原路径
            let original = entry.source_path.as_deref().ok_or_else(|| {
                VibeError::History("DeleteProjectSource entry missing source_path".to_string())
            })?;
            validate_entry_paths(&entry.skill_id, None)?;
            let vibe_dir = vibe_skills_dir()?;
            let bucket = vibe_dir.join(".trash").join("project-sources");
            let snapshot = find_latest_snapshot(&bucket, &entry.skill_id).ok_or_else(|| {
                VibeError::Path(format!(
                    "未找到项目来源 '{}' 的删除快照，无法撤销",
                    entry.skill_id
                ))
            })?;
            restore_snapshot(&snapshot, Path::new(original))
        }
        HistoryAction::Update => {
            // 恢复更新前快照（redo 不支持，见 perform_redo）
            let snapshot = entry.source_path.as_deref().ok_or_else(|| {
                VibeError::History("Update entry missing pre-update snapshot".to_string())
            })?;
            validate_entry_paths(&entry.skill_id, None)?;
            let vibe_dir = vibe_skills_dir()?;
            let skill_path = vibe_dir.join(&entry.skill_id);
            if vibe_fs::is_link(&skill_path) {
                return Err(VibeError::Path(
                    "技能库中该位置现在是链接，无法用更新前内容覆盖".to_string(),
                ));
            }
            restore_snapshot(Path::new(snapshot), &skill_path)
        }
        HistoryAction::BatchLink => {
            let agent = entry.agent_id.as_ref().ok_or_else(|| {
                VibeError::History("BatchLink entry missing agent_id".to_string())
            })?;
            let agent = resolve_agent(agent)?;
            for skill_id in affected_skills(entry) {
                do_unlink(&skill_id, &agent, None)?;
            }
            Ok(())
        }
        HistoryAction::BatchUnlink => {
            let agent = entry.agent_id.as_ref().ok_or_else(|| {
                VibeError::History("BatchUnlink entry missing agent_id".to_string())
            })?;
            let agent = resolve_agent(agent)?;
            let vibe_dir = vibe_skills_dir()?;
            for skill_id in affected_skills(entry) {
                let skill_path = vibe_dir.join(&skill_id);
                if skill_path.exists() {
                    do_link(&skill_id, &agent, None)?;
                }
            }
            Ok(())
        }
    }
}

/// 执行重做操作（内部使用，被 redo() 和 redo_by_id() 共用）
pub fn perform_redo(entry: &HistoryEntry) -> Result<(), VibeError> {
    match entry.action {
        HistoryAction::Link => {
            let agent = entry.agent_id.as_ref().ok_or_else(|| {
                VibeError::History("Link entry missing agent_id".to_string())
            })?;
            let agent = resolve_agent(agent)?;
            let vibe_dir = vibe_skills_dir()?;
            let skill_path = vibe_dir.join(&entry.skill_id);
            if skill_path.exists() {
                do_link(&entry.skill_id, &agent, entry.source_path.as_deref())
            } else {
                Ok(())
            }
        }
        HistoryAction::Unlink => {
            let agent = entry.agent_id.as_ref().ok_or_else(|| {
                VibeError::History("Unlink entry missing agent_id".to_string())
            })?;
            let agent = resolve_agent(agent)?;
            do_unlink(&entry.skill_id, &agent, entry.source_path.as_deref())
        }
        HistoryAction::DetachKeepLocalCopy => {
            let agent = entry.agent_id.as_ref().ok_or_else(|| {
                VibeError::History("DetachKeepLocalCopy entry missing agent_id".to_string())
            })?;
            let agent = resolve_agent(agent)?;
            do_detach_keep_copy(&entry.skill_id, &agent, entry.source_path.as_deref())
        }
        HistoryAction::Install => Err(VibeError::History(
            "Cannot redo install operation".to_string(),
        )),
        HistoryAction::Delete => {
            use crate::commands::skills::move_to_trash;
            move_to_trash(&entry.skill_id)
        }
        HistoryAction::RemoveAgentCopy => {
            // redo 删除：把当前 agent 侧内容重新移入 trash
            let agent_ref = entry.agent_id.as_ref().ok_or_else(|| {
                VibeError::History("RemoveAgentCopy entry missing agent_id".to_string())
            })?;
            validate_entry_paths(&entry.skill_id, None)?;
            let agent = resolve_agent(agent_ref)?;
            let dest = entry
                .source_path
                .as_deref()
                .filter(|p| !p.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| Path::new(&agent.skills_dir).join(&entry.skill_id));
            if !dest.exists() && !vibe_fs::is_link(&dest) {
                return Ok(()); // 已不存在：幂等
            }
            if vibe_fs::is_link(&dest) {
                vibe_fs::remove_symlink(&dest)?;
            } else {
                // 与 undo 的查找路径一致：.trash/agent-copies/{agent_id}/{skill_id}-*
                let bucket = Path::new("agent-copies").join(agent_ref);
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
            validate_entry_paths(&entry.skill_id, None)?;
            let target = Path::new(original);
            if !target.exists() {
                return Ok(());
            }
            snapshot_into_trash(target, "project-sources", &entry.skill_id)?;
            Ok(())
        }
        HistoryAction::Update => Err(VibeError::History(
            "Cannot redo update operation（更新不可重做）".to_string(),
        )),
        HistoryAction::BatchLink => {
            let agent = entry.agent_id.as_ref().ok_or_else(|| {
                VibeError::History("BatchLink entry missing agent_id".to_string())
            })?;
            let agent = resolve_agent(agent)?;
            let vibe_dir = vibe_skills_dir()?;
            for skill_id in affected_skills(entry) {
                let skill_path = vibe_dir.join(&skill_id);
                if skill_path.exists() {
                    do_link(&skill_id, &agent, None)?;
                }
            }
            Ok(())
        }
        HistoryAction::BatchUnlink => {
            let agent = entry.agent_id.as_ref().ok_or_else(|| {
                VibeError::History("BatchUnlink entry missing agent_id".to_string())
            })?;
            let agent = resolve_agent(agent)?;
            for skill_id in affected_skills(entry) {
                do_unlink(&skill_id, &agent, None)?;
            }
            Ok(())
        }
    }
}
