use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tracing::warn;
use uuid::Uuid;

use crate::errors::VibeError;
use crate::models::history::HistoryAction;
use crate::models::skill::{
    ProjectDeployment, Skill, SkillSource, SkillUpdateCheck,
};
use crate::models::sync::SyncTarget;
use crate::parsers::skill_md::parse_skill_md_full;
use crate::utils::config::{
    build_agents_from_config, enabled_project_skill_subdirs, invalidate_agents_cache,
    load_agents, load_config, project_skill_roots, project_skill_subdir_sandbox,
};
use crate::utils::datetime;
use crate::utils::fs as vibe_fs;
use crate::utils::fs::{copy_dir_all, copy_skill_dir_all};
use crate::utils::history::{record_action, record_action_with_source};
use crate::utils::origin::{
    build_command_origin, build_git_origin, build_install_origin, git_dirty_paths, git_pull_ff_only,
    normalize_source_method, probe_git_origin, read_skill_origin, refresh_git_origin,
    run_update_command, trust_level_for, update_status_for, write_skill_origin,
    write_skill_origin_sidecar, SOURCE_METHOD_GIT, SOURCE_METHOD_LOCAL_FOLDER,
    SOURCE_METHOD_MARKETPLACE, SOURCE_METHOD_NPM, SOURCE_METHOD_NPX,
};
use crate::utils::path::vibe_skills_dir;
use crate::utils::target::{configured_project_roots_from, resolve_project_target};

/// 递归扫描最大深度，超出后截断（P4 环路/深度保护）
const MAX_SCAN_DEPTH: usize = 12;

#[tauri::command]
pub async fn list_skills() -> Result<Vec<Skill>, VibeError> {
    tauri::async_runtime::spawn_blocking(list_skills_sync)
        .await
        .map_err(|error| VibeError::Path(format!("list_skills task failed: {}", error)))?
}

pub(crate) fn list_skills_sync() -> Result<Vec<Skill>, VibeError> {
    let mut map: HashMap<String, SkillEntry> = HashMap::new();

    let vibe_dir = vibe_skills_dir()?;
    let mut hash_cache = crate::utils::hash::load_hash_cache(&vibe_dir);
    let config = load_config()?;
    let agents = build_agents_from_config(&config)?;
    let agent_ids: std::collections::HashSet<String> =
        agents.iter().map(|agent| agent.id.clone()).collect();

    // H2：每个 agent 只扫描一次链接，构建 skill_id → agents 映射，避免每个 skill 全量重扫
    let linked_agents_map = build_linked_agents_map(&agents);

    scan_directory(
        &vibe_dir,
        "vibe-lib",
        &mut map,
        0,
        &mut std::collections::HashSet::new(),
        &mut hash_cache,
        Some(&agent_ids),
        None,
    )?;

    for agent in &agents {
        if !agent.detected || !agent.enabled {
            continue;
        }
        let agent_dir = Path::new(&agent.skills_dir);
        scan_directory(
            agent_dir,
            &agent.id,
            &mut map,
            0,
            &mut std::collections::HashSet::new(),
            &mut hash_cache,
            None,
            None,
        )?;

        for scan_dir in &agent.additional_scan_dirs {
            let scan_path = Path::new(scan_dir);
            if !scan_path.exists() || !scan_path.is_dir() {
                continue;
            }
            let source_id = external_source_id(&agent.id, scan_path);
            scan_directory(
                scan_path,
                &source_id,
                &mut map,
                0,
                &mut std::collections::HashSet::new(),
                &mut hash_cache,
                None,
                None,
            )?;
        }
    }

    scan_project_sources(&mut map, &mut hash_cache)?;

    // 注意：不在这里扫描 plugin marketplace
    // Plugin skills 由独立的 list_plugin_skills() 处理
    // 这样可以避免 plugin sources 与 regular sources 合并

    crate::utils::hash::save_hash_cache(&vibe_dir, &mut hash_cache);

    let skills: Vec<Skill> = map
        .into_iter()
        .map(|(id, entry)| {
            let linked_agents = linked_agents_map.get(&id).cloned().unwrap_or_default();

            // F19：list_skills() 不再扫描 plugin marketplace，from_plugin 恒为 false，
            // 尾部 filter 是旧「合并扫描」方案的残留——直接删除

            // 检测冲突：多个 source 的 content_hash 不完全相同
            // 注意：list_skills() 不再扫描 plugin marketplace，所以不会有 plugin sources
            // D7（评审 P1-2）：project 来源剔除——项目副本与库的漂移是「副本已漂移」
            // （项目状态面呈现），不是同名内容冲突；不再点亮全局 conflict 徽章/排序/修复中心
            let unique_hashes: Vec<&str> = entry.sources
                .iter()
                .filter(|s| s.source_kind != "project")
                .map(|s| s.content_hash.as_str())
                .filter(|h| !h.is_empty())
                .collect::<std::collections::HashSet<_>>()
                .into_iter()
                .collect();
            let has_conflict = unique_hashes.len() > 1;

            // 检测断链：is_symlink 为 true 但 symlink_target 不存在
            let has_dangling = entry.sources.iter().any(|s| {
                if !s.is_symlink {
                    return false;
                }
                match &s.symlink_target {
                    Some(target) => !vibe_fs::normalize_path(Path::new(target)).exists(),
                    None => true,
                }
            });

            // 检测重复：同文件夹名但 SKILL.md name 不同
            let unique_names: std::collections::HashSet<&str> =
                entry.sources.iter().map(|s| s.name.as_str()).collect();
            let is_duplicate = unique_names.len() > 1;

            // 检测 name 是否为空
            let missing_name = entry.name.is_empty();

            Skill {
                id,
                name: entry.name,
                description: entry.description,
                path: entry.path,
                linked_agents,
                sources: entry.sources,
                license: entry.license,
                compatibility: entry.compatibility,
                metadata: entry.metadata,
                has_scripts: entry.has_scripts,
                has_references: entry.has_references,
                has_assets: entry.has_assets,
                modified_at: entry.modified_at,
                has_conflict,
                has_dangling,
                is_duplicate,
                missing_name,
                from_plugin: false,
                plugin_source: None,
                plugin_enabled: None, // regular skills 不需要这个字段
                adopted: false,
        project_deployments: Vec::new(),
            }
        })
        .collect();

    // 排序统一由前端负责（sortSkills/statusPriority），后端保持扫描原始顺序
    Ok(skills)
}

/// 列出所有 plugin skills（独立于 regular skills）
/// Plugin skills 由 plugin 市场管理，不在中心库中
#[tauri::command]
pub async fn list_plugin_skills() -> Result<Vec<Skill>, VibeError> {
    tauri::async_runtime::spawn_blocking(list_plugin_skills_sync)
        .await
        .map_err(|error| VibeError::Path(format!("list_plugin_skills task failed: {}", error)))?
}

pub fn list_plugin_skills_sync() -> Result<Vec<Skill>, VibeError> {
    let mut map: HashMap<String, SkillEntry> = HashMap::new();

    let config = load_config()?;
    let agents = build_agents_from_config(&config)?;

    let vibe_dir = vibe_skills_dir()?;
    let mut hash_cache = crate::utils::hash::load_hash_cache(&vibe_dir);

    // 只扫描 plugin 市场
    scan_plugin_marketplace_skills(&mut map, &mut hash_cache)?;

    crate::utils::hash::save_hash_cache(&vibe_dir, &mut hash_cache);

    // M9：插件启用状态配置文件只需读取一次，避免每个 plugin 重读 settings.json/config.toml
    let claude_enabled = read_claude_enabled_plugins().unwrap_or_default();
    let codex_enabled = read_codex_plugin_enabled().unwrap_or_default();

    // H2：每个 agent 只扫描一次链接，构建 skill_id → agents 映射
    let linked_agents_map = build_linked_agents_map(&agents);

    // 过滤掉已认领的 skill（已在中心库中的）
    let mut skills: Vec<Skill> = map
        .into_iter()
        .map(|(id, entry)| {
            let linked_agents = linked_agents_map.get(&id).cloned().unwrap_or_default();

            // 提取 plugin 来源信息
            let from_plugin = true; // 这里只处理 plugin skills
            let plugin_source = entry.sources.iter()
                .find(|s| s.source_kind == "marketplace" || s.from.starts_with("claude-plugin:") || s.from.starts_with("codex-plugin:"))
                .and_then(|s| {
                    if s.from.starts_with("claude-plugin:") {
                        Some(s.from.strip_prefix("claude-plugin:").unwrap_or(&s.from).to_string())
                    } else if s.from.starts_with("codex-plugin:") {
                        Some(s.from.strip_prefix("codex-plugin:").unwrap_or(&s.from).to_string())
                    } else {
                        None
                    }
                });

            // Plugin skills 不检测冲突、断链、重复（由 plugin 系统管理）
            let missing_name = entry.name.is_empty();

            // 获取 plugin 启用状态（M9：从预读的映射查找，不重复读文件）
            // 配置键格式为 "{plugin}@{marketplace}"（如 "ruflo-core@ruflo"），
            // 必须用真实插件名精确匹配；旧逻辑误用市场名导致启用状态显示错误
            let plugin_enabled = entry.sources.iter()
                .find(|s| s.source_kind == "marketplace" || s.from.starts_with("claude-plugin:") || s.from.starts_with("codex-plugin:"))
                .and_then(|s| {
                    let enabled_map = if s.from.starts_with("codex-plugin:") { &codex_enabled } else { &claude_enabled };
                    let marketplace = s.plugin_marketplace.as_deref().or_else(|| {
                        s.from.split_once(':').map(|(_, m)| m)
                    })?;
                    match s.plugin_name.as_deref() {
                        Some(plugin_name) =>
                            // F17：仅精确匹配（{plugin}@{marketplace}）——
                            // 模糊回退会按 HashMap 无序迭代返回任意市场的同名插件状态
                            lookup_plugin_enabled_exact(enabled_map, plugin_name, marketplace),
                        None => None,
                    }
                });

            Skill {
                id,
                name: entry.name,
                description: entry.description,
                path: entry.path,
                linked_agents,
                sources: entry.sources,
                license: entry.license,
                compatibility: entry.compatibility,
                metadata: entry.metadata,
                has_scripts: entry.has_scripts,
                has_references: entry.has_references,
                has_assets: entry.has_assets,
                modified_at: entry.modified_at,
                has_conflict: false,
                has_dangling: false,
                is_duplicate: false,
                missing_name,
                from_plugin,
                plugin_source,
                plugin_enabled,
                adopted: false,
        project_deployments: Vec::new(),
            }
        })
        .collect();

    // 标记已认领的 skill（已在中心库中的）；v0.4 评审 P1-3：同时暴露项目部署状态——
    // 否则认领/分发到项目的插件技能在插件视图永远显示「未认领」，可重复认领撞 D4
    // 部署探测用启用派生集（与扫描/目标枚举同源，不复读 config）。
    let deployment_roots = configured_project_roots_from(&config);
    let deployment_subdirs = enabled_project_skill_subdirs(&config);
    for skill in &mut skills {
        let skill_path = vibe_dir.join(&skill.id);
        skill.adopted = skill_path.exists();
        let mut deployments = Vec::new();
        for (raw, expanded) in &deployment_roots {
            if !expanded.is_dir() {
                continue;
            }
            for relative in &deployment_subdirs {
                let candidate = expanded.join(relative).join(&skill.id);
                if candidate.exists() || vibe_fs::is_link(&candidate) {
                    deployments.push(ProjectDeployment {
                        root: raw.clone(),
                        subdir: relative.clone(),
                    });
                }
            }
        }
        skill.project_deployments = deployments;
    }

    // 按 plugin_source 分组，然后按名称排序
    skills.sort_by(|a, b| {
        a.plugin_source.as_deref().unwrap_or("")
            .cmp(b.plugin_source.as_deref().unwrap_or(""))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(skills)
}

/// 认领 plugin skill 到中心库
/// 将 plugin skill 复制到 ~/.vibe-skills/，使其成为 library-managed skill
/// 如果已存在，先快照到 .trash/ 再覆盖
#[tauri::command]
pub async fn adopt_plugin_skill(
    skill_id: String,
    target: Option<SyncTarget>,
) -> Result<Skill, VibeError> {
    tauri::async_runtime::spawn_blocking(move || adopt_plugin_skill_sync(skill_id, target))
        .await
        .map_err(|error| VibeError::Path(format!("adopt_plugin_skill task failed: {}", error)))?
}

fn adopt_plugin_skill_sync(
    skill_id: String,
    target: Option<SyncTarget>,
) -> Result<Skill, VibeError> {
    // SEC：skill_id 参与路径拼接；同时保证历史记录可被安全回放
    crate::utils::path::validate_skill_id(&skill_id)?;

    // v0.4 动作6：认领到项目（target=Some(Project)）；Agent 目标不支持本通道（现状走
    // create_link）；None=认领到库（现状语义完全不变）。沙箱先于重扫描。
    let project_target = match &target {
        Some(SyncTarget::Project { root, subdir }) => {
            Some(resolve_project_target(root, subdir)?)
        }
        Some(SyncTarget::Agent { agent_id }) => {
            return Err(VibeError::Path(format!(
                "认领仅支持库或项目目标（agent 目标请用链接）：{}",
                agent_id
            )))
        }
        None => None,
    };

    let vibe_dir = vibe_skills_dir()?;
    let skill_path = vibe_dir.join(&skill_id);

    // 查找 plugin skill
    let plugin_skills = list_plugin_skills_sync()?;
    let plugin_skill = plugin_skills.iter().find(|s| s.id == skill_id).ok_or_else(|| {
        VibeError::SkillNotFound {
            skill_id: skill_id.clone(),
        }
    })?;

    // 查找 plugin 来源路径：多版本缓存下可能有多个来源副本，
    // 优先选择能解析到「当前活跃版本」的那个，避免认领到临时/过期版本
    let candidates: Vec<&crate::models::skill::SkillSource> = plugin_skill
        .sources
        .iter()
        .filter(|s| {
            s.source_kind == "marketplace"
                || s.from.starts_with("claude-plugin:")
                || s.from.starts_with("codex-plugin:")
        })
        .collect();
    let (plugin_source, resolved_source_path) = candidates
        .iter()
        .find_map(|s| {
            resolve_current_plugin_skill_path(Path::new(&s.path))
                .ok()
                .map(|resolved| (*s, resolved))
        })
        .ok_or_else(|| {
            VibeError::Path(format!("No valid plugin source found for skill {}", skill_id))
        })?;

    if let Some(lt) = &project_target {
        // 动作6：复制插件缓存活跃版本到项目目录。D3：不写 origin 进项目；
        // D4：目标已存在 → 报错拒绝（文案引导改认领到库）
        let dest = lt.skills_dir.join(&skill_id);
        if dest.exists() || vibe_fs::is_link(&dest) {
            // D4：目标已存在 → 报错拒绝，文案引导改认领到库（用户拍板的专属话术）
            return Err(VibeError::Path(format!(
                "项目位置已存在同名技能 '{}'，认领到项目被拒绝。可先移除项目内副本，或改「认领到库」后再分发/更新收敛",
                skill_id
            )));
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        copy_skill_dir_all(&resolved_source_path, &dest)?;
        crate::commands::project::refresh_hash_cache(&dest);
        if let Err(e) = crate::utils::history::record_action_for_project(
            HistoryAction::InstallToProject,
            &skill_id,
            Some(vec![skill_id.clone()]),
            Some("copy"),
            Some(&resolved_source_path.to_string_lossy()),
            lt.project_root.as_deref(),
            lt.project_subdir.as_deref(),
        ) {
            warn!("Failed to record InstallToProject (adopt to project): {}", e);
        }
        crate::utils::config::invalidate_agents_cache();
        let skills = list_skills_sync()?;
        return skills.into_iter().find(|s| s.id == skill_id).ok_or_else(|| {
            VibeError::Path(format!(
                "认领到项目后未扫描到技能 '{}'（检查项目根是否仍可访问）",
                skill_id
            ))
        });
    }

    // 如果已存在，先快照到 .trash/ 再删除（H3：快照失败则中止，避免数据丢失）
    if skill_path.exists() {
        let trash_dir = vibe_dir.join(".trash");
        fs::create_dir_all(&trash_dir)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let trash_path = trash_dir.join(format!("{}_{}", skill_id, stamp));
        copy_dir_all(&skill_path, &trash_path).map_err(|e| {
            VibeError::Path(format!(
                "认领前快照已有 skill '{}' 到 trash 失败，已中止：{}",
                skill_id, e
            ))
        })?;
        fs::remove_dir_all(&skill_path)?;
    }

    // 复制到中心库（使用解析后的当前活跃版本路径）
    copy_skill_dir_all(&resolved_source_path, &skill_path)?;

    // 写入 origin 记录，标记来源为 marketplace
    let mut origin = crate::utils::origin::build_install_origin(&resolved_source_path);
    origin.method = SOURCE_METHOD_MARKETPLACE.to_string();
    origin.installed_by = Some("qs-vibe-mg-adopt".to_string());
    // 记录插件身份与实际使用的版本目录，供更新检测重新解析活跃版本
    origin.source_path = Some(resolved_source_path.to_string_lossy().to_string());
    origin.provider = Some(plugin_source.plugin_vendor.clone().unwrap_or_else(|| "plugin".to_string()));
    origin.version = plugin_version_dir_name(&resolved_source_path)
        .or_else(|| plugin_source.plugin_version.clone());
    // 清除 command 和 update_command，因为 marketplace 来源不支持命令更新
    origin.command = None;
    origin.update_command = None;
    let _ = write_skill_origin(&skill_path, &origin);

    // H5：认领是变更操作，记录 Install 历史（undo 走 do_delete_skill 的 trash 快照）
    if let Err(e) = record_action(HistoryAction::Install, &skill_id, None, None) {
        warn!("Failed to record Install (adopt) action: {}", e);
    }

    // 返回新创建的 library skill
    let skills = list_skills_sync()?;
    skills.into_iter().find(|s| s.id == skill_id).ok_or_else(|| {
        VibeError::Path(format!(
            "Failed to find adopted skill '{}' in library",
            skill_id
        ))
    })
}

#[tauri::command]
pub async fn check_skill_update(skill_id: String) -> Result<SkillUpdateCheck, VibeError> {
    tauri::async_runtime::spawn_blocking(move || check_skill_update_sync(skill_id))
        .await
        .map_err(|error| VibeError::Path(format!("Update check task failed: {}", error)))?
}

fn check_skill_update_sync(skill_id: String) -> Result<SkillUpdateCheck, VibeError> {
    let result = check_skill_update_inner(&skill_id)?;
    // 单技能检测结果也落盘（合并进 .vibe-update-checks.json）：
    // 解决异常后重检成功，重启后 load_update_checks 不会从旧文件复活错误状态
    merge_update_check(&result);
    Ok(result)
}

fn check_skill_update_inner(skill_id: &str) -> Result<SkillUpdateCheck, VibeError> {
    // SEC：skill_id 直接参与路径拼接，必须是纯目录名
    crate::utils::path::validate_skill_id(skill_id)?;

    // 直接读取中心库来源记录，避免每次单技能检测都触发全量扫描
    let vibe_dir = vibe_skills_dir()?;
    let skill_path = vibe_dir.join(skill_id);
    if !skill_path.exists() && !vibe_fs::is_link(&skill_path) {
        return Err(VibeError::SkillNotFound {
            skill_id: skill_id.to_string(),
        });
    }
    let checked_at = datetime::chrono_now();
    let Some(origin) = read_skill_origin(&skill_path) else {
        return Ok(SkillUpdateCheck {
            skill_id: skill_id.to_string(),
            method: "unknown".to_string(),
            available: false,
            current_commit: None,
            remote_commit: None,
            checked_at,
            // C：无溯源记录是正常状态（非 QS-Vibe 安装的 skill），不算"更新异常"
            error: None,
        });
    };
    check_skill_update_for_origin(skill_id, &origin, checked_at)
}

/// 将单技能检测结果合并进持久化文件（替换同 skill 的旧记录），
/// 避免仅 check_all_skill_updates 落盘时单次重检结果丢失
fn merge_update_check(result: &SkillUpdateCheck) {
    let Ok(vibe_dir) = vibe_skills_dir() else {
        return;
    };
    let path = vibe_dir.join(UPDATE_CHECKS_FILE);
    let mut results: Vec<SkillUpdateCheck> = match fs::read_to_string(&path) {
        Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    results.retain(|item| item.skill_id != result.skill_id);
    results.push(result.clone());
    let Ok(content) = serde_json::to_string(&results) else {
        return;
    };
    let tmp = vibe_dir.join(format!("{}.tmp", UPDATE_CHECKS_FILE));
    if fs::write(&tmp, &content).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

/// 清除某技能落盘的检测缓存（来源被重新绑定后旧结果已无意义，下次检测重跑）
fn drop_update_check(skill_id: &str) {
    let Ok(vibe_dir) = vibe_skills_dir() else {
        return;
    };
    let path = vibe_dir.join(UPDATE_CHECKS_FILE);
    let Ok(content) = fs::read_to_string(&path) else {
        return;
    };
    let Ok(mut results) = serde_json::from_str::<Vec<SkillUpdateCheck>>(&content) else {
        return;
    };
    let before = results.len();
    results.retain(|item| item.skill_id != skill_id);
    if results.len() == before {
        return;
    }
    let Ok(next) = serde_json::to_string(&results) else {
        return;
    };
    let tmp = vibe_dir.join(format!("{}.tmp", UPDATE_CHECKS_FILE));
    if fs::write(&tmp, &next).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

fn check_skill_update_for_skill(skill: &Skill) -> Result<SkillUpdateCheck, VibeError> {
    let skill_id = skill.id.clone();
    let checked_at = datetime::chrono_now();
    let Some(source) = skill.sources.iter().find(|source| source.from == "vibe-lib") else {
        return Ok(SkillUpdateCheck {
            skill_id,
            method: "unknown".to_string(),
            available: false,
            current_commit: None,
            remote_commit: None,
            checked_at,
            // C：非库安装（agent-only 副本）是正常状态，不纳入"更新异常"
            error: None,
        });
    };
    let Some(origin) = source.origin.as_ref() else {
        return Ok(SkillUpdateCheck {
            skill_id,
            method: "unknown".to_string(),
            available: false,
            current_commit: None,
            remote_commit: None,
            checked_at,
            // C：同上，无溯源记录不视为异常
            error: None,
        });
    };

    check_skill_update_for_origin(&skill_id, origin, checked_at)
}

fn check_skill_update_for_origin(
    skill_id: &str,
    origin: &crate::models::origin::SkillOrigin,
    checked_at: String,
) -> Result<SkillUpdateCheck, VibeError> {
    let method = normalize_source_method(&origin.method);
    match method.as_str() {
        SOURCE_METHOD_GIT => check_git_source_update(skill_id, origin, checked_at),
        SOURCE_METHOD_NPX | SOURCE_METHOD_NPM => {
            check_npm_package_update(skill_id, origin, checked_at)
        }
        // 一次检查要对插件缓存、库内、市场克隆三份目录算内容哈希（实机 25MB 技能
        // custom-wps365-doc 无缓存时 4.8s），必须走哈希缓存；缓存落盘口径与
        // list_skills 相同（.vibe-hash-cache.json），已扫过的目录直接命中。
        SOURCE_METHOD_MARKETPLACE => {
            let vibe_dir = vibe_skills_dir()?;
            let mut hash_cache = crate::utils::hash::load_hash_cache(&vibe_dir);
            let result = check_plugin_update(skill_id, origin, checked_at, &mut hash_cache);
            crate::utils::hash::save_hash_cache(&vibe_dir, &mut hash_cache);
            result
        }
        _ => Ok(SkillUpdateCheck {
            skill_id: skill_id.to_string(),
            method: origin.method.clone(),
            available: false,
            current_commit: None,
            remote_commit: None,
            checked_at,
            // C：来源不支持远程检测（如本地目录）是正常状态，不视为异常
            error: None,
        }),
    }
}

fn check_git_source_update(
    skill_id: &str,
    origin: &crate::models::origin::SkillOrigin,
    checked_at: String,
) -> Result<SkillUpdateCheck, VibeError> {
    let Some(source_path) = origin.source_path.as_deref() else {
        return Ok(SkillUpdateCheck {
            skill_id: skill_id.to_string(),
            method: SOURCE_METHOD_GIT.to_string(),
            available: false,
            current_commit: origin.commit.clone(),
            remote_commit: None,
            checked_at,
            error: Some("Git source path is missing".to_string()),
        });
    };
    let path = Path::new(source_path);
    // 按技能**子树** tree 哈希比对，不按仓库级 commit：monorepo 源仓库里别处的提交
    // （wps-docs / aws-i18n-tools…）不该让本技能显示「有更新」——那些提交与本技能
    // 内容无关，点更新只会把整仓库拉平。
    let prefix = git_subtree_prefix(path);
    let current_commit = prefix
        .as_deref()
        .and_then(|prefix| git_subtree_rev(path, "HEAD", prefix));
    let fetch_output = match run_git_fetch(path) {
        Ok(output) => output,
        Err(message) => {
            warn!(skill = %skill_id, error = %message, "Skill update check failed");
            return Ok(SkillUpdateCheck { skill_id: skill_id.to_string(), method: SOURCE_METHOD_GIT.to_string(), available: false, current_commit, remote_commit: None, checked_at, error: Some(message) });
        }
    };
    if !fetch_output.status.success() {
        let message = String::from_utf8_lossy(&fetch_output.stderr).trim().to_string();
        let message = if message.is_empty() { "Git fetch failed; check remote access and permissions".to_string() } else { message };
        warn!(skill = %skill_id, error = %message, "Skill update check failed");
        return Ok(SkillUpdateCheck { skill_id: skill_id.to_string(), method: SOURCE_METHOD_GIT.to_string(), available: false, current_commit, remote_commit: None, checked_at, error: Some(message) });
    }
    let (remote_commit, error) = match origin.branch.as_deref() {
        Some(branch) => {
            let remote_ref = format!("origin/{}", branch);
            match git_output(path, &["rev-parse", &remote_ref]) {
                // 分支存在：再解析该分支下本技能子树的 tree
                Some(_) => (
                    prefix
                        .as_deref()
                        .and_then(|prefix| git_subtree_rev(path, &remote_ref, prefix)),
                    None,
                ),
                None => (
                    None,
                    Some(format!("Remote branch {} is not available", remote_ref)),
                ),
            }
        }
        // F29：未配置跟踪分支 ≠ 检测故障——不再把「origin/HEAD 不可用」渲染成错误，
        // 改为无错误的 unknown 状态（available=false）
        None => (None, None),
    };
    Ok(SkillUpdateCheck {
        skill_id: skill_id.to_string(),
        method: SOURCE_METHOD_GIT.to_string(),
        available: matches!((&current_commit, &remote_commit), (Some(a), Some(b)) if a != b),
        current_commit,
        remote_commit,
        checked_at,
        error,
    })
}

#[tauri::command]
pub async fn check_all_skill_updates() -> Result<Vec<SkillUpdateCheck>, VibeError> {
    tauri::async_runtime::spawn_blocking(check_all_skill_updates_sync)
        .await
        .map_err(|error| VibeError::Path(format!("Update check task failed: {}", error)))?
}

fn check_all_skill_updates_sync() -> Result<Vec<SkillUpdateCheck>, VibeError> {
    let skills = list_skills_sync()?;
    tracing::info!(skill_count = skills.len(), "Checking all skill updates");
    // H7：git fetch / npm view 网络等待占大头，按批次并发检测，避免串行 N×30s
    const MAX_CONCURRENCY: usize = 6;
    let mut results: Vec<SkillUpdateCheck> = Vec::with_capacity(skills.len());
    std::thread::scope(|scope| {
        for chunk in skills.chunks(MAX_CONCURRENCY) {
            let handles: Vec<_> = chunk
                .iter()
                .map(|skill| scope.spawn(move || check_skill_update_for_skill(skill)))
                .collect();
            for handle in handles {
                match handle.join().unwrap_or_else(|_| {
                    Err(VibeError::Path("update check task panicked".to_string()))
                }) {
                    Ok(item) => results.push(item),
                    Err(error) => {
                        warn!(%error, "Skill update check failed");
                    }
                }
            }
        }
    });
    let available = results.iter().filter(|item| item.available).count();
    tracing::info!(checked = results.len(), available, "Finished checking skill updates");
    // 结果落盘：重启后前端可直接恢复上次检测结果，无需重新联网
    save_update_checks(&results);
    Ok(results)
}

const UPDATE_CHECKS_FILE: &str = ".vibe-update-checks.json";

fn save_update_checks(results: &[SkillUpdateCheck]) {
    let Ok(vibe_dir) = vibe_skills_dir() else {
        return;
    };
    let path = vibe_dir.join(UPDATE_CHECKS_FILE);
    let Ok(content) = serde_json::to_string(results) else {
        return;
    };
    let tmp = vibe_dir.join(format!("{}.tmp", UPDATE_CHECKS_FILE));
    if fs::write(&tmp, &content).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

/// 读取上次落盘的更新检测结果（文件缺失/损坏时返回空列表）
#[tauri::command]
pub async fn load_update_checks() -> Result<Vec<SkillUpdateCheck>, VibeError> {
    tauri::async_runtime::spawn_blocking(load_update_checks_sync)
        .await
        .map_err(|error| VibeError::Path(format!("load_update_checks task failed: {}", error)))?
}

fn load_update_checks_sync() -> Result<Vec<SkillUpdateCheck>, VibeError> {
    let path = vibe_skills_dir()?.join(UPDATE_CHECKS_FILE);
    let content = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(_) => return Ok(Vec::new()),
    };
    Ok(serde_json::from_str(&content).unwrap_or_default())
}

fn run_git_fetch(path: &Path) -> Result<std::process::Output, String> {
    const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
    let mut child = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["-c", "credential.interactive=never", "fetch", "--quiet", "--no-tags", "origin"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Git fetch could not start: {}", error))?;
    let started_at = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().map_err(|error| error.to_string()),
            Ok(None) if started_at.elapsed() < FETCH_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Git fetch timed out after {} seconds", FETCH_TIMEOUT.as_secs()));
            }
            Err(error) => return Err(format!("Git fetch wait failed: {}", error)),
        }
    }
}

fn git_output(path: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git").arg("-C").arg(path).args(args).output().ok()?;
    if !output.status.success() { return None; }
    let value = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// 技能目录相对其源仓库根的路径（末尾无 `/`）。技能就是仓库根时返回空串；
/// 路径不是 git 仓库（命令失败）返回 None。
fn git_subtree_prefix(path: &Path) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--show-prefix"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let prefix = String::from_utf8(output.stdout).ok()?;
    // 注意：仓库根的前缀就是空串，不能沿用 git_output 的「空输出即失败」语义
    Some(prefix.trim().trim_end_matches('/').to_string())
}

/// 指定 revision 下本技能子树的 tree 对象哈希。子树内任一文件内容变化都会改变它；
/// `HEAD:` 与 `{rev}:` 语法不带 `--verify` 时解析失败仍以 0 退出并回显参数，故必须带。
fn git_subtree_rev(path: &Path, rev: &str, prefix: &str) -> Option<String> {
    let spec = if prefix.is_empty() {
        format!("{}^{{tree}}", rev)
    } else {
        format!("{}:{}", rev, prefix)
    };
    git_output(path, &["rev-parse", "--verify", &spec])
}

/// 从 npx/npm 命令中提取包名
/// 例如: "npx @anthropic-ai/claude-code-skills@latest install foo" → Some("@anthropic-ai/claude-code-skills")
///        "npm exec skills -- install foo" → Some("skills")
fn extract_package_name_from_command(command: &str) -> Option<String> {
    let parts: Vec<&str> = command.split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }

    // 跳过 npx/npm 部分
    let cmd_part = if parts[0] == "npx" || parts[0] == "npm" {
        if parts[0] == "npm" && parts.len() > 1 && (parts[1] == "exec" || parts[1] == "run") {
            if parts.len() < 3 { return None; }
            parts[2]
        } else {
            parts[1]
        }
    } else {
        return None;
    };

    // F25：以 '-' 开头的是 npm 旗标而非包名，直接进入 `npm view <pkg>` 会构成参数注入
    if cmd_part.starts_with('-') {
        return None;
    }

    // 去除 @scope/ 和 @version 后缀
    let name = if cmd_part.starts_with('@') {
        // scoped package: @scope/name@version → @scope/name
        let at_idx = cmd_part[1..].find('@').map(|i| i + 1);
        match at_idx {
            Some(idx) => &cmd_part[..idx],
            None => cmd_part,
        }
    } else {
        // unscoped: name@version → name
        cmd_part.split('@').next().unwrap_or(cmd_part)
    };

    Some(name.to_string())
}

/// 带超时地运行子进程并收集输出（F9：所有网络型子进程必须有超时上限）
fn run_with_timeout(mut cmd: Command, timeout: Duration) -> Result<std::process::Output, VibeError> {
    let mut child = cmd.spawn().map_err(VibeError::Io)?;
    let started = Instant::now();
    loop {
        match child.try_wait().map_err(VibeError::Io)? {
            Some(_) => break,
            None if started.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(VibeError::Path(format!(
                    "命令超时（{}s）",
                    timeout.as_secs()
                )));
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    child.wait_with_output().map_err(VibeError::Io)
}

/// 语义化版本比较：按数字段逐段比较；无法解析为纯数字段的退化为字符串比较。
/// 返回 latest 是否比 current 更新（相等视为不更新）。
fn is_newer_version(latest: &str, current: &str) -> bool {
    fn parse_parts(v: &str) -> Option<Vec<u64>> {
        let core = v.split(['-', '+']).next()?.trim().trim_start_matches('v');
        if core.is_empty() || !core.chars().all(|c| c.is_ascii_digit() || c == '.') {
            return None;
        }
        Some(core.split('.').filter_map(|p| p.parse::<u64>().ok()).collect())
    }
    match (parse_parts(latest), parse_parts(current)) {
        (Some(a), Some(b)) => a > b,
        // 至少一方不可解析：保持旧行为（字符串不等即提示），但相同字符串不提示
        _ => latest != current,
    }
}

/// 检查 npm 包是否有更新：执行 `npm view <package> version` 获取远程最新版本，
/// 与 origin.version 比较
fn check_npm_package_update(
    skill_id: &str,
    origin: &crate::models::origin::SkillOrigin,
    checked_at: String,
) -> Result<SkillUpdateCheck, VibeError> {
    let method = origin.method.clone();

    // 获取包名：优先使用 origin.package_name，否则从命令中提取
    let package_name = origin.package_name.clone()
        .or_else(|| origin.command.as_ref().and_then(|cmd| extract_package_name_from_command(cmd)));

    let Some(package_name) = package_name else {
        return Ok(SkillUpdateCheck {
            skill_id: skill_id.to_string(),
            method,
            available: false,
            current_commit: None,
            remote_commit: None,
            checked_at,
            error: Some("无法从命令中提取包名".to_string()),
        });
    };

    // 执行 npm view <package> version（F9：网络操作带超时，防挂网卡死整批检测）
    const NPM_VIEW_TIMEOUT: Duration = Duration::from_secs(30);
    let output = run_with_timeout(
        {
            let mut c = Command::new("npm");
            c.args(["view", &package_name, "version"])
                .env("CI", "1")
                .env("NPM_CONFIG_YES", "true")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            c
        },
        NPM_VIEW_TIMEOUT,
    );

    match output {
        Ok(output) if output.status.success() => {
            let latest_version = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let current_version = origin.version.clone().unwrap_or_default();

            // F25：语义化版本比较（数字段逐段比），仅在无法解析时退化为字符串不等
            let available = !latest_version.is_empty()
                && !current_version.is_empty()
                && is_newer_version(&latest_version, &current_version);

            Ok(SkillUpdateCheck {
                skill_id: skill_id.to_string(),
                method,
                available,
                current_commit: if current_version.is_empty() { None } else { Some(current_version) },
                remote_commit: if latest_version.is_empty() { None } else { Some(latest_version) },
                checked_at,
                error: None,
            })
        }
        Ok(output) => {
            let error = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Ok(SkillUpdateCheck {
                skill_id: skill_id.to_string(),
                method,
                available: false,
                current_commit: origin.version.clone(),
                remote_commit: None,
                checked_at,
                error: Some(if error.is_empty() { "npm view failed".to_string() } else { error }),
            })
        }
        Err(e) => Ok(SkillUpdateCheck {
            skill_id: skill_id.to_string(),
            method,
            available: false,
            current_commit: origin.version.clone(),
            remote_commit: None,
            checked_at,
            error: Some(format!("npm 命令执行失败: {}", e)),
        }),
    }
}

/// 是否为插件的“版本目录”（cache/{marketplace}/{plugin}/{version}/…）。
/// 版本目录与旧布局插件根目录（{plugin}/skills/…）结构相似，仅靠“含 skills”无法区分：
/// - Claude 版本目录带 .claude-plugin/plugin.json 元数据标记（插件根目录没有，实机验证）；
/// - Codex 无标记，退化为版本名启发式（数字段版本 / local/latest/unknown / 长 hex commit）。
fn is_plugin_version_dir(dir: &Path) -> bool {
    if !dir.join("skills").exists() {
        return false;
    }
    if dir.join(".claude-plugin").join("plugin.json").is_file() {
        return true;
    }
    dir.file_name()
        .and_then(|n| n.to_str())
        .map_or(false, is_version_like_name)
}

/// 从解析后的插件技能目录提取版本目录名：
/// cache/{m}/{p}/{version}/skills/[{group}/...]{skill} → Some(version)。
/// 不能按固定层数上溯（nth(2)）：skills 下可能还有功能分组层，那样会拿到分组名。
/// 旧布局（{plugin}/skills/{skill}，无版本目录）返回 None。
fn plugin_version_dir_name(skill_dir: &Path) -> Option<String> {
    let skills_dir = skill_dir
        .ancestors()
        .find(|a| a.file_name().map(|n| n == "skills").unwrap_or(false))?;
    let version_dir = skills_dir.parent()?;
    if is_plugin_version_dir(version_dir) {
        version_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
    } else {
        None
    }
}

/// 版本目录名启发式：纯数字段（"1.0.0" / "26.812.11052"）、
/// 文本版本标记（local/latest/unknown）或长 hex（commit SHA 前缀，如 f2cbfbefebbf）。
fn is_version_like_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    if ["local", "latest", "unknown"].contains(&lower.as_str()) {
        return true;
    }
    // 以 . - _ 分隔的全数字段
    if !name.is_empty()
        && name
            .split(|c: char| c == '.' || c == '-' || c == '_')
            .all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_digit()))
    {
        return true;
    }
    // 长 hex：Codex 可用的 commit SHA 前缀版本目录
    name.len() >= 8 && name.chars().all(|c| c.is_ascii_hexdigit())
}

/// 读取插件缓存「当前活跃版本」的内容版本号：
/// {m}/{p}/{version}/.claude-plugin/plugin.json 的 version 字段。
///
/// 官方文档：缓存副本只在插件计算版本变化（plugin.json 的 version 字符串变化）时
/// 重建，版本号不变时 Claude 不会下发新内容（实机：zentao-bug-analyze 的 1.3.0
/// 目录仍停在旧内容，而市场克隆已是新内容）。因此它也是判断更新方向的唯一权威——
/// marketplace.json 条目的 version 会与 plugin.json 冲突且官方以 plugin.json 为准。
/// Codex 与部分旧缓存无 plugin.json → 退回版本目录名（语义为「装了哪个版本」）；
/// 旧布局（无版本目录）没有可读版本段 → None。
fn plugin_cache_version(skill_dir: &Path) -> Option<String> {
    let skills_dir = skill_dir
        .ancestors()
        .find(|a| a.file_name().map(|n| n == "skills").unwrap_or(false))?;
    let version_dir = skills_dir.parent()?;
    if !is_plugin_version_dir(version_dir) {
        return None;
    }
    read_plugin_json_version(version_dir).or_else(|| {
        version_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
    })
}

fn read_plugin_json_version(version_dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(version_dir.join(".claude-plugin").join("plugin.json")).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&raw).ok()?;
    parsed
        .get("version")
        .and_then(|value| value.as_str())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 库内溯源记录的可比版本号。
/// 存量脏值（旧版 nth(2) 上溯 bug 写入的 "skills"、空串）与文本版本名
/// （local/latest/unknown）在此被过滤为「无基线」，不参与方向判定。
fn recorded_plugin_version(origin: &crate::models::origin::SkillOrigin) -> Option<String> {
    origin
        .version
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty() && is_version_like_name(value))
        .map(|value| value.to_string())
}

/// 方向可判定的版本比较。
/// `compare_version_strings` 是「挑最高版本」用的全序（文本版本按字典序兜底），
/// 而方向判定必须承认「不可比」：Codex 的 local/latest、存量脏值（"skills"）、
/// 预发布后缀都拿不到可靠方向 → 返回 None，调用方沿用既有「哈希不同即有更新」
/// 行为（宁可不拦，也不误判成降级把用户挡死）。
/// 数字段比较语义全部复用 `compare_version_strings`（"0.10.0" > "0.9.0"）。
fn compare_plugin_versions(left: &str, right: &str) -> Option<std::cmp::Ordering> {
    fn normalize(version: &str) -> Option<&str> {
        let trimmed = version.trim().trim_start_matches(['v', 'V']);
        let numeric = !trimmed.is_empty()
            && trimmed
                .split(['.', '-', '_'])
                .all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_digit()));
        if numeric {
            Some(trimmed)
        } else {
            None
        }
    }

    Some(compare_version_strings(normalize(left)?, normalize(right)?))
}

/// 插件缓存未重建时的修复路径提示（纯文字引导：本工具不代执行官方 CLI，也不写
/// Claude/Codex 的状态文件）。
/// 命令按本机 CLI `--help` 校验：`claude plugin marketplace update <m>` +
/// `claude plugin update <p>`；`codex plugin marketplace upgrade [<m>]` +
/// `codex plugin add <p>@<m>`。
fn plugin_cache_rebuild_hint() -> &'static str {
    "修复：重建插件缓存 —— Claude 执行 claude plugin marketplace update <市场名> 再 claude plugin update <插件名>；Codex 执行 codex plugin marketplace upgrade <市场名> 再 codex plugin add <插件名>@<市场名>"
}

/// 纯名段校验（市场名/插件名来自路径段或命令参数，拼路径前必须挡住 `..` 与分隔符）
fn is_plain_plugin_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
}

/// 官方 CLI 配置根：尊重 `CLAUDE_CONFIG_DIR` / `CODEX_HOME` 重定向（测试注入与多配置并存）。
/// 注意 `read_claude_enabled_plugins` 仍走 `dirs::home_dir`（历史问题），新代码一律用这里。
fn claude_config_home() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".claude")))
}

fn codex_config_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".codex")))
}

/// 官方 CLI 维护的插件市场克隆根目录（`plugins/marketplaces/{市场}`，是个 git 仓库）。
///
/// 结构：`{clone}/plugins/{plugin}/skills/{rel}` 与
/// `{clone}/plugins/{plugin}/.claude-plugin/plugin.json`。
///
/// 存在的理由：缓存副本只在插件**版本号变化**时重建，版本号没变而市场内容已更新时，
/// 缓存会长期停在旧内容（实机 zentao-bug-analyze 的 1.3.0）。克隆是 `git pull` 的真值，
/// 从克隆更新才是用户真正想要的新内容。
fn marketplace_clone_root(vendor: &str, marketplace: &str) -> Option<PathBuf> {
    if !is_plain_plugin_name(marketplace) {
        return None;
    }
    let home = if vendor == "codex" {
        codex_config_home()?
    } else {
        claude_config_home()?
    };
    // 官方注册表的 installLocation 优先：市场可能被克隆到任意位置
    if let Ok(raw) = fs::read_to_string(home.join("plugins").join("known_marketplaces.json")) {
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(location) = parsed
                .get(marketplace)
                .and_then(|entry| entry.get("installLocation"))
                .and_then(|value| value.as_str())
            {
                let path = PathBuf::from(location);
                if path.is_dir() {
                    return Some(path);
                }
            }
        }
    }
    let fallback = home.join("plugins").join("marketplaces").join(marketplace);
    if fallback.is_dir() {
        return Some(fallback);
    }
    // Codex 的 git 市场快照落在 `{CODEX_HOME}/.tmp/marketplaces/{市场}`（官方实现细节，
    // 不在 plugins/marketplaces 下），只查上面两处会让 codex 的 git 市场被判成「无克隆」，
    // 前端第①步就报「未找到本地克隆」。只认 git 仓库（有 .git）：未完成的临时快照
    // 不该被当成克隆去 pull。
    if vendor == "codex" {
        let tmp = home
            .join(".tmp")
            .join("marketplaces")
            .join(marketplace);
        if tmp.join(".git").exists() {
            return Some(tmp);
        }
    }
    None
}

/// 从库内溯源路径反解插件身份：`{...}/cache/{marketplace}/{plugin}/[{version}/]skills/{rel}`。
struct PluginOriginParts {
    vendor: &'static str,
    marketplace: String,
    plugin: String,
    /// skills 段之后的相对子路径，保留分组层（如 `engineering/code-review`）
    rel_in_skills: String,
}

fn plugin_origin_parts(source_path: &Path) -> Option<PluginOriginParts> {
    let normalized = source_path.to_string_lossy().replace('\\', "/");
    let segments: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    let cache_idx = segments.iter().position(|segment| *segment == "cache")?;
    let marketplace = *segments.get(cache_idx + 1)?;
    let plugin = *segments.get(cache_idx + 2)?;
    let skills_idx = segments.iter().rposition(|segment| *segment == "skills")?;
    if skills_idx <= cache_idx + 2 || skills_idx + 1 >= segments.len() {
        return None;
    }
    if !is_plain_plugin_name(marketplace) || !is_plain_plugin_name(plugin) {
        return None;
    }
    Some(PluginOriginParts {
        vendor: if normalized.contains("/.codex/") {
            "codex"
        } else {
            "claude"
        },
        marketplace: marketplace.to_string(),
        plugin: plugin.to_string(),
        rel_in_skills: segments[skills_idx + 1..].join("/"),
    })
}

/// 市场克隆中与该技能对应的目录 + 克隆内插件版本号（`plugin.json`，缺失则 None）。
/// 克隆不存在（未安装市场 / Codex 未提供克隆）时返回 None —— 调用方保留原有缓存语义。
fn plugin_clone_skill(source_path: &Path) -> Option<(PathBuf, Option<String>)> {
    let parts = plugin_origin_parts(source_path)?;
    let clone_root = marketplace_clone_root(parts.vendor, &parts.marketplace)?;
    let plugin_root = clone_root.join("plugins").join(&parts.plugin);
    let mut skill_dir = plugin_root.join("skills");
    for segment in parts.rel_in_skills.split('/') {
        skill_dir = skill_dir.join(segment);
    }
    if !skill_dir.join("SKILL.md").exists() {
        return None;
    }
    let version = read_plugin_json_version(&plugin_root);
    Some((skill_dir, version))
}

/// 从 origin 记录的来源路径解析出当前活跃的插件 skill 路径。
///
/// 插件更新后版本目录会变化（Claude 旧版本会被打上 .orphaned_at 后清理，
/// Codex 可能出现新的版本目录），origin.source_path 会随之过期。
/// 因此每次检查/更新都重新解析，而不是信任过期的路径：
/// 1. 从旧路径定位 skills 目录与 skills 下的技能相对子路径（含分组层）；
/// 2. 定位插件根目录——source.path 可能已含版本段
///    （cache/{m}/{p}/{version}/skills/{skill}，扫描器只扫活跃版本），
///    此时 skills 的父目录是版本目录，需上移到真正的插件根目录 {p}；
/// 3. Claude 优先用官方 installed_plugins.json 的 installPath，否则取最高非孤儿版本；
///    Codex 跳过临时/孤儿目录后取最高版本。
fn resolve_current_plugin_skill_path(origin_source_path: &Path) -> Result<std::path::PathBuf, String> {
    let mut skills_dir: Option<&Path> = None;
    for ancestor in origin_source_path.ancestors() {
        if ancestor.file_name().map(|n| n == "skills").unwrap_or(false) {
            skills_dir = Some(ancestor);
            break;
        }
    }
    let skills_dir = skills_dir.ok_or_else(|| "来源路径不在插件 skills 目录内".to_string())?;
    // F26-2：skills 段之后到技能文件夹的相对子路径。扫描器递归扫 skills，而部分插件
    // 在 skills 下再按功能分组（cache/{m}/{p}/{v}/skills/{group}/{skill}，实机：
    // mattpocock-skills 的 skills/engineering/code-review）。只取 file_name 会丢掉分组段，
    // 拼出 {v}/skills/{skill} 而解析失败（真实报错：No valid plugin source found for
    // skill code-review）。
    let rel_in_skills = origin_source_path
        .strip_prefix(skills_dir)
        .ok()
        .filter(|rel| !rel.as_os_str().is_empty())
        .ok_or_else(|| "无效的插件来源路径".to_string())?;
    let immediate_root = skills_dir
        .parent()
        .ok_or_else(|| "无法定位插件根目录".to_string())?;
    // F26：已版本化路径（cache/{m}/{p}/{v}/skills/{skill}）中 skills 的父目录是
    // 版本目录而非插件根目录。若不识别，后续会把该版本目录当插件根目录解析：
    // pick_active_version_dirs 误把其下的 skills 当版本候选，installed_plugins.json
    // 键对不上，回退选中 skills 目录，拼出 {v}/skills/skills/{skill} 而解析失败
    //（真实报错：No valid plugin source found for skill custom-wps365-doc）。
    let plugin_root: &Path = if is_plugin_version_dir(immediate_root) {
        immediate_root
            .parent()
            .ok_or_else(|| "无法定位插件根目录".to_string())?
    } else {
        immediate_root
    };

    let root_str = plugin_root.to_string_lossy().replace('\\', "/");
    // F22：优先按环境变量重定向后的家目录前缀判定 vendor（子串匹配只是最后兜底）
    let is_claude = if root_str.contains(".claude/plugins/cache") {
        true
    } else {
        match claude_plugins_cache_root() {
            Some(root) => vibe_fs::normalize_path(plugin_root)
                .starts_with(vibe_fs::normalize_path(&root)),
            None => false,
        }
    };

    let fallback_pick = || -> Option<std::path::PathBuf> {
        pick_active_version_dirs(plugin_root).into_iter().next().map(|(_, p)| p)
    };

    // F6：旧布局（plugin_root/skills/{skill}，无版本目录）——扫描支持它，
    // resolve 也必须支持，否则同一目录「扫描说存在、认领说不存在」。
    // 旧布局下 resolved 就是 plugin_root/skills/{skill} 本身，不再二次拼接 skills
    let has_version_dirs = !pick_active_version_dirs(plugin_root).is_empty();
    if !has_version_dirs {
        let legacy = skills_dir.join(rel_in_skills);
        if legacy.join("SKILL.md").exists() {
            return Ok(legacy);
        }
        return Err(format!("插件已从市场卸载：{}", plugin_root.display()));
    }

    let version_dir: std::path::PathBuf = if is_claude {
        match load_claude_active_versions() {
            Some(active_map) => match active_map.get(&vibe_fs::normalize_path(plugin_root)) {
                Some(active_dir) => active_dir.clone(),
                None => fallback_pick()
                    .ok_or_else(|| format!("插件已从市场卸载：{}", plugin_root.display()))?,
            },
            None => fallback_pick()
                .ok_or_else(|| format!("插件已从市场卸载：{}", plugin_root.display()))?,
        }
    } else {
        fallback_pick().ok_or_else(|| format!("插件已从市场卸载：{}", plugin_root.display()))?
    };

    let resolved = version_dir.join("skills").join(rel_in_skills);
    if !resolved.exists() {
        return Err(format!(
            "插件当前版本中不存在该技能：{}",
            resolved.display()
        ));
    }
    Ok(resolved)
}

/// 检查 Plugin skill 是否有更新
/// 将插件缓存「当前活跃版本」的内容哈希与中心库中的内容哈希比较。
/// `hash_cache`：三份目录的哈希缓存（插件页一次检测要算几十次，无缓存时每次
/// 重扫目录内容；大技能实机单次 4.8s）。
fn check_plugin_update(
    skill_id: &str,
    origin: &crate::models::origin::SkillOrigin,
    checked_at: String,
    hash_cache: &mut crate::utils::hash::HashCache,
) -> Result<SkillUpdateCheck, VibeError> {
    let method = origin.method.clone();

    // Plugin 来源需要有 source_path（plugin cache 中的路径）
    let Some(source_path) = origin.source_path.as_deref() else {
        return Ok(SkillUpdateCheck {
            skill_id: skill_id.to_string(),
            method,
            available: false,
            current_commit: None,
            remote_commit: None,
            checked_at,
            error: Some("Plugin 来源缺少 source_path".to_string()),
        });
    };

    // 解析当前活跃版本（多版本缓存下旧路径可能已被清理或不再是活跃版本）
    let plugin_dir = match resolve_current_plugin_skill_path(Path::new(source_path)) {
        Ok(path) => path,
        Err(message) => {
            warn!(skill = %skill_id, error = %message, "Plugin update check failed");
            return Ok(SkillUpdateCheck {
                skill_id: skill_id.to_string(),
                method,
                available: false,
                current_commit: None,
                remote_commit: None,
                checked_at,
                error: Some(message),
            });
        }
    };

    // 计算 plugin cache 目录的内容哈希
    let plugin_hash = crate::utils::hash::dir_hash_into(hash_cache, &plugin_dir);

    // 获取中心库中的内容哈希
    let vibe_dir = vibe_skills_dir()?;
    let skill_path = vibe_dir.join(skill_id);
    let library_hash = if skill_path.exists() {
        crate::utils::hash::dir_hash_into(hash_cache, &skill_path)
    } else {
        String::new()
    };

    let hash_differs = !plugin_hash.is_empty() && !library_hash.is_empty() && plugin_hash != library_hash;

    // P0：内容哈希不等只是必要条件，还必须有版本方向。
    // 插件缓存副本只在插件版本号变化时重建（官方文档 + 实机），版本号没变时 Claude
    // 自己也不会刷新该缓存，此处的「内容不同」只说明库内内容另有出处（人工同步、
    // 更早的缓存、或已按市场源更新过）。报「有更新」会引导用户点更新，而更新是
    // 清空后从缓存复制 —— 等于把更新的库内容降级覆盖（实机 zentao-bug-analyze）。
    let cache_version = plugin_cache_version(&plugin_dir);
    let library_version = recorded_plugin_version(origin);
    // 市场克隆（git 真值）：缓存因版本号未变而不重建时，克隆里才有新内容。
    // 判定顺序：库内已与克隆一致 → 无更新（缓存陈旧不算更新）；缓存版本更新 → 听缓存的；
    // 否则克隆与库内不同 → 有更新（更新走 update_plugin_skill 的克隆回退）。
    let clone = plugin_clone_skill(Path::new(source_path));
    let clone_hash = clone
        .as_ref()
        .map(|(dir, _)| crate::utils::hash::dir_hash_into(hash_cache, dir))
        .filter(|hash| !hash.is_empty());
    let library_matches_clone = clone_hash
        .as_deref()
        .is_some_and(|hash| !library_hash.is_empty() && hash == library_hash);
    let cache_is_newer = match (cache_version.as_deref(), library_version.as_deref()) {
        (Some(cache), Some(library)) => {
            compare_plugin_versions(cache, library) == Some(std::cmp::Ordering::Greater)
        }
        _ => false,
    };
    let (available, error) = if !hash_differs {
        (false, None)
    } else if library_matches_clone && !cache_is_newer {
        (false, None)
    } else if cache_is_newer {
        (true, None)
    } else if let Some((_, clone_version)) = clone.as_ref() {
        match (clone_version.as_deref(), library_version.as_deref()) {
            (Some(clone_v), Some(library_v))
                if compare_plugin_versions(clone_v, library_v)
                    == Some(std::cmp::Ordering::Less) =>
            {
                (
                    false,
                    Some(format!(
                        "市场克隆版本 {} 低于库内记录版本 {}，按克隆更新会造成降级，已跳过（未改动库内内容）。{}",
                        clone_v,
                        library_v,
                        plugin_cache_rebuild_hint()
                    )),
                )
            }
            _ => (true, None),
        }
    } else {
        match (cache_version.as_deref(), library_version.as_deref()) {
            (Some(cache), Some(library)) => match compare_plugin_versions(cache, library) {
                // 缓存版本更旧：以缓存覆盖库是降级
                Some(std::cmp::Ordering::Less) => (
                    false,
                    Some(format!(
                        "插件缓存版本 {} 低于库内记录版本 {}，按缓存更新会造成降级，已跳过（未改动库内内容）。{}",
                        cache,
                        library,
                        plugin_cache_rebuild_hint()
                    )),
                ),
                // 版本号未变：官方更新也不会重建该缓存，内容差异无法判方向
                Some(std::cmp::Ordering::Equal) => (
                    false,
                    Some(format!(
                        "插件版本号未变更（{}），插件缓存不会重建：库内内容与缓存不一致且新旧方向不明，已不判定为「有更新」以免用旧缓存覆盖库内内容。{}",
                        cache,
                        plugin_cache_rebuild_hint()
                    )),
                ),
                _ => (true, None),
            },
            // 无基线/不可比：沿用既有行为（哈希不同即有更新）
            _ => (true, None),
        }
    };

    Ok(SkillUpdateCheck {
        skill_id: skill_id.to_string(),
        method,
        available,
        current_commit: if library_hash.is_empty() { None } else { Some(library_hash) },
        remote_commit: if plugin_hash.is_empty() { None } else { Some(plugin_hash) },
        checked_at,
        error,
    })
}

/// 更新 Plugin skill
/// 解析插件缓存中的当前活跃版本，将最新文件复制到中心库；
/// 同时把 origin 的 source_path/version 刷新为实际使用的版本目录。
fn update_plugin_skill(
    skill_path: &Path,
    skill_id: &str,
    origin: &mut crate::models::origin::SkillOrigin,
) -> Result<(), VibeError> {
    let Some(recorded_path) = origin.source_path.clone() else {
        return Err(VibeError::Path(format!(
            "Skill {} 缺少 Plugin 来源路径，无法更新",
            skill_id
        )));
    };

    // 重新解析活跃版本：多版本缓存下记录的路径可能已被清理或被新版本取代
    let cache_source = resolve_current_plugin_skill_path(Path::new(&recorded_path))
        .map_err(VibeError::Path)?;

    // P0 护栏：缓存副本只在插件版本号变化时重建，因此「缓存版本不高于库内记录版本」
    // 时以缓存覆盖库 = 降级（实机 zentao-bug-analyze：库内已是市场源的新内容，缓存
    // 停在 1.3.0 旧内容，更新会把新 SKILL.md 与 references/ 抹掉）。
    // 必须在本目录被清空之前拦截 —— 一旦清空就无可挽回。
    let cache_version = plugin_cache_version(&cache_source);
    let library_version = recorded_plugin_version(origin);
    let library_hash = if skill_path.exists() {
        crate::utils::hash::dir_hash(skill_path)
    } else {
        String::new()
    };
    let cache_hash = crate::utils::hash::dir_hash(&cache_source);
    let blocked_reason: Option<String> =
        if let (Some(cache), Some(library)) = (cache_version.as_deref(), library_version.as_deref()) {
            match compare_plugin_versions(cache, library) {
                Some(std::cmp::Ordering::Less) => Some(format!(
                    "插件缓存版本 {} 低于库内记录版本 {}，按缓存更新会造成降级",
                    cache, library
                )),
                // 版本号未变 → 官方更新也不会刷新该缓存。两侧内容一致时更新是幂等的
                // 空操作，仍可执行；内容不一致说明缓存停在旧内容 → 交由市场克隆回退。
                Some(std::cmp::Ordering::Equal)
                    if !library_hash.is_empty() && library_hash != cache_hash =>
                {
                    Some(format!(
                        "插件版本号未变更（{}），插件缓存不会重建：库内内容与缓存不一致且方向不明",
                        cache
                    ))
                }
                _ => None,
            }
        } else {
            None
        };

    // 回退：市场克隆（官方 CLI 维护的市场 git 副本）。缓存因版本号未变而不重建时，
    // 克隆 `git pull` 后才是市场最新内容，从克隆复制既满足「方向正确」也能真正升级。
    let clone = plugin_clone_skill(Path::new(&recorded_path));
    let mut clone_version: Option<String> = None;
    let mut from_clone = false;
    let resolved_source = match blocked_reason {
        None => cache_source,
        Some(reason) => match clone {
            Some((clone_dir, version)) => {
                let clone_hash = crate::utils::hash::dir_hash(&clone_dir);
                if clone_hash.is_empty() || clone_hash == library_hash {
                    // 克隆与库内一致 → 已经是最新内容，幂等返回（不清空、不复制）
                    origin.last_checked_at = Some(datetime::chrono_now());
                    write_skill_origin(skill_path, origin)?;
                    return Ok(());
                }
                warn!(
                    skill = %skill_id,
                    reason = %reason,
                    clone = %clone_dir.display(),
                    "Plugin cache blocked the update; falling back to marketplace clone"
                );
                clone_version = version;
                from_clone = true;
                clone_dir
            }
            None => {
                return Err(VibeError::Path(format!(
                    "{}，已中止（库内内容未改动）；且未找到市场克隆副本可用于更新。{}",
                    reason,
                    plugin_cache_rebuild_hint()
                )));
            }
        },
    };

    // 清空中心库内容并复制最新文件
    if vibe_fs::is_link(skill_path) {
        vibe_fs::remove_symlink(skill_path)?;
    } else if skill_path.exists() {
        vibe_fs::clear_skill_dir_contents(skill_path)?;
    }

    copy_skill_dir_all(&resolved_source, skill_path)?;

    if from_clone {
        // source_path 仍保持缓存形态（身份解析依赖 cache/{marketplace}/{plugin} 段），
        // 只把版本号刷新为克隆内插件版本，让方向判定继续可用。
        if clone_version.is_some() {
            origin.version = clone_version;
        }
    } else {
        // 刷新溯源：指向实际使用的版本目录
        origin.source_path = Some(resolved_source.to_string_lossy().to_string());
        origin.version =
            plugin_version_dir_name(&resolved_source).or_else(|| origin.version.clone());
    }
    origin.last_checked_at = Some(datetime::chrono_now());
    write_skill_origin(skill_path, origin)?;

    Ok(())
}

/// 批量更新同一 marketplace 的所有 plugin skills
/// 当一个 plugin 更新时，同一来源的其他 plugin 也会被更新
/// 市场批量更新里，单个已认领技能的更新动作派发。
/// 语义与该行的「有更新」判定同源（都看库内溯源）：
/// - method=marketplace → 从插件缓存复制当前活跃版本；
/// - 其余（git / 命令 / 本地目录）→ 走库内「更新」同一实现（引用安装的
///   monorepo 技能，其市场源就是那个 git 仓库，pull 才是它的更新方式）。
fn update_adopted_skill_from_marketplace(
    skill_path: &Path,
    skill_id: &str,
    origin: &crate::models::origin::SkillOrigin,
) -> Result<(), VibeError> {
    if normalize_source_method(&origin.method) == SOURCE_METHOD_MARKETPLACE {
        let mut plugin_origin = origin.clone();
        update_plugin_skill(skill_path, skill_id, &mut plugin_origin)
    } else {
        apply_skill_update(skill_path, skill_id, false)
    }
}

#[tauri::command]
pub async fn update_plugin_skills_from_marketplace(marketplace: String) -> Result<Vec<String>, VibeError> {
    tauri::async_runtime::spawn_blocking(move || update_plugin_skills_from_marketplace_sync(marketplace))
        .await
        .map_err(|error| VibeError::Path(format!("update_plugin_skills_from_marketplace task failed: {}", error)))?
}

fn update_plugin_skills_from_marketplace_sync(marketplace: String) -> Result<Vec<String>, VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    // 枚举口径与插件页一致：该市场缓存目录下出现过的技能。
    // 旧实现从 list_skills_sync 的溯源里只找 method==marketplace 且 source_path 命中该市场的项，
    // 于是「从 monorepo git 源引用安装」的行（如 java-thread-audit）被静默跳过：
    // 页面显示「有更新」、点「更新此市场」返回 0 个却提示成功，徽章永远不消失。
    let plugin_skills = list_plugin_skills_sync()?;
    let needle = format!("/cache/{}/", marketplace);
    let mut updated_ids = Vec::new();

    let marketplace_skills: Vec<&Skill> = plugin_skills
        .iter()
        .filter(|s| {
            s.sources
                .iter()
                .any(|source| source.path.replace('\\', "/").contains(&needle))
        })
        .collect();

    for skill in marketplace_skills {
        if !skill.adopted {
            // 未认领（中心库无副本）→ 没有可更新的对象
            continue;
        }
        let skill_path = vibe_dir.join(&skill.id);
        let Some(library_origin) = read_skill_origin(&skill_path) else {
            // 无溯源（手工放入的目录）→ 无法判定来源，保持原样
            continue;
        };

        // F：只有「真的有更新」才值得快照+复制。插件市场行在当前活跃版本/克隆上
        // 判一次即可——否则点一次「更新市场」会把每个已认领技能整目录快照进 trash
        // 再原样复制一遍（实机 custom-wps365-doc 单技能 25MB）。
        // 其它来源方法（git/命令）保持原行为：它们的更新成本在远端，不在本地复制。
        if normalize_source_method(&library_origin.method) == SOURCE_METHOD_MARKETPLACE {
            match check_skill_update_for_origin(&skill.id, &library_origin, datetime::chrono_now()) {
                // 「无更新」是正常跳过；检测本身失败（Err）不阻断更新流程，按原行为继续
                Ok(check) if !check.available => continue,
                _ => {}
            }
        }

        // H5：批量市场更新同样先快照后记账，保证可撤销
        let pre_snapshot = if skill_path.is_dir() && !vibe_fs::is_link(&skill_path) {
            snapshot_pre_update(&vibe_dir, &skill_path, &skill.id).ok()
        } else {
            None
        };
        // 按技能自身来源派发（与页面「有更新」判定同源）
        let applied = update_adopted_skill_from_marketplace(&skill_path, &skill.id, &library_origin);
        match applied {
            Ok(()) => {
                if let Some(snapshot) = pre_snapshot {
                    if let Err(e) = record_action_with_source(
                        HistoryAction::Update,
                        &skill.id,
                        None,
                        None,
                        Some("update"),
                        Some(snapshot.to_string_lossy().as_ref()),
                    ) {
                        warn!("Failed to record Update action: {}", e);
                    }
                }
                updated_ids.push(skill.id.clone());
            }
            Err(e) => {
                if let Some(snapshot) = pre_snapshot {
                    let _ = fs::remove_dir_all(snapshot);
                }
                warn!(skill = %skill.id, error = %e, "Plugin skill update failed");
            }
        }
    }

    Ok(updated_ids)
}

/// 单个厂商的市场克隆同步结果（前端 toast / 明细用）
#[derive(Debug, Clone, serde::Serialize)]
pub struct PluginMarketplaceSync {
    pub marketplace: String,
    pub vendor: String,
    pub path: Option<String>,
    pub updated: bool,
    /// 归一化后的同步结果（前端只把 "failed" 当失败，不再嗅探 message 文本）：
    /// "updated" 拉到新提交 / "up_to_date" 已最新 / "skipped" 本地来源市场（无 git
    /// 克隆可拉，不是失败）/ "failed" 拉取失败（原因见 message）。
    /// 老后端无该字段时前端按 `updated` 兜底。
    pub status: String,
    pub before_commit: Option<String>,
    pub after_commit: Option<String>,
    pub message: String,
}

/// 同步插件市场克隆：对本地克隆执行 `git pull --ff-only --no-rebase`。
///
/// 存在的理由：官方缓存只在插件版本号变化时重建（版本号不变 = 缓存永不刷新），
/// 市场克隆才是能自主拉新的内容来源。用户「同步市场」→ 拉取克隆 → 再从克隆更新。
#[tauri::command]
pub async fn sync_plugin_marketplace(
    marketplace: String,
) -> Result<Vec<PluginMarketplaceSync>, VibeError> {
    tauri::async_runtime::spawn_blocking(move || sync_plugin_marketplace_sync(marketplace))
        .await
        .map_err(|error| VibeError::Path(format!("sync_plugin_marketplace task failed: {}", error)))?
}

fn sync_plugin_marketplace_sync(
    marketplace: String,
) -> Result<Vec<PluginMarketplaceSync>, VibeError> {
    if !is_plain_plugin_name(&marketplace) {
        return Err(VibeError::Path(
            "sync_plugin_marketplace 仅接受纯市场名".to_string(),
        ));
    }
    let mut results = Vec::new();
    for vendor in ["claude", "codex"] {
        if let Some(root) = marketplace_clone_root(vendor, &marketplace) {
            results.push(sync_marketplace_clone(vendor, &marketplace, &root));
        }
    }
    if !results.is_empty() {
        return Ok(results);
    }
    // 没有任何克隆：本地来源市场（Codex `source_type="local"` 指向本地目录）本来
    // 就没有 git 克隆可拉。旧实现一律 Err，前端五步流程第①步记 firstFailure，
    // 用户看到「未找到本地克隆」的误报。只要该厂商有该市场的记录就按「无需拉取」
    // 返回 skipped；完全查无此市场才报错（保留原错误文案）。
    if let Some(vendor) = ["claude", "codex"]
        .into_iter()
        .find(|vendor| vendor_has_marketplace(vendor, &marketplace))
    {
        return Ok(vec![PluginMarketplaceSync {
            marketplace: marketplace.clone(),
            vendor: vendor.to_string(),
            path: None,
            updated: false,
            status: "skipped".to_string(),
            before_commit: None,
            after_commit: None,
            message: "该市场为本地来源（无 git 克隆），无需拉取".to_string(),
        }]);
    }
    Err(VibeError::Path(format!(
        "未找到市场「{}」的本地克隆（Claude: ~/.claude/plugins/marketplaces/{}）",
        marketplace, marketplace
    )))
}

/// 对单个厂商的市场克隆执行 `git pull --ff-only --no-rebase` 并把结果归入
/// updated / up_to_date / failed 三态。
fn sync_marketplace_clone(vendor: &str, marketplace: &str, root: &Path) -> PluginMarketplaceSync {
    let before_commit = git_output(root, &["rev-parse", "--short", "HEAD"]);
    let pull = git_pull_ff_only(root);
    let after_commit = git_output(root, &["rev-parse", "--short", "HEAD"]);
    let (updated, status, message) = match pull {
        Ok(()) if before_commit == after_commit => (false, "up_to_date", "已是最新".to_string()),
        Ok(()) => (
            true,
            "updated",
            format!(
                "已更新 {} → {}",
                before_commit.clone().unwrap_or_default(),
                after_commit.clone().unwrap_or_default()
            ),
        ),
        Err(error) => (false, "failed", format!("拉取失败：{}", error)),
    };
    PluginMarketplaceSync {
        marketplace: marketplace.to_string(),
        vendor: vendor.to_string(),
        path: Some(root.to_string_lossy().to_string()),
        updated,
        status: status.to_string(),
        before_commit,
        after_commit,
        message,
    }
}

/// 市场升级的单步结果（失败也进 steps，前端按行展示明细）
#[derive(Debug, Clone, serde::Serialize)]
pub struct MarketplaceUpgradeStep {
    /// 厂商：claude / codex
    pub vendor: String,
    /// 命令目标：marketplace:{市场} / {插件}@{市场} / installed-plugins
    pub target: String,
    pub ok: bool,
    /// 截断到约 500 字符的 stdout/stderr 摘要（失败原因可读）
    pub message: String,
}

/// 市场批量升级报告
#[derive(Debug, Clone, serde::Serialize)]
pub struct MarketplaceUpgradeReport {
    pub marketplace: String,
    pub steps: Vec<MarketplaceUpgradeStep>,
    /// 形如 "wps-docs@r-d-center"
    pub upgraded_plugins: Vec<String>,
    /// 找不到可执行文件的厂商，形如 ["claude"]
    pub cli_missing: Vec<String>,
}

/// 官方 CLI 单条命令超时。与 git pull 同口径：网络/安装动作不允许无限挂起。
const CLI_UPGRADE_TIMEOUT: Duration = Duration::from_secs(120);
/// step.message 截断长度
const CLI_MESSAGE_LIMIT: usize = 500;
/// 测试注入点：优先于 PATH 发现（GUI 进程 PATH 常常不含 nvm 目录）
const CLI_ENV_CLAUDE: &str = "QS_VIBE_CLAUDE_BIN";
const CLI_ENV_CODEX: &str = "QS_VIBE_CODEX_BIN";

/// 在程序内升级某个插件市场的已安装插件：调用官方 claude/codex CLI，
/// 而不是自己改写它们的缓存/installed_plugins.json。
///
/// 存在的理由：插件缓存与「已安装插件」的权威状态都归官方 CLI 管，本工具只做只读镜像；
/// 此前用户必须离开 App 去 CLI 里升级市场，再回来点技能更新。
#[tauri::command]
pub async fn upgrade_marketplace_plugins(
    marketplace: String,
) -> Result<MarketplaceUpgradeReport, VibeError> {
    tauri::async_runtime::spawn_blocking(move || upgrade_marketplace_plugins_sync(marketplace))
        .await
        .map_err(|error| {
            VibeError::Path(format!(
                "upgrade_marketplace_plugins task failed: {}",
                error
            ))
        })?
}

fn upgrade_marketplace_plugins_sync(
    marketplace: String,
) -> Result<MarketplaceUpgradeReport, VibeError> {
    if !is_plain_plugin_name(&marketplace) {
        return Err(VibeError::Path(
            "upgrade_marketplace_plugins 仅接受纯市场名".to_string(),
        ));
    }
    // 厂商归属判定在起线程前完成：它读配置/清单文件，决定要不要 spawn
    let has_claude = vendor_has_marketplace("claude", &marketplace);
    let has_codex = vendor_has_marketplace("codex", &marketplace);
    if !has_claude && !has_codex {
        return Err(VibeError::Path(format!(
            "未找到市场「{}」的本地记录（Claude: ~/.claude/plugins/marketplaces/{}）",
            marketplace, marketplace
        )));
    }
    let mut report = MarketplaceUpgradeReport {
        marketplace: marketplace.clone(),
        steps: Vec::new(),
        upgraded_plugins: Vec::new(),
        cli_missing: Vec::new(),
    };
    // 两个厂商各跑官方 CLI（网络 + 安装），互不依赖：串行要等两份耗时叠加。
    // merge 顺序固定 claude→codex（join 顺序），steps 不随线程完成先后抖动。
    std::thread::scope(|scope| {
        let claude = has_claude.then(|| {
            let market = marketplace.clone();
            scope.spawn(move || upgrade_claude_marketplace(&market))
        });
        let codex = has_codex.then(|| {
            let market = marketplace.clone();
            scope.spawn(move || upgrade_codex_marketplace(&market))
        });
        for handle in [claude, codex] {
            let Some(handle) = handle else {
                continue;
            };
            match handle.join() {
                Ok(part) => merge_marketplace_upgrade_report(&mut report, part),
                Err(_) => warn!("Marketplace upgrade worker panicked"),
            }
        }
    });
    Ok(report)
}

/// 把单厂商的子报告并入总报告（顺序由调用方保证）
fn merge_marketplace_upgrade_report(
    into: &mut MarketplaceUpgradeReport,
    part: MarketplaceUpgradeReport,
) {
    into.steps.extend(part.steps);
    for plugin in part.upgraded_plugins {
        push_upgraded_plugin(into, plugin);
    }
    for vendor in part.cli_missing {
        if !into.cli_missing.iter().any(|existing| existing == &vendor) {
            into.cli_missing.push(vendor);
        }
    }
}

/// 市场索引刷新步：git 来源才调用官方 CLI；本地来源市场没有远程索引可拉，
/// 调用必失败（Codex 实测 "not configured as a Git marketplace"），改为成功跳过步。
fn push_marketplace_refresh(
    report: &mut MarketplaceUpgradeReport,
    vendor: &str,
    marketplace: &str,
    refresh: impl FnOnce() -> CliRunOutcome,
) {
    if marketplace_source_kind(vendor, marketplace) == "local" {
        push_marketplace_step(
            report,
            vendor,
            format!("marketplace:{}", marketplace),
            true,
            format!(
                "本地市场（source_type={}），无远程索引可拉取，跳过市场刷新",
                marketplace_source(vendor, marketplace)
                    .as_deref()
                    .unwrap_or("local")
            ),
        );
        return;
    }
    let outcome = refresh();
    push_cli_command_step(
        report,
        vendor,
        format!("marketplace:{}", marketplace),
        &outcome,
    );
}

/// 该厂商是否安装了该市场（决定要不要调用它的 CLI）。
///
/// 主口径是 `marketplace_clone_root`，但它不够：Codex 的 git 市场快照落在
/// `{CODEX_HOME}/.tmp/marketplaces/{市场}`（官方实现细节，不在 plugins/marketplaces 下），
/// 从本地路径添加的市场也可能没有克隆。故再补只读证据：该厂商已安装插件名单里有
/// `{plugin}@{市场}`，或 Codex config.toml 里有 `[marketplaces.{市场}]` 段。
/// 反之只按克隆判定会让本机 Codex 侧的升级整条静默跳过。
fn vendor_has_marketplace(vendor: &str, marketplace: &str) -> bool {
    if marketplace_clone_root(vendor, marketplace).is_some() {
        return true;
    }
    if vendor == "codex" {
        let (marketplaces, plugin_keys) = codex_config_marketplaces_and_plugins();
        marketplaces.iter().any(|name| name == marketplace)
            || plugin_keys
                .iter()
                .any(|key| key.split_once('@').map(|(_, m)| m == marketplace).unwrap_or(false))
    } else {
        // known_marketplaces.json 里登记过该市场（哪怕还没装插件、克隆还没建）也算有记录
        marketplace_source("claude", marketplace).is_some()
            || claude_installed_plugins_for_marketplace(marketplace)
                .map(|installs| !installs.is_empty())
                .unwrap_or(false)
    }
}

/// 市场来源的原始声明：Codex 取 `config.toml` 的 `[marketplaces.{市场}].source_type`
/// （"git" / "local"），Claude 取 `plugins/known_marketplaces.json` 的
/// `[{市场}].source.source`（"github" / "git" / "url" / "local" / "directory"）。
/// 返回 None = 该厂商没有该市场的记录。
fn marketplace_source(vendor: &str, marketplace: &str) -> Option<String> {
    if !is_plain_plugin_name(marketplace) {
        return None;
    }
    if vendor == "codex" {
        let home = codex_config_home()?;
        let content = fs::read_to_string(home.join("config.toml")).ok()?;
        let config = toml::from_str::<toml::Value>(&content).ok()?;
        let source = config
            .get("marketplaces")?
            .get(marketplace)?
            .get("source_type")?
            .as_str()?
            .trim()
            .to_string();
        return (!source.is_empty()).then_some(source);
    }
    let home = claude_config_home()?;
    let content = fs::read_to_string(home.join("plugins").join("known_marketplaces.json")).ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&content).ok()?;
    let source = parsed.get(marketplace)?.get("source")?;
    // 两种历史形态：{"source": {"source": "github"}} 与 {"source": "local"}
    let value = source
        .as_str()
        .or_else(|| source.get("source").and_then(|value| value.as_str()))?
        .trim()
        .to_string();
    (!value.is_empty()).then_some(value)
}

/// 归一化市场来源类型：git（有远程可拉）| local（本地目录，无远程索引）| unknown。
///
/// 用途：本地来源市场对 `plugin marketplace update/upgrade` 必然失败
/// （Codex 实测 "not configured as a Git marketplace"），调用它只会多出一条
/// ok=false 的 step；按来源类型跳过这个刷新步，逐插件安装/更新照常。
fn marketplace_source_kind(vendor: &str, marketplace: &str) -> &'static str {
    match marketplace_source(vendor, marketplace).as_deref() {
        Some("git") | Some("github") | Some("url") | Some("git-url") => "git",
        Some("local") | Some("directory") => "local",
        _ => "unknown",
    }
}

/// Claude 的 `installed_plugins.json` 里属于某市场的一条安装记录。
struct ClaudePluginInstall {
    plugin: String,
    /// 安装作用域 user/project/local/managed；官方 CLI 升级时必须按作用域指定
    scope: String,
}

/// 读取 Claude `installed_plugins.json`（尊重 `CLAUDE_CONFIG_DIR`），
/// 枚举 `{plugin}@{marketplace}` 的安装记录。
///
/// 返回 None 表示文件缺失/无法解析（调用方给「无记录」提示），
/// 返回 Some(vec) 且为空表示文件可读但该市场没有已安装插件。
fn claude_installed_plugins_for_marketplace(
    marketplace: &str,
) -> Option<Vec<ClaudePluginInstall>> {
    let claude_home = claude_config_home()?;
    let path = claude_home.join("plugins").join("installed_plugins.json");
    let content = fs::read_to_string(path).ok()?;
    let parsed: ClaudeInstalledPluginsFile = serde_json::from_str(&content).ok()?;
    let mut installs: Vec<ClaudePluginInstall> = Vec::new();
    for (key, entries) in &parsed.plugins {
        let Some((plugin, market)) = key.split_once('@') else {
            continue;
        };
        if market != marketplace || !is_plain_plugin_name(plugin) {
            continue;
        }
        // 无条目记录时按官方缺省作用域（user）更新一次
        if entries.is_empty() {
            installs.push(ClaudePluginInstall {
                plugin: plugin.to_string(),
                scope: "user".to_string(),
            });
            continue;
        }
        for entry in entries {
            let scope = entry.scope.trim();
            let scope = if scope.is_empty() { "user" } else { scope };
            if installs
                .iter()
                .any(|existing| existing.plugin == plugin && existing.scope == scope)
            {
                continue;
            }
            installs.push(ClaudePluginInstall {
                plugin: plugin.to_string(),
                scope: scope.to_string(),
            });
        }
    }
    // 顺序稳定：前端明细不会因 JSON 对象无序迭代而抖动
    installs.sort_by(|a, b| a.plugin.cmp(&b.plugin).then(a.scope.cmp(&b.scope)));
    Some(installs)
}

/// 升级 Claude 侧该市场的插件：先刷新市场，再逐个 `plugin update <plugin> -s <scope>`。
fn upgrade_claude_marketplace(marketplace: &str) -> MarketplaceUpgradeReport {
    let mut report = MarketplaceUpgradeReport {
        marketplace: marketplace.to_string(),
        steps: Vec::new(),
        upgraded_plugins: Vec::new(),
        cli_missing: Vec::new(),
    };
    let Some(bin) = find_vendor_cli("claude") else {
        push_cli_missing_step(&mut report, "claude", marketplace);
        return report;
    };
    // 1. 刷新市场索引/克隆（git 来源才有远程可拉；本地来源市场跳过）
    push_marketplace_refresh(&mut report, "claude", marketplace, || {
        run_cli_command(
            &bin,
            &["plugin", "marketplace", "update", marketplace],
            "claude",
        )
    });

    // 2. 逐个升级该市场的已安装插件。刷新失败不中止后续步骤：
    //    单步失败由 steps 表达（任务约定），用户仍可能已装好插件、只需本地更新。
    let Some(installs) = claude_installed_plugins_for_marketplace(marketplace) else {
        push_marketplace_step(
            &mut report,
            "claude",
            marketplace.to_string(),
            true,
            "未找到 installed_plugins.json，仅刷新市场（无法枚举已安装插件）",
        );
        return report;
    };
    if installs.is_empty() {
        push_marketplace_step(
            &mut report,
            "claude",
            marketplace.to_string(),
            true,
            "该市场没有已安装插件，仅刷新市场索引",
        );
        return report;
    }
    for install in installs {
        let selector = format!("{}@{}", install.plugin, marketplace);
        let outcome = run_cli_command(
            &bin,
            &["plugin", "update", &install.plugin, "-s", &install.scope],
            "claude",
        );
        push_cli_command_step(&mut report, "claude", selector.clone(), &outcome);
        if outcome.ok {
            push_upgraded_plugin(&mut report, selector);
        }
    }
    report
}

/// 升级 Codex 侧该市场的插件：先 `plugin marketplace upgrade`，
/// 再对该市场已安装的每个插件执行 `plugin add <plugin>@<marketplace>`（装/升级同语义）。
fn upgrade_codex_marketplace(marketplace: &str) -> MarketplaceUpgradeReport {
    let mut report = MarketplaceUpgradeReport {
        marketplace: marketplace.to_string(),
        steps: Vec::new(),
        upgraded_plugins: Vec::new(),
        cli_missing: Vec::new(),
    };
    let Some(bin) = find_vendor_cli("codex") else {
        push_cli_missing_step(&mut report, "codex", marketplace);
        return report;
    };
    // 1. 刷新市场快照：本地来源市场（source_type=local）没有远程 git，跳过
    push_marketplace_refresh(&mut report, "codex", marketplace, || {
        run_cli_command(
            &bin,
            &["plugin", "marketplace", "upgrade", marketplace, "--json"],
            "codex",
        )
    });

    // 已安装插件名单：优先 CLI 的机器可读清单（权威），失败退回 config.toml，
    // 避免 CLI 版本不支持 --json 时完全失明。
    let list = run_cli_command(&bin, &["plugin", "list", "--json"], "codex");
    let mut plugins = Vec::new();
    if list.ok {
        plugins = parse_codex_installed_plugins(&list.stdout, marketplace).unwrap_or_default();
        push_marketplace_step(
            &mut report,
            "codex",
            "installed-plugins".to_string(),
            true,
            format!("发现 {} 个已安装插件", plugins.len()),
        );
    } else {
        push_cli_command_step(&mut report, "codex", "installed-plugins".to_string(), &list);
    }
    if plugins.is_empty() {
        plugins = codex_installed_plugins_from_config(marketplace);
    }
    if plugins.is_empty() {
        push_marketplace_step(
            &mut report,
            "codex",
            marketplace.to_string(),
            true,
            "该市场没有已安装插件，仅刷新市场快照",
        );
        return report;
    }
    for plugin in plugins {
        let selector = format!("{}@{}", plugin, marketplace);
        let outcome = run_cli_command(&bin, &["plugin", "add", &selector], "codex");
        push_cli_command_step(&mut report, "codex", selector.clone(), &outcome);
        if outcome.ok {
            push_upgraded_plugin(&mut report, selector);
        }
    }
    report
}

/// `codex plugin list --json` 的输出。注意该清单是「市场快照里可见的插件」，
/// 含**未安装**的候选，必须同时过滤 marketplaceName 与 installed，
/// 否则会把市场里所有可选插件都装一遍。
#[derive(serde::Deserialize)]
struct CodexPluginListOutput {
    #[serde(default)]
    installed: Vec<CodexPluginListEntry>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexPluginListEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    marketplace_name: String,
    /// 缺省 false：老版本 CLI 若没有该字段，宁可回退 config.toml，
    /// 也不能把「市场里可用但未安装」的插件当成已安装顺手装上
    #[serde(default)]
    installed: bool,
}

/// 解析 `codex plugin list --json`，返回该市场已安装的插件名（排序去重）。
fn parse_codex_installed_plugins(stdout: &str, marketplace: &str) -> Option<Vec<String>> {
    let parsed: CodexPluginListOutput = serde_json::from_str(stdout).ok()?;
    let mut plugins: Vec<String> = parsed
        .installed
        .into_iter()
        .filter(|entry| {
            entry.installed
                && entry.marketplace_name == marketplace
                && is_plain_plugin_name(&entry.name)
        })
        .map(|entry| entry.name)
        .collect();
    plugins.sort();
    plugins.dedup();
    Some(plugins)
}

/// 只读解析 Codex `config.toml`：返回（声明的市场名, 已安装插件键 `p@m`）。
/// 用于市场归属判定与 `plugin list --json` 不可用时的枚举兜底。
fn codex_config_marketplaces_and_plugins() -> (Vec<String>, Vec<String>) {
    let Some(home) = codex_config_home() else {
        return (Vec::new(), Vec::new());
    };
    let Ok(content) = fs::read_to_string(home.join("config.toml")) else {
        return (Vec::new(), Vec::new());
    };
    let Ok(config) = toml::from_str::<toml::Value>(&content) else {
        return (Vec::new(), Vec::new());
    };
    let marketplaces = config
        .get("marketplaces")
        .and_then(|value| value.as_table())
        .map(|table| table.keys().cloned().collect())
        .unwrap_or_default();
    let plugins = config
        .get("plugins")
        .and_then(|value| value.as_table())
        .map(|table| table.keys().cloned().collect())
        .unwrap_or_default();
    (marketplaces, plugins)
}

/// 从 Codex config.toml 的 `[plugins."p@m"]` 键枚举该市场已安装插件（排序去重）。
fn codex_installed_plugins_from_config(marketplace: &str) -> Vec<String> {
    let (_, plugin_keys) = codex_config_marketplaces_and_plugins();
    let mut plugins: Vec<String> = plugin_keys
        .iter()
        .filter_map(|key| key.split_once('@'))
        .filter(|(plugin, market)| *market == marketplace && is_plain_plugin_name(plugin))
        .map(|(plugin, _)| plugin.to_string())
        .collect();
    plugins.sort();
    plugins.dedup();
    plugins
}

/// 官方 CLI 可执行文件发现：环境变量（测试注入/自定义安装）> PATH > 常见安装位置。
///
/// 必须自己做发现：GUI 启动的 Tauri 进程 PATH 往往只有 /usr/bin:/bin:/usr/sbin:/sbin，
/// 而 claude/codex 通常由 npm/nvm 装在 node 目录下
/// （本机实测 /Users/macos/.nvm/versions/node/v24.16.0/bin/claude）。
fn find_vendor_cli(vendor: &str) -> Option<PathBuf> {
    let env_key = if vendor == "codex" {
        CLI_ENV_CODEX
    } else {
        CLI_ENV_CLAUDE
    };
    // 环境变量一旦设置即为权威：测试注入不存在的路径时不能回退去扫真实家目录，
    // 否则「CLI 缺失」用例会命中开发机上的真 CLI。
    if let Some(raw) = std::env::var_os(env_key) {
        let path = PathBuf::from(raw);
        return is_executable_file(&path).then_some(path);
    }
    for dir in cli_search_dirs() {
        for name in cli_binary_names(vendor) {
            let candidate = dir.join(&name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// CLI 搜索目录：PATH 优先，其次常见全局安装位置与 node 版本管理器。
fn cli_search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".bun").join("bin"));
        dirs.push(home.join(".volta").join("bin"));
        // nvm：{home}/.nvm/versions/node/{版本}/bin
        dirs.extend(node_manager_bin_dirs(
            &home.join(".nvm").join("versions").join("node"),
            &[],
        ));
        // fnm（macOS）：{home}/Library/Application Support/fnm/node-versions/{版本}/installation/bin
        dirs.extend(node_manager_bin_dirs(
            &home
                .join("Library")
                .join("Application Support")
                .join("fnm")
                .join("node-versions"),
            &["installation"],
        ));
        // fnm（Linux/Windows）：{home}/.local/share/fnm/node-versions/{版本}/installation/bin
        dirs.extend(node_manager_bin_dirs(
            &home
                .join(".local")
                .join("share")
                .join("fnm")
                .join("node-versions"),
            &["installation"],
        ));
    }
    dirs.push(PathBuf::from("/usr/local/bin"));
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("npm"));
    }
    dirs
}

/// 枚举 node 版本管理器下的 bin 目录（nvm 直接 `{版本}/bin`，fnm 多一层 installation）。
/// 版本目录按名字倒序，新版本优先，但不要求语义化排序——命中任意一个即可。
fn node_manager_bin_dirs(root: &Path, suffix: &[&str]) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut versions: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    versions.sort();
    versions.reverse();
    versions
        .into_iter()
        .map(|mut dir| {
            for segment in suffix {
                dir = dir.join(segment);
            }
            dir.join("bin")
        })
        .collect()
}

/// Windows 的 npm 全局 CLI 是 .cmd 包装器（另有 .exe 分发形态），需依次尝试。
fn cli_binary_names(vendor: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![
            format!("{}.cmd", vendor),
            format!("{}.exe", vendor),
            vendor.to_string(),
        ]
    } else {
        vec![vendor.to_string()]
    }
}

/// 可执行文件校验：Unix 要求可执行位（避免把同名普通文件当 CLI 执行），
/// Windows 只要求是文件（.cmd/.exe 无 Unix 可执行位语义）。
fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// 官方 CLI 单条命令的执行结果（不抛错：失败由调用方记 step）
struct CliRunOutcome {
    ok: bool,
    /// 截断后的可读摘要
    message: String,
    /// 原始 stdout（`--json` 命令解析用）
    stdout: String,
}

/// 执行官方 CLI 子命令：stdin=null 保证非交互（否则 CLI 在非 TTY 下等确认），
/// stdout/stderr 排空防管道死锁，单条 120s 超时。
///
/// 不传 `-y/--yes`：市场若声明了安装命令，官方 CLI 会要求人工确认；本工具不替用户
/// 默认接受第三方命令，失败按 step 上报，让用户在终端里确认。
fn run_cli_command(bin: &Path, args: &[&str], vendor: &str) -> CliRunOutcome {
    let started = Instant::now();
    let mut command = Command::new(bin);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    tracing::info!(vendor, cli = %bin.display(), args = ?args, "Running plugin marketplace CLI");
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            tracing::warn!(vendor, cli = %bin.display(), error = %error, "Plugin marketplace CLI could not start");
            return CliRunOutcome {
                ok: false,
                message: format!("无法启动 {} CLI（{}）：{}", vendor, bin.display(), error),
                stdout: String::new(),
            };
        }
    };
    let stdout_handle = child.stdout.take().map(spawn_cli_pipe_reader);
    let stderr_handle = child.stderr.take().map(spawn_cli_pipe_reader);

    let (exit_status, timed_out) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (Some(status), false),
            Ok(None) if started.elapsed() >= CLI_UPGRADE_TIMEOUT => {
                let _ = child.kill();
                break (child.wait().ok(), true);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                tracing::warn!(vendor, error = %error, "Plugin marketplace CLI status could not be read");
                return CliRunOutcome {
                    ok: false,
                    message: format!("无法读取 {} CLI 运行状态：{}", vendor, error),
                    stdout: String::new(),
                };
            }
        }
    };
    let stdout = stdout_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let stdout_text = String::from_utf8_lossy(&stdout).trim().to_string();
    let stderr_text = String::from_utf8_lossy(&stderr).trim().to_string();
    let duration_ms = started.elapsed().as_millis() as u64;

    if timed_out {
        tracing::warn!(vendor, args = ?args, duration_ms, "Plugin marketplace CLI timed out");
        return CliRunOutcome {
            ok: false,
            message: format!(
                "命令超时（{}s）：{}",
                CLI_UPGRADE_TIMEOUT.as_secs(),
                summarize_cli_output(&stdout_text, &stderr_text)
            ),
            stdout: stdout_text,
        };
    }
    let ok = exit_status.map(|status| status.success()).unwrap_or(false);
    let exit_code = exit_status.and_then(|status| status.code());
    tracing::info!(
        vendor,
        args = ?args,
        ok,
        exit_code = ?exit_code,
        duration_ms,
        "Plugin marketplace CLI finished"
    );
    let mut message = summarize_cli_output(&stdout_text, &stderr_text);
    if message.is_empty() {
        message = if ok {
            "完成（无输出）".to_string()
        } else {
            format!("失败（退出码 {:?}，无输出）", exit_code)
        };
    }
    CliRunOutcome {
        ok,
        message,
        stdout: stdout_text,
    }
}

/// 把 stdout/stderr 压成一条可读摘要：stderr 优先（失败原因多在 stderr），
/// 两段都有时拼接，最后截断到约 500 字符。
fn summarize_cli_output(stdout: &str, stderr: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if !stderr.is_empty() {
        parts.push(stderr);
    }
    if !stdout.is_empty() {
        parts.push(stdout);
    }
    truncate_cli_message(&parts.join(" | "))
}

/// 按字符（非字节）截断，避免切断多字节字符导致前端显示乱码
fn truncate_cli_message(text: &str) -> String {
    let mut chars = text.chars();
    let truncated: String = chars.by_ref().take(CLI_MESSAGE_LIMIT).collect();
    if chars.next().is_some() {
        format!("{}…（已截断）", truncated)
    } else {
        truncated
    }
}

/// 起线程持续排空管道，避免子进程因管道写满而阻塞
fn spawn_cli_pipe_reader(pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let mut reader = pipe;
        let _ = std::io::Read::read_to_end(&mut reader, &mut buffer);
        buffer
    })
}

fn push_marketplace_step(
    report: &mut MarketplaceUpgradeReport,
    vendor: &str,
    target: impl Into<String>,
    ok: bool,
    message: impl Into<String>,
) {
    let message = message.into();
    report.steps.push(MarketplaceUpgradeStep {
        vendor: vendor.to_string(),
        target: target.into(),
        ok,
        message: truncate_cli_message(&message),
    });
}

fn push_cli_command_step(
    report: &mut MarketplaceUpgradeReport,
    vendor: &str,
    target: String,
    outcome: &CliRunOutcome,
) {
    push_marketplace_step(report, vendor, target, outcome.ok, outcome.message.clone());
}

fn push_upgraded_plugin(report: &mut MarketplaceUpgradeReport, selector: String) {
    if !report
        .upgraded_plugins
        .iter()
        .any(|existing| existing == &selector)
    {
        report.upgraded_plugins.push(selector);
    }
}

/// CLI 缺失：记 cli_missing 并推一条失败 step，继续其它厂商（绝不 panic）
fn push_cli_missing_step(
    report: &mut MarketplaceUpgradeReport,
    vendor: &str,
    marketplace: &str,
) {
    if !report.cli_missing.iter().any(|existing| existing == vendor) {
        report.cli_missing.push(vendor.to_string());
    }
    let env_key = if vendor == "codex" {
        CLI_ENV_CODEX
    } else {
        CLI_ENV_CLAUDE
    };
    push_marketplace_step(
        report,
        vendor,
        format!("marketplace:{}", marketplace),
        false,
        format!(
            "未找到 {} CLI，无法升级该市场的插件。已尝试环境变量 {}、PATH 与常见安装位置（nvm/fnm/homebrew/.local 等）",
            vendor, env_key
        ),
    );
}

#[tauri::command]
pub async fn preview_skill(skill_id: String) -> Result<String, VibeError> {
    tauri::async_runtime::spawn_blocking(move || preview_skill_sync(skill_id))
        .await
        .map_err(|error| VibeError::Path(format!("preview_skill task failed: {}", error)))?
}

fn preview_skill_sync(skill_id: String) -> Result<String, VibeError> {
    // skill_id 必须是纯目录名，拒绝 `..`/路径分隔符逃逸（与 preview_skill_at_path 同级安全边界）
    let is_plain_name = !skill_id.is_empty()
        && !skill_id.contains("..")
        && !skill_id.contains('/')
        && !skill_id.contains('\\');
    if !is_plain_name {
        return Err(VibeError::Path(
            "preview_skill 仅接受纯 skill 目录名".to_string(),
        ));
    }

    let vibe_dir = vibe_skills_dir()?;
    let vibe_path = vibe_dir.join(&skill_id).join("SKILL.md");
    if vibe_path.exists() {
        let target = vibe_fs::normalize_path(&vibe_path);
        if !vibe_fs::is_path_within(&target, &vibe_dir) {
            return Err(VibeError::Path(
                "preview_skill 拒绝读取 vibe 目录外的文件".to_string(),
            ));
        }
        return fs::read_to_string(&vibe_path).map_err(VibeError::Io);
    }

    let agents = load_agents()?;
    for agent in &agents {
        if !agent.detected {
            continue;
        }
        let agent_dir = Path::new(&agent.skills_dir);
        let agent_path = agent_dir.join(&skill_id).join("SKILL.md");
        if agent_path.exists() {
            let target = vibe_fs::normalize_path(&agent_path);
            if !vibe_fs::is_path_within(&target, agent_dir) {
                return Err(VibeError::Path(
                    "preview_skill 拒绝读取 agent 目录外的文件".to_string(),
                ));
            }
            return fs::read_to_string(&agent_path).map_err(VibeError::Io);
        }
        if let Ok(content) = find_skill_md_recursive(
            agent_dir,
            &skill_id,
            0,
            &mut std::collections::HashSet::new(),
        ) {
            return Ok(content);
        }
        for scan_dir in &agent.additional_scan_dirs {
            if let Ok(content) = find_skill_md_recursive(
                Path::new(scan_dir),
                &skill_id,
                0,
                &mut std::collections::HashSet::new(),
            ) {
                return Ok(content);
            }
        }
    }

    Err(VibeError::SkillNotFound { skill_id })
}

/// 按路径预览 SKILL.md 内容（P6：沙箱到 vibe 目录与已配置 agent 目录）
#[tauri::command]
pub async fn preview_skill_at_path(path: String) -> Result<String, VibeError> {
    tauri::async_runtime::spawn_blocking(move || preview_skill_at_path_sync(path))
        .await
        .map_err(|error| VibeError::Path(format!("preview_skill_at_path task failed: {}", error)))?
}

fn preview_skill_at_path_sync(path: String) -> Result<String, VibeError> {
    let skill_path = Path::new(&path);
    if !skill_path.exists() {
        return Err(VibeError::SkillNotFound { skill_id: path });
    }

    // 仅允许读取 vibe 库或某个 agent skills 目录内的文件（调用方传入的是已扫描的 source.path）
    let vibe_dir = vibe_skills_dir()?;
    let agents = load_agents()?;
    let config = load_config()?;
    let target = vibe_fs::normalize_path(skill_path);
    let allowed = vibe_fs::is_path_within(&target, &vibe_dir)
        || agents
            .iter()
            .any(|a| vibe_fs::is_path_within(&target, Path::new(&a.skills_dir)))
        || agents.iter().any(|a| {
            a.additional_scan_dirs
                .iter()
                .any(|dir| vibe_fs::is_path_within(&target, Path::new(dir)))
        })
        || project_skill_roots(&config)
            .iter()
            .any(|root| vibe_fs::is_path_within(&target, root));
    if !allowed {
        return Err(VibeError::Path(
            "preview_skill_at_path 仅允许读取 vibe 目录或 agent 目录内的文件".to_string(),
        ));
    }

    let skill_md_path = if skill_path.join("SKILL.md").exists() {
        skill_path.join("SKILL.md")
    } else {
        skill_path.to_path_buf()
    };

    fs::read_to_string(&skill_md_path).map_err(VibeError::Io)
}

fn find_skill_md_recursive(
    dir: &Path,
    skill_id: &str,
    depth: usize,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
) -> Result<String, VibeError> {
    if depth > MAX_SCAN_DEPTH || !visited.insert(vibe_fs::normalize_path(dir)) {
        return Err(VibeError::SkillNotFound {
            skill_id: skill_id.to_string(),
        });
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        // F16：不跟随符号链接目录递归——agent 目录里指向外部的链接子树
        // 会把沙箱外的 SKILL.md 读出来
        if vibe_fs::is_link(&path) {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if name == skill_id {
            let skill_md = path.join("SKILL.md");
            if skill_md.exists() {
                // 直读也守一道：目标可能在库/agent 目录之外
                if vibe_fs::is_link(&skill_md) {
                    continue;
                }
                return fs::read_to_string(&skill_md).map_err(VibeError::Io);
            }
        }
        if name.starts_with('.') {
            continue;
        }
        if let Ok(content) = find_skill_md_recursive(&path, skill_id, depth + 1, visited) {
            return Ok(content);
        }
    }
    Err(VibeError::SkillNotFound {
        skill_id: skill_id.to_string(),
    })
}

/// 安装/绑定选项（贯穿安装链）。默认值 = 现状行为：装库、复制、不覆盖、不限定技能名。
#[derive(Debug, Clone, Copy, Default)]
struct InstallOptions<'a> {
    /// true = 以 symlink 引用来源（库条目是链接，溯源写 sidecar）
    reference: bool,
    /// v0.4 动作7：Some = 直装到项目（恒复制、不写溯源）
    project_target: Option<&'a crate::models::sync::LinkTarget>,
    /// 库内同名条目已存在：快照旧内容 → 原地替换 → 写新溯源（「补标来源」的覆盖分支）。
    /// false 时维持 SkillAlreadyExists 报错（零回归）。
    overwrite: bool,
    /// 期望落位的技能名。绑定入口传库条目的 id：来源解析出的名字不一致就拒绝，
    /// 避免「想绑定 A 却新建了 B」。同时充当 skills CLI 命令缺 --skill 时的目标技能名。
    expected_skill_id: Option<&'a str>,
}

#[tauri::command]
pub async fn install_skill_from_source(
    source_mode: String,
    source_value: String,
    reference: bool,
    target: Option<SyncTarget>,
    overwrite: Option<bool>,
    expected_skill_id: Option<String>,
) -> Result<Skill, VibeError> {
    tauri::async_runtime::spawn_blocking(move || {
        install_skill_from_source_sync(
            source_mode,
            source_value,
            reference,
            target,
            overwrite,
            expected_skill_id,
        )
    })
    .await
    .map_err(|error| VibeError::Path(format!("install_skill_from_source task failed: {}", error)))?
}

fn install_skill_from_source_sync(
    source_mode: String,
    source_value: String,
    reference: bool,
    target: Option<SyncTarget>,
    overwrite: Option<bool>,
    expected_skill_id: Option<String>,
) -> Result<Skill, VibeError> {
    // v0.4 动作7：None=装库（现状）；Some(Project)=直装到项目（评审 P1-6）。
    // 项目安装恒为复制（git 友好，reference 链接进项目违反 D1）——Agent 目标不支持。
    let project_target = match &target {
        Some(SyncTarget::Project { root, subdir }) => {
            Some(resolve_project_target(root, subdir)?)
        }
        Some(SyncTarget::Agent { agent_id }) => {
            return Err(VibeError::Path(format!(
                "安装目标仅支持库或项目（agent 目标请先装库再链接）：{}",
                agent_id
            )))
        }
        None => None,
    };
    let reference = if project_target.is_some() { false } else { reference };
    let overwrite = overwrite.unwrap_or(false);
    if overwrite && project_target.is_some() {
        // 项目副本的幂等/覆盖语义由分发与「更新副本」承担，安装通道不越权改
        return Err(VibeError::Path(
            "覆盖安装只用于中心库条目；项目副本请用「分发到项目 / 更新项目副本」".to_string(),
        ));
    }
    let opts = InstallOptions {
        reference,
        project_target: project_target.as_ref(),
        overwrite,
        expected_skill_id: expected_skill_id.as_deref(),
    };

    let mode = source_mode.trim().to_ascii_lowercase();
    match mode.as_str() {
        "folder" | "local-folder" | "local_folder" => {
            install_skill_from_path(Path::new(&source_value), &opts)
        }
        "git" | "git-url" | "git_url" => install_skill_from_git_url(&source_value, &opts),
        "command" => install_skill_from_command(&source_value, &opts),
        _ => Err(VibeError::Path(format!(
            "Unsupported install source mode: {}",
            source_mode
        ))),
    }
}

fn install_skill_from_path(source: &Path, opts: &InstallOptions) -> Result<Skill, VibeError> {
    if !source.exists() {
        return Err(VibeError::InvalidSkillMd {
            reason: format!("Source path does not exist: {}", source.display()),
        });
    }

    let install_root = locate_skill_root(source)?;
    // 溯源里的 source_path 必须是**真正被装进那个子目录**（install_root），不是用户选的根：
    // 写根目录会让后续更新把整个仓库（README/docs/…）复制进库条目（实机：diagram-design
    // 库内 11 项 = 仓库根清单），且子树哈希退化成整仓库比对。probe 仍从 source 取（同一仓库）。
    let origin = probe_git_origin(&install_root)
        .or_else(|| probe_git_origin(source))
        .map(|probe| build_git_origin(&install_root, &probe))
        .unwrap_or_else(|| build_install_origin(&install_root));
    install_skill_from_materialized_source(&install_root, opts, origin)
}

fn install_skill_from_git_url(git_url: &str, opts: &InstallOptions) -> Result<Skill, VibeError> {
    // 绑定入口知道目标技能名：多技能仓库（monorepo）必须按名定位子目录，
    // 否则 locate_skill_root 取「第一个找到的 SKILL.md」，会把无关技能绑进来。
    if let Some(name) = opts.expected_skill_id {
        return install_skill_from_git_url_with_skill(git_url, Some(name), opts);
    }
    let source_root = managed_install_source_dir("git")?;
    let result = (|| {
        if let Some(parent) = source_root.parent() {
            fs::create_dir_all(parent)?;
        }
        clone_git_repo(git_url, &source_root)?;

        let install_root = locate_skill_root(&source_root)?;
        let probe = probe_git_origin(&source_root).ok_or_else(|| {
            VibeError::Path(format!(
                "Unable to read Git provenance from {}",
                source_root.display()
            ))
        })?;
        // source_path 落技能子目录（不是仓库根）：见 install_skill_from_path 同名注释
        let origin = build_git_origin(&install_root, &probe);
        install_skill_from_materialized_source(&install_root, opts, origin)
    })();

    // 审查 P2-8：项目直装成功后 managed clone 无人引用（库路径才靠 origin 维系），
    // 一并清理避免重复安装累积孤儿目录
    if result.is_err() || opts.project_target.is_some() {
        let _ = remove_path(&source_root);
    }

    #[allow(clippy::let_and_return)] // 尾表达式即 result，保留可读的清理段结构
    result
}

/// 从 git 仓库安装指定的 skill（支持多 skill 仓库）
fn install_skill_from_git_url_with_skill(
    git_url: &str,
    skill_name: Option<&str>,
    opts: &InstallOptions,
) -> Result<Skill, VibeError> {
    let source_root = managed_install_source_dir("git")?;
    let result = (|| {
        if let Some(parent) = source_root.parent() {
            fs::create_dir_all(parent)?;
        }
        clone_git_repo(git_url, &source_root)?;

        let install_root = if let Some(name) = skill_name {
            // 在仓库中查找指定名称的 skill 子目录
            let skill_dir = find_skill_by_name(&source_root, name)?;
            skill_dir
        } else {
            // 没有指定 skill 名称，查找根目录或第一个 skill
            locate_skill_root(&source_root)?
        };

        let probe = probe_git_origin(&source_root).ok_or_else(|| {
            VibeError::Path(format!(
                "Unable to read Git provenance from {}",
                source_root.display()
            ))
        })?;
        // source_path 落技能子目录（多技能仓库拉平只覆盖该子树）
        let origin = build_git_origin(&install_root, &probe);
        install_skill_from_materialized_source(&install_root, opts, origin)
    })();

    // 审查 P2-8：项目直装成功后 managed clone 无人引用（库路径才靠 origin 维系），
    // 一并清理避免重复安装累积孤儿目录
    if result.is_err() || opts.project_target.is_some() {
        let _ = remove_path(&source_root);
    }

    #[allow(clippy::let_and_return)] // 尾表达式即 result，保留可读的清理段结构
    result
}

/// 在仓库中查找指定名称的 skill 目录
/// F31：精确匹配 SKILL.md frontmatter 的 name（解析后比较），
/// 不再用 `content.contains("name: x")`——那会命中正文或 `name: xyz`
fn skill_md_name_matches(skill_md_path: &Path, skill_name: &str) -> bool {
    parse_skill_md_full(skill_md_path)
        .map(|(parsed_name, _, _, _, _, _)| parsed_name == skill_name)
        .unwrap_or(false)
}

/// 目录名也计匹配：手工放进库里的技能常见「文件夹名才是用户认的名字、
/// frontmatter name 有出入」。绑定入口传的是库条目 id（文件夹名），
/// 只认 frontmatter 会让“仓库里明明有这个 skill”报“找不到”。
fn skill_dir_matches(skill_dir: &Path, skill_name: &str) -> bool {
    skill_dir
        .file_name()
        .map(|n| n == skill_name)
        .unwrap_or(false)
        || skill_md_name_matches(&skill_dir.join("SKILL.md"), skill_name)
}

fn find_skill_by_name(repo_root: &Path, skill_name: &str) -> Result<std::path::PathBuf, VibeError> {
    // 先检查根目录是否就是目标 skill
    if repo_root.join("SKILL.md").exists() && skill_md_name_matches(&repo_root.join("SKILL.md"), skill_name) {
        return Ok(repo_root.to_path_buf());
    }

    // 递归搜索子目录
    let mut stack = vec![(repo_root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 3 {
            continue;
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                if path.join("SKILL.md").exists() && skill_dir_matches(&path, skill_name) {
                    return Ok(path);
                }
                stack.push((path, depth + 1));
            }
        }
    }

    Err(VibeError::InvalidSkillMd {
        reason: format!(
            "Unable to find skill '{}' in repository {}",
            skill_name,
            repo_root.display()
        ),
    })
}

fn install_skill_from_command(command: &str, opts: &InstallOptions) -> Result<Skill, VibeError> {
    // skills CLI 命令（`npx skills add <url> [--skill x]`）的真实上游是那个 git 仓库，
    // 不是 npm 上的 CLI 包：记成 npx 会让检测拿 CLI 自己的版本当基线（恒误报或永不报）。
    // 因此能确定技能名（有 --skill，或绑定入口给了 expected_skill_id）就走原生 git 溯源，
    // 顺带摆脱对 CLI 交互环境的依赖。
    if let Some((git_url, skill_name)) = extract_git_url_and_skill_from_skills_cli(command) {
        if let Some(name) = skill_name.or_else(|| opts.expected_skill_id.map(str::to_string)) {
            return install_skill_from_git_url_with_skill(&git_url, Some(&name), opts);
        }
        // 无 --skill 且非绑定入口：交给 CLI 自己交互选择（可能一次装多个）
    }

    // 其他命令：在项目根目录运行，自动注入 -y 跳过交互确认
    let cwd = find_command_run_cwd()?;
    let command = ensure_non_interactive_flag(command);

    run_update_command(&command, Some(&cwd))?;

    // 在项目根目录的已知技能目录中搜索安装结果
    let install_root = find_installed_skill_root(&cwd, &command)?;
    let mut origin = build_command_origin(&install_root, &command);
    seed_npm_version_baseline(&mut origin);
    install_skill_from_materialized_source(&install_root, opts, origin)
}

/// npm/npx 来源的版本基线候选包名。
/// `skills` CLI 的包版本与技能内容无关（跟的是 CLI 自身），不能当基线；
/// 其余命令提取到包名才有意义（`npm view <pkg> version` 与 origin.version 比对）。
fn npm_baseline_package(command: &str) -> Option<String> {
    let package = extract_package_name_from_command(command)?;
    if is_skills_cli_token(&package) {
        return None;
    }
    Some(package)
}

/// 为 npm/npx 来源播一次版本基线：不写 version 的话 check_npm_package_update
/// 因 `current_version` 为空恒 available=false——「标了 npx 却永远测不出更新」。
/// 基线取绑定时刻的 npm 最新版，语义即「刚同步过」；取不到（离线/包名有误）
/// 只留包名，不编造版本。
fn seed_npm_version_baseline(origin: &mut crate::models::origin::SkillOrigin) {
    if !matches!(
        normalize_source_method(&origin.method).as_str(),
        SOURCE_METHOD_NPM | SOURCE_METHOD_NPX
    ) {
        return;
    }
    if origin
        .version
        .as_deref()
        .is_some_and(|v| !v.trim().is_empty())
    {
        return;
    }
    let Some(command) = origin.command.as_deref() else {
        return;
    };
    let Some(package) = origin
        .package_name
        .clone()
        .or_else(|| npm_baseline_package(command))
    else {
        return;
    };
    origin.package_name = Some(package.clone());
    if let Some(latest) = npm_view_latest_version(&package) {
        origin.version = Some(latest);
    }
}

/// `npm view <package> version`；失败/超时返回 None（best-effort，不阻塞安装）
fn npm_view_latest_version(package: &str) -> Option<String> {
    const TIMEOUT: Duration = Duration::from_secs(30);
    let output = run_with_timeout(
        {
            let mut c = Command::new("npm");
            c.args(["view", package, "version"])
                .env("CI", "1")
                .env("NPM_CONFIG_YES", "true")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            c
        },
        TIMEOUT,
    )
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if version.is_empty() {
        None
    } else {
        Some(version)
    }
}

/// 判断 token 是否为 skills CLI 包名（`skills` 或 `skills@latest` / `skills@1.0` 等）
fn is_skills_cli_token(s: &str) -> bool {
    s == "skills" || s.starts_with("skills@")
}

/// 从 skills CLI 命令中提取 git URL 和可选的 --skill 名称
/// 支持: "npx skills add https://github.com/owner/repo --skill x"
///        "skills add owner/repo --skill x"
///        "skills add https://github.com/owner/repo.git"
/// 返回 Some 只表示「这是 skills CLI 的 add 命令」；skill 为 None 时由调用方
/// 决定是用预期技能名补齐还是交给 CLI 自己交互选择。
fn extract_git_url_and_skill_from_skills_cli(command: &str) -> Option<(String, Option<String>)> {
    let parts: Vec<&str> = command.split_whitespace().collect();
    // 跳过 npx/npm 前缀，找到 "skills" + "add"
    let skills_pos = parts.iter().position(|&p| is_skills_cli_token(p))?;
    let add_pos = skills_pos + 1;
    if parts.get(add_pos) != Some(&"add") {
        return None;
    }
    // add 后面的第一个参数是 URL 或 owner/repo
    let arg = parts.get(add_pos + 1)?;
    if arg.starts_with('-') {
        return None;
    }
    let url = if arg.starts_with("http") || arg.starts_with("git@") {
        arg.to_string()
    } else if !arg.contains(' ') {
        // F26：owner/repo 简写收紧为 `^[^/]+/[^/]+$`——
        // `gh:owner/repo`、`gitlab:a/b` 等其它宿主格式不再误拼成 GitHub URL
        let segs: Vec<&str> = arg.split('/').collect();
        if segs.len() == 2 && !segs[0].is_empty() && !segs[1].is_empty() && !segs[0].contains(':') {
            format!("https://github.com/{}.git", arg)
        } else {
            return None;
        }
    } else {
        return None;
    };

    // 查找 --skill 参数
    let skill_name = parts
        .iter()
        .skip(add_pos + 2)
        .position(|&p| p == "--skill" || p == "-s")
        .and_then(|idx| parts.get(add_pos + 2 + idx + 1))
        .map(|s| s.to_string());

    // 缺 --skill 不再直接放弃拦截：绑定入口知道目标技能名，可以补齐后走 git 源
    Some((url, skill_name))
}

/// 为 skills CLI 自动注入 -y 标志，避免非交互环境下卡在确认提示
fn ensure_non_interactive_flag(command: &str) -> String {
    let trimmed = command.trim();
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    let is_skills_cli = parts.first().map_or(false, |p| is_skills_cli_token(p))
        || (parts.first().map_or(false, |p| *p == "npx")
            && parts.iter().skip(1).any(|p| is_skills_cli_token(p)));
    if !is_skills_cli || trimmed.contains(" -y") || trimmed.contains(" --yes") {
        return command.to_string();
    }
    // 在子命令（add/remove/update）后面插入 -y
    // 例: "npx skills add ..." → "npx skills add -y ..."
    // 找到 "skills" 后面的子命令位置
    if let Some(skills_pos) = parts.iter().position(|&p| is_skills_cli_token(p)) {
        if skills_pos + 1 < parts.len() {
            let mut new_parts: Vec<String> = parts[..=skills_pos + 1].iter().map(|s| s.to_string()).collect();
            new_parts.push("-y".to_string());
            new_parts.extend(parts[skills_pos + 2..].iter().map(|s| s.to_string()));
            return new_parts.join(" ");
        }
    }
    format!("{} -y", trimmed)
}

/// 从给定路径向上查找项目根目录（包含 .git 或 package.json 的最近祖先）
fn find_project_root_from(start: &Path) -> Option<std::path::PathBuf> {
    // F27：限制上溯层数并止步于用户主目录——
    // vibe 库若恰好位于某个无关 git 仓库内，盲搜到根会把那个仓库根当作 cwd，
    // 用户配置的 update_command 会在错误的项目上下文里执行
    const MAX_UPWARD_STEPS: usize = 4;
    let home = dirs::home_dir();
    let mut dir = start.to_path_buf();
    for _ in 0..=MAX_UPWARD_STEPS {
        if dir.join(".git").exists() || dir.join("package.json").exists() {
            return Some(dir);
        }
        if home.as_ref().is_some_and(|h| dir == *h) {
            return None;
        }
        match dir.parent() {
            Some(parent) => dir = parent.to_path_buf(),
            None => return None,
        }
    }
    None
}

/// 确定外部命令的工作目录：优先使用配置的项目根目录，否则使用当前工作目录
fn find_command_run_cwd() -> Result<std::path::PathBuf, VibeError> {
    // 优先使用配置的项目根目录（第一个有 .git 或 package.json 的）
    if let Ok(config) = load_config() {
        for root in project_skill_roots(&config) {
            if root.join(".git").exists() || root.join("package.json").exists() {
                return Ok(root);
            }
        }
    }

    // 回退到当前工作目录
    std::env::current_dir().map_err(|e| VibeError::Path(format!("无法获取当前工作目录: {}", e)))
}

/// 在项目根目录的已知技能子目录中搜索命令安装的结果
fn find_installed_skill_root(project_root: &Path, command: &str) -> Result<std::path::PathBuf, VibeError> {
    // F10：只认本次命令执行时间窗内新出现/新修改的目录，
    // 避免把项目里任何「最近修改」的旧目录误当作本次安装结果并绑定 source_path
    const TIME_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);
    let started_at = std::time::SystemTime::now();

    // v0.4 重构：命令安装落位只认「启用派生集」（enabled agent 的项目目录 ∪ 通用 skills）
    // ——与目标枚举/扫描同源；遗留目录不再作为新安装位置。
    let config = load_config()?;
    let search_bases: Vec<std::path::PathBuf> = enabled_project_skill_subdirs(&config)
        .into_iter()
        .map(|relative| project_root.join(relative))
        .collect();

    // 在各候选目录中搜索包含 SKILL.md 的子目录（按修改时间倒序）
    let mut found: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    for base in &search_bases {
        if !base.is_dir() {
            continue;
        }
        if let Ok(entries) = fs::read_dir(base) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.join("SKILL.md").exists() {
                    let modified = fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    found.push((modified, path));
                }
            }
        }
    }

    found.sort_by(|a, b| b.0.cmp(&a.0));
    found
        .into_iter()
        .find(|(modified, _)| {
            started_at
                .duration_since(*modified)
                .map(|age| age <= TIME_WINDOW)
                .unwrap_or(true)
        })
        .map(|(_, path)| path)
        .ok_or_else(|| VibeError::InvalidSkillMd {
            reason: format!(
                "命令执行成功但未在项目目录中找到本次新生成的 SKILL.md。项目: {}，命令: {}",
                project_root.display(),
                command
            ),
        })
}

fn install_skill_from_materialized_source(
    install_root: &Path,
    opts: &InstallOptions,
    origin: crate::models::origin::SkillOrigin,
) -> Result<Skill, VibeError> {
    let reference = opts.reference;
    let project_target = opts.project_target;
    let skill_md = install_root.join("SKILL.md");
    if !skill_md.exists() {
        return Err(VibeError::InvalidSkillMd {
            reason: format!(
                "Source directory does not contain SKILL.md: {}",
                install_root.display()
            ),
        });
    }

    let (name, description, license, compatibility, metadata, _body) =
        parse_skill_md_full(&skill_md)?;

    // SEC：frontmatter 的 name 来自不可信来源（任意仓库/文件夹），
    // 必须按纯目录名校验，否则 join 可写出 vibe 库之外（目录穿越）
    crate::utils::path::validate_skill_id(&name)?;

    // 绑定入口防错：用户要点的是「给 A 标来源」，来源 frontmatter 名字却是 B
    // → 不能静新建一个 B，否则 A 照旧无溯源、库里多一个同名不同体技能
    if let Some(expected) = opts.expected_skill_id {
        if expected != name.as_str() {
            return Err(VibeError::Path(format!(
                "来源解析出的技能名为「{}」，与要绑定的「{}」不一致，已中止",
                name, expected
            )));
        }
    }

    if let Some(lt) = project_target {
        // v0.4 动作7：直装到项目——恒为复制、不写 origin 进项目（D3）、
        // 已存在即报错（幂等交给分发/更新动作的显式语义）
        let dest = lt.skills_dir.join(&name);
        if dest.exists() || vibe_fs::is_link(&dest) {
            return Err(VibeError::SkillAlreadyExists { skill_id: name });
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        copy_skill_dir_all(install_root, &dest)?;
        crate::commands::project::refresh_hash_cache(&dest);
        if let Err(e) = crate::utils::history::record_action_for_project(
            HistoryAction::InstallToProject,
            &name,
            Some(vec![name.clone()]),
            Some("copy"),
            Some(&install_root.to_string_lossy()),
            lt.project_root.as_deref(),
            lt.project_subdir.as_deref(),
        ) {
            warn!("Failed to record InstallToProject (install): {}", e);
        }
        crate::utils::config::invalidate_agents_cache();

        let mut hash_cache = crate::utils::hash::load_hash_cache(&vibe_skills_dir()?);
        let hash = crate::utils::hash::dir_hash_into(&mut hash_cache, &dest);
        let modified_at = get_modified_at(&dest);
        let root_raw = lt.project_root.clone().unwrap_or_default();
        return Ok(Skill {
            id: name.clone(),
            name: name.clone(),
            description: description.clone(),
            path: dest.to_string_lossy().to_string(),
            linked_agents: Vec::new(),
            sources: vec![SkillSource {
                from: format!("project:{}", root_raw),
                source_kind: "project".to_string(),
                path: dest.to_string_lossy().to_string(),
                name: name.clone(),
                description: description.clone(),
                is_symlink: false,
                symlink_target: None,
                content_hash: hash,
                modified_at: modified_at.clone(),
                trust_level: "unknown".to_string(),
                update_status: "unknown".to_string(),
                origin: None,
                plugin_vendor: None,
                plugin_marketplace: None,
                plugin_name: None,
                plugin_version: None,
            }],
            license,
            compatibility,
            metadata,
            has_scripts: dest.join("scripts").is_dir(),
            has_references: dest.join("references").is_dir(),
            has_assets: dest.join("assets").is_dir(),
            modified_at,
            has_conflict: false,
            has_dangling: false,
            is_duplicate: false,
            missing_name: false,
            from_plugin: false,
            plugin_source: None,
            plugin_enabled: None,
            adopted: false,
            project_deployments: Vec::new(),
        });
    }

    let vibe_dir = vibe_skills_dir()?;
    let dest = vibe_dir.join(&name);

    // 双保险：即便未来校验遗漏，最终落盘前仍确认目标在库内。
    // 用 allow_final_link 口径：dest 本身已是链接（引用安装/手工链接）时
    // canonicalize 会穿透到库外，把「同名已存在」误报成「越出边界」，
    // 也让引用安装的改链绑定无法进行（纯名段已由 validate_skill_id 保证）。
    if !vibe_fs::is_path_within_allow_final_link(&dest, &vibe_dir) {
        return Err(VibeError::Path(format!(
            "拒绝安装：解析出的 skill 名称越出技能库边界：{}",
            name
        )));
    }

    let existing = dest.exists() || vibe_fs::is_link(&dest);
    if existing && !opts.overwrite {
        return Err(VibeError::SkillAlreadyExists { skill_id: name });
    }
    let dest_is_link = existing && vibe_fs::is_link(&dest);
    // 覆盖一个链接条目 = 往链接指向的仓库里写文件（那是别人的源树）。
    // 只允许「引用装引用」的改链：摘旧链再建，不动目标内容。
    if dest_is_link && !reference {
        let target_hint = vibe_fs::read_link_target(&dest)
            .map(|t| t.to_string_lossy().to_string())
            .unwrap_or_default();
        return Err(VibeError::Path(format!(
            "中心库条目「{}」已是指向 {} 的链接，覆盖会写入该仓库；请先「摘链保留本地副本」或改用引用安装",
            name, target_hint
        )));
    }
    // 来源就是库条目自身（手工把库目录当folder选了）：清空等于自清，拒绝
    if existing
        && !dest_is_link
        && vibe_fs::normalize_path(install_root) == vibe_fs::normalize_path(&dest)
    {
        return Err(VibeError::Path(format!(
            "来源目录就是中心库条目自身，无需覆盖：{}",
            dest.display()
        )));
    }
    // 来源就在被覆盖条目内部（如误选库条目的子目录）：下面的原地清空会先把
    // 来源本身删掉，随后复制出空目录。等值情形已被上一守卫拦截。
    if existing
        && !dest_is_link
        && vibe_fs::is_path_within(install_root, &dest)
    {
        return Err(VibeError::Path(format!(
            "来源目录位于库条目「{}」内部，不能作为它的覆盖来源：{}",
            name,
            install_root.display()
        )));
    }
    // 复制式条目转引用安装：需要把真实目录从该路径上腾走。不在本入口里做
    // （不做「先删后建」窗口，也不悄悄改用户的安装形态），给出明确下一步。
    if existing && reference && !dest_is_link {
        return Err(VibeError::Path(format!(
            "中心库条目「{}」是真实副本，引用安装需要占用该路径；请改用复制式覆盖，或先删除库条目再重装",
            name
        )));
    }
    // H5 同源语义：覆盖前快照旧内容，历史里的 Update 条目可撤销回绑定前
    let snapshot = if existing && !dest_is_link {
        Some(snapshot_pre_update(&vibe_dir, &dest, &name)?)
    } else {
        None
    };

    if reference {
        if dest_is_link {
            vibe_fs::remove_symlink(&dest)?;
        }
        let report = vibe_fs::create_symlink_with_report(install_root, &dest)?;
        if let Some(warning) = report.warning {
            warn!("Reference install fallback: {}", warning);
        }
    } else if existing {
        // 原地清空再复制：路径与 inode 不变，各 agent 指向库的链接不会悬空
        vibe_fs::clear_skill_dir_contents(&dest)?;
        copy_skill_dir_all(install_root, &dest)?;
    } else {
        copy_skill_dir_all(install_root, &dest)?;
    }

    if reference {
        write_skill_origin_sidecar(&dest, &origin)?;
    } else {
        write_skill_origin(&dest, &origin)?;
    }

    let trust_level = trust_level_for(Some(&origin));
    let update_status = update_status_for(Some(&origin), Some(&dest));

    let history_result = match &snapshot {
        // 补标/覆盖：记 Update（撤销会恢复绑定前快照），mode=bind 供历史页识别
        Some(snapshot) => record_action_with_source(
            HistoryAction::Update,
            &name,
            None,
            None,
            Some("bind"),
            Some(&snapshot.to_string_lossy()),
        ),
        None => record_action(HistoryAction::Install, &name, None, None),
    };
    if let Err(e) = history_result {
        warn!("Failed to record install action: {}", e);
    }
    if snapshot.is_some() {
        // 来源换了，旧检测缓存（常是 unknown/错误）不能再拿来驱动徽章展示
        drop_update_check(&name);
    }

    let modified_at = get_modified_at(&dest);
    // L2：算完哈希立即写回缓存，避免刚安装的 skill 下次扫描重复计算
    let mut hash_cache = crate::utils::hash::load_hash_cache(&vibe_dir);
    let hash = crate::utils::hash::dir_hash_into(&mut hash_cache, &dest);
    crate::utils::hash::save_hash_cache(&vibe_dir, &mut hash_cache);

    Ok(Skill {
        id: name.clone(),
        name: name.clone(),
        description,
        path: dest.to_string_lossy().to_string(),
        linked_agents: Vec::new(),
        sources: vec![SkillSource {
            from: "vibe-lib".to_string(),
            source_kind: "library".to_string(),
            path: dest.to_string_lossy().to_string(),
            name,
            description: String::new(),
            is_symlink: reference,
            symlink_target: None,
            content_hash: hash,
            modified_at: modified_at.clone(),
            trust_level,
            update_status,
            origin: Some(origin),
            plugin_vendor: None,
            plugin_marketplace: None,
            plugin_name: None,
            plugin_version: None,
        }],
        license,
        compatibility,
        metadata,
        has_scripts: dest.join("scripts").is_dir(),
        has_references: dest.join("references").is_dir(),
        has_assets: dest.join("assets").is_dir(),
        modified_at,
        has_conflict: false,
        has_dangling: false,
        is_duplicate: false,
        missing_name: false,
        from_plugin: false,
        plugin_source: None,
        plugin_enabled: None,
        adopted: false,
        project_deployments: Vec::new(),
    })
}

fn locate_skill_root(start: &Path) -> Result<std::path::PathBuf, VibeError> {
    if start.join("SKILL.md").exists() {
        return Ok(start.to_path_buf());
    }

    let mut stack = vec![(start.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 4 {
            continue;
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if path.join("SKILL.md").exists() {
                return Ok(path);
            }
            stack.push((path, depth + 1));
        }
    }

    Err(VibeError::InvalidSkillMd {
        reason: format!("Unable to locate SKILL.md under {}", start.display()),
    })
}

fn managed_install_source_dir(kind: &str) -> Result<std::path::PathBuf, VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    Ok(vibe_dir
        .join(".sources")
        .join(kind)
        .join(Uuid::new_v4().to_string()))
}

fn clone_git_repo(url: &str, dest: &Path) -> Result<(), VibeError> {
    // SEC：URL 白名单——拒绝 `-` 选项注入与 ext::/file::/fd:: 等 git 传输器（可执行任意命令）
    crate::utils::path::validate_git_url(url)?;

    let output = Command::new("git")
        .args(["clone", "--depth", "1", url])
        .arg(dest)
        .output()
        .map_err(VibeError::Io)?;

    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(VibeError::Path(format!(
        "Git clone failed for {}: {}",
        url,
        if stderr.is_empty() {
            "check the URL, authentication, or network access".to_string()
        } else {
            stderr
        }
    )))
}

fn remove_path(path: &Path) -> Result<(), VibeError> {
    if !path.exists() && !vibe_fs::is_link(path) {
        return Ok(());
    }

    if vibe_fs::is_link(path) {
        vibe_fs::remove_symlink(path)?;
    } else if path.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

#[tauri::command]
pub async fn update_skill(skill_id: String, force: bool) -> Result<Skill, VibeError> {
    tauri::async_runtime::spawn_blocking(move || update_skill_sync(skill_id, force))
        .await
        .map_err(|error| VibeError::Path(format!("update_skill task failed: {}", error)))?
}

fn update_skill_sync(skill_id: String, force: bool) -> Result<Skill, VibeError> {
    // SEC：skill_id 参与路径拼接
    crate::utils::path::validate_skill_id(&skill_id)?;

    let vibe_dir = vibe_skills_dir()?;
    let skill_path = vibe_dir.join(&skill_id);
    if !skill_path.exists() && !vibe_fs::is_link(&skill_path) {
        return Err(VibeError::SkillNotFound { skill_id });
    }

    // H5：更新前快照库内内容（仅真实目录；链接指向源仓库，pull 即其自身历史）
    // 快照目录作为 Update 历史的 source_path，undo 时恢复
    let pre_update_snapshot = if skill_path.is_dir() && !vibe_fs::is_link(&skill_path) {
        Some(snapshot_pre_update(&vibe_dir, &skill_path, &skill_id)?)
    } else {
        None
    };

    let result = apply_skill_update(&skill_path, &skill_id, force);
    match (&result, &pre_update_snapshot) {
        (Ok(()), Some(snapshot)) => {
            if let Err(e) = record_action_with_source(
                HistoryAction::Update,
                &skill_id,
                None,
                None,
                Some("update"),
                Some(snapshot.to_string_lossy().as_ref()),
            ) {
                warn!("Failed to record Update action: {}", e);
            }
        }
        (Err(_), Some(snapshot)) => {
            // 更新失败：清理预快照，避免 trash 无谓增长
            let _ = fs::remove_dir_all(snapshot);
        }
        _ => {}
    }
    result?;

    list_skills_sync()?
        .into_iter()
        .find(|skill| skill.id == skill_id)
        .ok_or(VibeError::SkillNotFound { skill_id })
}

/// 把技能当前内容快照到 .trash/pre-update/{id}-{stamp}（H5：让更新可撤销）
fn snapshot_pre_update(vibe_dir: &Path, skill_path: &Path, skill_id: &str) -> Result<PathBuf, VibeError> {
    let trash_root = vibe_dir.join(".trash").join("pre-update");
    fs::create_dir_all(&trash_root)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut dest = trash_root.join(format!("{}-{}", skill_id, stamp));
    let mut suffix = 1;
    while dest.exists() {
        dest = trash_root.join(format!("{}-{}-{}", skill_id, stamp, suffix));
        suffix += 1;
    }
    copy_dir_all(skill_path, &dest)?;
    Ok(dest)
}

/// 按 origin.method 分发真正的更新动作（从 update_skill_sync 抽出以便包裹快照/记账）
fn apply_skill_update(
    skill_path: &Path,
    skill_id: &str,
    force: bool,
) -> Result<(), VibeError> {
    let mut origin = read_skill_origin(skill_path).ok_or_else(|| {
        VibeError::Path(format!(
            "Skill {} 缺少来源记录，无法自动更新",
            skill_path.display()
        ))
    })?;

    let method = normalize_source_method(&origin.method);
    match method.as_str() {
        SOURCE_METHOD_GIT => update_from_git_source(skill_path, skill_id, &mut origin, force),
        SOURCE_METHOD_LOCAL_FOLDER => {
            let Some(source_path) = origin.source_path.clone() else {
                return Err(VibeError::Path(format!(
                    "Skill {} 缺少 source_path，无法自动更新",
                    skill_id
                )));
            };
            let source_path = Path::new(&source_path);
            if probe_git_origin(source_path).is_some() {
                update_from_git_source(source_path, skill_id, &mut origin, force)
            } else if origin
                .update_command
                .as_ref()
                .is_some_and(|cmd| !cmd.trim().is_empty())
            {
                update_from_command_source(skill_path, skill_id, &mut origin)
            } else {
                return Err(VibeError::Path(format!(
                    "Skill {} 是本地目录安装，当前只能手动重新安装或切换到 Git 来源",
                    skill_id
                )));
            }
        }
        SOURCE_METHOD_NPM | SOURCE_METHOD_NPX => {
            if origin
                .update_command
                .as_ref()
                .is_some_and(|cmd| !cmd.trim().is_empty())
            {
                update_from_command_source(skill_path, skill_id, &mut origin)
            } else {
                return Err(VibeError::Path(format!(
                    "Skill {} 当前来源为 {}，暂不支持自动更新，请重新安装或重装来源包",
                    skill_id, method
                )));
            }
        }
        SOURCE_METHOD_MARKETPLACE => {
            update_plugin_skill(skill_path, skill_id, &mut origin)?;
            Ok(())
        }
        _ => Err(VibeError::Path(format!(
            "Skill {} 来源未知，无法自动更新",
            skill_id
        ))),
    }
}

fn update_from_git_source(
    skill_path: &Path,
    skill_id: &str,
    origin: &mut crate::models::origin::SkillOrigin,
    force: bool,
) -> Result<(), VibeError> {
    let Some(source_path) = origin.source_path.clone() else {
        return Err(VibeError::Path(format!(
            "Skill {} 缺少 Git 源路径，无法更新",
            skill_id
        )));
    };
    let source_path = Path::new(&source_path);
    if !source_path.exists() {
        return Err(VibeError::Path(format!(
            "Git 源路径不存在：{}",
            source_path.display()
        )));
    }
    // 相等保护只针对「复制式」更新：源路径不能是中心库自身，否则 copy/rename 会自伤。
    // 引用安装时中心库条目是 symlink（可能直接指向源），正常流程走下方 is_link 分支：
    // 只 pull + 刷新 origin，不做复制——因此 symlink 场景不适用相等保护。
    if !vibe_fs::is_link(skill_path)
        && vibe_fs::normalize_path(source_path) == vibe_fs::normalize_path(skill_path)
    {
        return Err(VibeError::Path(format!(
            "Git 源路径与中心库路径相同：{}",
            source_path.display()
        )));
    }

    if !force {
        // 只看技能自身子树的未提交变更（monorepo 源仓库别处的脏文件不阻塞更新）
        let dirty = git_dirty_paths(source_path)?;
        if !dirty.is_empty() {
            let shown = dirty
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("、");
            let suffix = if dirty.len() > 3 {
                format!(" 等 {} 项", dirty.len())
            } else {
                String::new()
            };
            return Err(VibeError::Conflict {
                skill_id: skill_id.to_string(),
                details: format!(
                    "Git 源中该技能存在未提交修改：{shown}{suffix}，请先提交或还原后重试"
                ),
            });
        }
    }

    git_pull_ff_only(source_path)?;
    let probe = probe_git_origin(source_path).ok_or_else(|| {
        VibeError::Path(format!("无法读取 Git 源信息：{}", source_path.display()))
    })?;

    if vibe_fs::is_link(skill_path) {
        refresh_git_origin(origin, &probe);
        write_skill_origin_sidecar(skill_path, origin)?;
        return Ok(());
    }

    let temp_dir = skill_path.with_file_name(format!(".{}.update-tmp", skill_id));
    if temp_dir.exists() {
        if vibe_fs::is_link(&temp_dir) {
            vibe_fs::remove_symlink(&temp_dir)?;
        } else if temp_dir.is_dir() {
            fs::remove_dir_all(&temp_dir)?;
        } else {
            fs::remove_file(&temp_dir)?;
        }
    }

    copy_skill_dir_all(source_path, &temp_dir)?;

    // M3：先把旧版本 rename 为备份，再把新版本 rename 到原位；失败则回滚备份，
    // 避免「先删后建」窗口下 rename 失败导致中心库版本丢失
    let backup_dir = skill_path.with_file_name(format!(".{}.backup", skill_id));
    let backup_existed = skill_path.exists() || vibe_fs::is_link(&skill_path);
    if backup_existed {
        if backup_dir.exists() || vibe_fs::is_link(&backup_dir) {
            remove_path(&backup_dir)?;
        }
        fs::rename(&skill_path, &backup_dir)?;
    }
    if let Err(error) = fs::rename(&temp_dir, skill_path) {
        if backup_existed && (backup_dir.exists() || vibe_fs::is_link(&backup_dir)) {
            let _ = fs::rename(&backup_dir, skill_path);
        }
        return Err(VibeError::Io(error));
    }
    if backup_existed && (backup_dir.exists() || vibe_fs::is_link(&backup_dir)) {
        remove_path(&backup_dir)?;
    }

    refresh_git_origin(origin, &probe);
    write_skill_origin(skill_path, origin)?;
    Ok(())
}

fn update_from_command_source(
    skill_path: &Path,
    skill_id: &str,
    origin: &mut crate::models::origin::SkillOrigin,
) -> Result<(), VibeError> {
    let Some(source_path) = origin.source_path.clone() else {
        return Err(VibeError::Path(format!(
            "Skill {} 缺少 source_path，无法执行更新命令",
            skill_id
        )));
    };
    let source_path = Path::new(&source_path);

    let Some(command) = origin.update_command.clone() else {
        return Err(VibeError::Path(format!(
            "Skill {} 缺少 update_command，无法自动更新",
            skill_id
        )));
    };

    // 外部 CLI（如 `skills`）需要项目上下文，从 source_path 向上查找项目根目录作为 cwd
    let run_cwd = find_project_root_from(source_path).unwrap_or_else(|| source_path.to_path_buf());
    let command = ensure_non_interactive_flag(&command);
    run_update_command(&command, Some(&run_cwd))?;

    if vibe_fs::is_link(skill_path) {
        origin.last_checked_at = Some(crate::utils::datetime::chrono_now());
        if origin.trust_level.trim().is_empty() {
            origin.trust_level = "explicit".to_string();
        }
        write_skill_origin_sidecar(skill_path, origin)?;
        return Ok(());
    }

    if !source_path.exists() {
        return Err(VibeError::Path(format!(
            "更新命令执行后仍未找到来源目录：{}",
            source_path.display()
        )));
    }

    vibe_fs::clear_skill_dir_contents(skill_path)?;
    copy_skill_dir_all(source_path, skill_path)?;
    origin.last_checked_at = Some(crate::utils::datetime::chrono_now());
    if origin.trust_level.trim().is_empty() {
        origin.trust_level = "explicit".to_string();
    }
    write_skill_origin(skill_path, origin)?;
    Ok(())
}

#[tauri::command]
pub async fn delete_library_skill(skill_id: String) -> Result<(), VibeError> {
    tauri::async_runtime::spawn_blocking(move || delete_library_skill_sync(skill_id))
        .await
        .map_err(|error| VibeError::Path(format!("delete_library_skill task failed: {}", error)))?
}

fn delete_library_skill_sync(skill_id: String) -> Result<(), VibeError> {
    // SEC：skill_id 直接参与路径拼接，必须是纯目录名（防 `..`/绝对路径穿越删除）
    crate::utils::path::validate_skill_id(&skill_id)?;

    let vibe_dir = vibe_skills_dir()?;
    let skill_path = vibe_dir.join(&skill_id);

    // F28：悬空链接（目标已删）也要允许删除——只摘链接、跳过 trash 快照
    if !skill_path.exists() && vibe_fs::is_link(&skill_path) {
        let _ = vibe_fs::remove_symlink(&skill_path);
        let agents = load_agents()?;
        for agent in &agents {
            let link_path = Path::new(&agent.skills_dir).join(&skill_id);
            if vibe_fs::is_link(&link_path) {
                let _ = vibe_fs::remove_symlink(&link_path);
            }
        }
        invalidate_agents_cache();
        if let Err(e) = record_action(HistoryAction::Delete, &skill_id, None, None) {
            warn!("Failed to record Delete action: {}", e);
        }
        return Ok(());
    }

    if !skill_path.exists() {
        return Err(VibeError::SkillNotFound { skill_id });
    }

    let trash_root = vibe_dir.join(".trash");
    let trash_dir = trash_root.join(&skill_id);
    // M4：若已有旧快照（更早一次已撤销的删除留下的），先挪到带时间戳的归档名，
    // 避免抹掉旧快照导致深层撤销链失效
    if trash_dir.exists() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let stale = trash_root.join(format!("{}_{}_stale", skill_id, stamp));
        fs::rename(&trash_dir, &stale)?;
    }
    fs::create_dir_all(&trash_root)?;
    copy_dir_all(&skill_path, &trash_dir)?;

    let agents = load_agents()?;
    for agent in &agents {
        let link_path = Path::new(&agent.skills_dir).join(&skill_id);
        if vibe_fs::is_link(&link_path) {
            let _ = vibe_fs::remove_symlink(&link_path);
        }
    }
    // M1：摘除全部 agent 链接后同步失效 agents 缓存，否则 linked_skills 过期
    invalidate_agents_cache();

    fs::remove_dir_all(&skill_path)?;

    if let Err(e) = record_action(HistoryAction::Delete, &skill_id, None, None) {
        warn!("Failed to record Delete action: {}", e);
    }

    Ok(())
}

/// 删除一个项目作用域来源的 skill 目录（移入 trash，可找回）。
/// 仅允许删除配置的项目根下的 skill 目录，路径做沙箱校验。
#[tauri::command]
pub async fn delete_project_source(skill_id: String, source_path: String) -> Result<(), VibeError> {
    tauri::async_runtime::spawn_blocking(move || delete_project_source_sync(&skill_id, &source_path))
        .await
        .map_err(|error| VibeError::Path(format!("delete_project_source task failed: {}", error)))?
}

fn delete_project_source_sync(skill_id: &str, source_path: &str) -> Result<(), VibeError> {
    // SEC：skill_id 参与路径拼接与历史回放
    crate::utils::path::validate_skill_id(skill_id)?;

    // 1. 路径沙箱：仅允许删除配置的项目根下的 skill 目录
    let config = load_config()?;
    let target = Path::new(source_path);
    let within_project = project_skill_roots(&config)
        .iter()
        .any(|root| vibe_fs::is_path_within(target, root));
    if !within_project {
        return Err(VibeError::Path(format!(
            "Refusing to delete source outside project roots: {}",
            source_path
        )));
    }

    // 2. 目标必须是 skill 目录（或链接位），且目录名与 skill_id 一致
    if target.file_name().and_then(|name| name.to_str()) != Some(skill_id) {
        return Err(VibeError::Path(format!(
            "Source path does not point to skill folder '{}': {}",
            skill_id, source_path
        )));
    }
    // v0.4：项目链接位（已转链/死链）也允许删除——rename 进 trash 的是链接本身，
    // undo 时按快照形态重建（restore_snapshot 识别 symlink 快照）
    if !target.is_dir() && !vibe_fs::is_link(target) {
        return Err(VibeError::SkillNotFound {
            skill_id: skill_id.to_string(),
        });
    }

    // 3. 移入 trash（可恢复）
    trash_project_source(target, skill_id)?;

    // H5：记录历史（undo 从 .trash/project-sources/{id}-* 恢复到原路径）。
    // v0.4：结构化 target_* 供历史页友好名展示（尽力派生，失败不阻塞）
    let (target_root, target_subdir) = derive_project_target_fields(&config, target);
    if let Err(e) = crate::utils::history::record_action_for_project(
        HistoryAction::DeleteProjectSource,
        skill_id,
        None,
        Some("delete"),
        Some(source_path),
        target_root.as_deref(),
        target_subdir.as_deref(),
    ) {
        warn!("Failed to record DeleteProjectSource action: {}", e);
    }

    Ok(())
}

/// 从来源路径反推 (项目根, 技能子目录)：仅当子目录命中**沙箱校验集**时返回，
/// 否则 (None, None)。历史回放用——宽进语义，遗留目录（`.github/skills`、
/// 已禁用 agent 的约定目录）条目仍需能反解出 target_root/target_subdir。
fn derive_project_target_fields(
    config: &crate::utils::config::Config,
    target: &Path,
) -> (Option<String>, Option<String>) {
    let sandbox = project_skill_subdir_sandbox(config);
    for root in config.project_roots.iter() {
        let Ok(expanded) = crate::utils::path::expand_tilde(root) else {
            continue;
        };
        // parent(parent(skill dir)) = skills 子目录
        let Some(skills_dir) = target.parent() else { continue };
        let Ok(relative) = skills_dir.strip_prefix(&expanded) else {
            continue;
        };
        let relative_str = relative.to_string_lossy().replace('\\', "/");
        if sandbox.iter().any(|s| s == &relative_str) {
            return (Some(crate::utils::target::normalize_root_str(root)), Some(relative_str));
        }
    }
    (None, None)
}

/// 将项目来源的 skill 目录移入 trash（优先 rename，跨卷退化为复制+删除）。
fn trash_project_source(target: &Path, skill_id: &str) -> Result<(), VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    let trash_root = vibe_dir.join(".trash").join("project-sources");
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

    match fs::rename(target, &trash_path) {
        Ok(()) => Ok(()),
        Err(rename_error) => {
            // 跨卷退化：先复制、后删源；M6：保留复制阶段真实错误上下文
            copy_skill_dir_all(target, &trash_path).map_err(|copy_error| {
                let _ = fs::remove_dir_all(&trash_path);
                VibeError::Path(format!(
                    "跨卷快照失败：rename: {}；copy: {}",
                    rename_error, copy_error
                ))
            })?;
            fs::remove_dir_all(target)?;
            Ok(())
        }
    }
}

/// Restore a deleted skill from trash snapshot
pub fn restore_from_trash(skill_id: &str) -> Result<(), VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    let trash_dir = vibe_dir.join(".trash").join(skill_id);
    let restore_to = vibe_dir.join(skill_id);

    if !trash_dir.exists() {
        return Err(VibeError::History(format!(
            "No snapshot found for skill '{}'",
            skill_id
        )));
    }

    // M4：目标已存在时（用户删除后重建过同名目录）先把现目录归档，
    // 避免与旧快照「合并」成杂交体后销毁唯一快照、无法二次仲裁
    if restore_to.exists() || vibe_fs::is_link(&restore_to) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let archived = vibe_dir.join(format!("{}.pre-restore-{}", skill_id, stamp));
        if vibe_fs::is_link(&restore_to) {
            vibe_fs::remove_symlink(&restore_to)?;
        } else {
            fs::rename(&restore_to, &archived)?;
        }
    }

    copy_dir_all(&trash_dir, &restore_to)?;
    fs::remove_dir_all(&trash_dir)?;

    Ok(())
}

/// Move a skill to trash (for redo of undo-delete)
pub fn move_to_trash(skill_id: &str) -> Result<(), VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    let skill_path = vibe_dir.join(skill_id);
    let trash_root = vibe_dir.join(".trash");
    let trash_dir = trash_root.join(skill_id);

    if !skill_path.exists() {
        return Ok(());
    }

    // M5：与 delete_library_skill_sync 的 stale 归档策略对齐——
    // 无条件销毁既有快照会让 Delete→undo→改动→redo 链路丢失可恢复内容
    if trash_dir.exists() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let stale = trash_root.join(format!("{}_{}_stale", skill_id, stamp));
        fs::rename(&trash_dir, &stale)?;
    }
    fs::create_dir_all(&trash_root)?;
    copy_dir_all(&skill_path, &trash_dir)?;
    fs::remove_dir_all(&skill_path)?;

    Ok(())
}

struct SkillEntry {
    name: String,
    description: String,
    path: String,
    sources: Vec<SkillSource>,
    license: Option<String>,
    compatibility: Option<String>,
    metadata: Option<HashMap<String, String>>,
    has_scripts: bool,
    has_references: bool,
    has_assets: bool,
    modified_at: String,
}

fn source_kind_for(source_id: &str) -> String {
    if source_id == "vibe-lib" {
        "library".to_string()
    } else if source_id.starts_with("project:") {
        "project".to_string()
    } else if source_id.starts_with("external:") {
        "external".to_string()
    } else if source_id.starts_with("claude-plugin:") || source_id.starts_with("codex-plugin:") {
        "marketplace".to_string()
    } else {
        "agent".to_string()
    }
}

fn external_source_id(agent_id: &str, dir: &Path) -> String {
    format!(
        "external:{}:{}",
        agent_id,
        dir.to_string_lossy().replace('\\', "/")
    )
}

fn scan_project_sources(
    map: &mut HashMap<String, SkillEntry>,
    hash_cache: &mut crate::utils::hash::HashCache,
) -> Result<(), VibeError> {
    let config = load_config()?;
    // v0.4 重构：扫描目录列表 = 启用派生集（enabled agent 的 project_subdir ∪ 通用
    // "skills"）——装了哪个 agent 就扫哪个目录，`.github/skills` 不再主动扫描。
    let subdirs = enabled_project_skill_subdirs(&config);

    for root in project_skill_roots(&config) {
        let root_id = format!("project:{}", root.to_string_lossy().replace('\\', "/"));
        for relative in &subdirs {
            let skill_root = root.join(relative);
            if !skill_root.exists() || !skill_root.is_dir() {
                continue;
            }

            scan_directory(
                &skill_root,
                &root_id,
                map,
                0,
                &mut std::collections::HashSet::new(),
                hash_cache,
                None,
                None,
            )?;
        }
    }
    Ok(())
}

/// 读取 Claude Code 的 enabledPlugins 配置
/// 从 ~/.claude/settings.json 读取 enabledPlugins 字段
/// 返回 Map<plugin_key, enabled>，plugin_key 格式为 "name@marketplace"
fn read_claude_enabled_plugins() -> Result<HashMap<String, bool>, VibeError> {
    let home_dir = dirs::home_dir().ok_or_else(|| VibeError::Path("Home directory not found".to_string()))?;
    let settings_path = home_dir.join(".claude").join("settings.json");

    if !settings_path.exists() {
        return Ok(HashMap::new());
    }

    let content = fs::read_to_string(&settings_path)?;
    let settings: serde_json::Value = serde_json::from_str(&content)
        .map_err(|e| VibeError::Path(format!("Failed to parse Claude settings.json: {}", e)))?;

    let mut result = HashMap::new();

    if let Some(enabled_plugins) = settings.get("enabledPlugins").and_then(|v| v.as_object()) {
        for (key, value) in enabled_plugins {
            if let Some(enabled) = value.as_bool() {
                result.insert(key.clone(), enabled);
            }
        }
    }

    Ok(result)
}

/// 读取 Codex 的 plugin enabled 配置
/// 从 ~/.codex/config.toml 读取 [plugins."name@marketplace"] 段落
/// 返回 Map<plugin_key, enabled>
fn read_codex_plugin_enabled() -> Result<HashMap<String, bool>, VibeError> {
    let home_dir = dirs::home_dir().ok_or_else(|| VibeError::Path("Home directory not found".to_string()))?;
    let config_path = home_dir.join(".codex").join("config.toml");

    if !config_path.exists() {
        return Ok(HashMap::new());
    }

    let content = fs::read_to_string(&config_path)?;
    let config: toml::Value = toml::from_str(&content)
        .map_err(|e| VibeError::Path(format!("Failed to parse Codex config.toml: {}", e)))?;

    let mut result = HashMap::new();

    if let Some(plugins) = config.get("plugins").and_then(|v| v.as_table()) {
        for (key, value) in plugins {
            if let Some(enabled) = value.get("enabled").and_then(|v| v.as_bool()) {
                result.insert(key.clone(), enabled);
            }
        }
    }

    Ok(result)
}

/// 按完整配置键 "{plugin}@{marketplace}" 精确匹配插件启用状态。
/// （F17：模糊匹配已移除——市场名与插件名不同时（如 ruflo-core@ruflo）只有精确匹配才可靠，
/// 旧模糊回退会按 HashMap 无序迭代返回任意市场的同名插件状态。）
fn lookup_plugin_enabled_exact(
    enabled_map: &HashMap<String, bool>,
    plugin_name: &str,
    marketplace: &str,
) -> Option<bool> {
    enabled_map.get(&format!("{}@{}", plugin_name, marketplace)).copied()
}

/// 扫描 Claude Plugin 和 Codex Plugin 市场安装的 skill
/// Claude 目录结构: ~/.claude/plugins/cache/{marketplace}/{plugin-name}/{version}/skills/{skill-name}/SKILL.md
///   - 官方状态文件 ~/.claude/plugins/installed_plugins.json 记录每个插件的活跃版本（installPath）；
///     旧版本目录会被打上 .orphaned_at 标记，随后被官方清理。
/// Codex 目录结构: ~/.codex/plugins/cache/{marketplace}/{plugin-name}/{version}/skills/{skill-name}/SKILL.md
///   - 版本目录名可能是 "latest"；临时安装目录形如 plugin-install-XXXXXX，需要跳过。
fn scan_plugin_marketplace_skills(
    map: &mut HashMap<String, SkillEntry>,
    hash_cache: &mut crate::utils::hash::HashCache,
) -> Result<(), VibeError> {
    // F22：尊重 CLAUDE_CONFIG_DIR / CODEX_HOME 环境变量重定向（缺省回退家目录）
    let claude_home = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")))
        .ok_or_else(|| VibeError::Path("Home directory not found".to_string()))?;
    let codex_home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".codex")))
        .ok_or_else(|| VibeError::Path("Home directory not found".to_string()))?;

    // 扫描 Claude Plugin（优先使用官方 installed_plugins.json 确定活跃版本）
    let claude_plugins_dir = claude_home.join("plugins").join("cache");
    let claude_active = load_claude_active_versions();
    scan_plugin_directory(&claude_plugins_dir, "claude-plugin", "claude", claude_active.as_ref(), map, hash_cache)?;

    // 扫描 Codex Plugin
    let codex_plugins_dir = codex_home.join("plugins").join("cache");
    scan_plugin_directory(&codex_plugins_dir, "codex-plugin", "codex", None, map, hash_cache)?;

    Ok(())
}

/// F22：环境变量重定向后的 Claude 插件缓存根（用于 vendor 前缀判定）
fn claude_plugins_cache_root() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")))?;
    Some(home.join("plugins").join("cache"))
}

/// 插件扫描上下文：让 scan_directory 能为 SkillSource 填充插件身份信息
#[derive(Debug, Clone)]
struct PluginScanContext {
    /// 来源 id，保持既有格式 "claude-plugin:{marketplace}" / "codex-plugin:{marketplace}"
    from_id: String,
    /// 插件厂商：claude / codex
    vendor: &'static str,
    marketplace: String,
    plugin_name: String,
    version: Option<String>,
}

#[derive(serde::Deserialize)]
struct ClaudeInstalledPluginsFile {
    #[serde(default)]
    plugins: HashMap<String, Vec<ClaudePluginInstallEntry>>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudePluginInstallEntry {
    #[serde(default)]
    install_path: String,
    /// 安装作用域（user/project/local/managed）。升级时要按作用域指定，
    /// 否则同一插件的 project/local 安装不会被更新（官方解析：-s 缺省 auto-detect）。
    #[serde(default)]
    scope: String,
}

/// 读取 Claude Code 官方 installed_plugins.json，
/// 返回 Map<插件根目录(cache/{marketplace}/{plugin}), 活跃版本目录>。
/// 文件缺失或解析失败时返回 None（调用方退回到「选最高版本」的启发式）。
fn load_claude_active_versions() -> Option<HashMap<std::path::PathBuf, std::path::PathBuf>> {
    // F22：与扫描一致，尊重 CLAUDE_CONFIG_DIR 重定向
    let claude_home = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".claude")))?;
    let path = claude_home.join("plugins").join("installed_plugins.json");
    let content = fs::read_to_string(path).ok()?;
    let parsed: ClaudeInstalledPluginsFile = serde_json::from_str(&content).ok()?;
    let mut result = HashMap::new();
    for entries in parsed.plugins.values() {
        for entry in entries {
            if entry.install_path.is_empty() {
                continue;
            }
            let version_dir = std::path::PathBuf::from(&entry.install_path);
            // installPath 指向 .../cache/{marketplace}/{plugin}/{version}
            if let Some(plugin_root) = version_dir.parent() {
                result.insert(vibe_fs::normalize_path(plugin_root), version_dir);
            }
        }
    }
    Some(result)
}

/// 是否为临时安装目录（Codex 安装过程中的 plugin-install-XXXX 随机目录）
fn is_temp_plugin_dir_name(name: &str) -> bool {
    name.starts_with("plugin-install-") || name.starts_with(".tmp")
}

/// 版本目录是否已被官方标记为孤儿（不再使用，等待清理）
fn is_orphaned_version_dir(dir: &Path) -> bool {
    dir.join(".orphaned_at").exists()
}

/// 版本字符串比较：按数字段比较（"0.10.0" > "0.9.0"），非数字段按字典序；
/// 用于多版本缓存且无官方记录时挑选最新版本。
/// 版本目录名不保证是 semver（可能是 local/latest/unknown/commit-SHA/hash），
/// 因此对文本版本宽容处理：纯数字版本视为更新，两个文本版本按字典序。
fn compare_version_strings(a: &str, b: &str) -> std::cmp::Ordering {
    let parse_segments = |s: &str| -> Vec<(u64, String)> {
        s.split(|c: char| c == '.' || c == '-' || c == '_')
            .map(|seg| match seg.parse::<u64>() {
                Ok(n) => (n, String::new()),
                Err(_) => (u64::MAX, seg.to_lowercase()),
            })
            .collect()
    };
    let (sa, sb) = (parse_segments(a), parse_segments(b));
    let numeric = |segs: &[(u64, String)]| segs.iter().all(|(n, _)| *n != u64::MAX);
    match (numeric(&sa), numeric(&sb)) {
        // 两边都是纯数字版本：按数值段比较
        (true, true) => {
            let ord = sa.cmp(&sb);
            if ord == std::cmp::Ordering::Equal { a.cmp(b) } else { ord }
        }
        // 数字版本优先于文本版本标记
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        // 两边都是文本标记（local/latest/SHA…）：字典序兜底
        (false, false) => a.cmp(b),
    }
}

/// 为一个插件根目录挑选应扫描的版本目录：
/// 跳过临时目录、孤儿目录与 skills 容器；多个候选时取版本最高者。
/// （skills 是技能容器而非版本目录，若混入候选会把旧布局误判为多版本）
fn pick_active_version_dirs(plugin_root: &Path) -> Vec<(String, std::path::PathBuf)> {
    let Ok(entries) = fs::read_dir(plugin_root) else {
        return Vec::new();
    };
    let mut candidates: Vec<(String, std::path::PathBuf)> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .filter(|path| !is_orphaned_version_dir(path))
        .filter_map(|path| {
            let name = path.file_name()?.to_string_lossy().to_string();
            if is_temp_plugin_dir_name(&name) || name.starts_with('.') || name == "skills" {
                return None;
            }
            Some((name, path))
        })
        .collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    // F5：同为文本标记（local/latest/SHA…）时字典序不可靠（"local" > "latest"），
    // 改按目录 mtime 取最近写入者；纯数字段比较仍优先
    candidates.sort_by(|a, b| {
        let a_text = !a.0.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
        let b_text = !b.0.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
        if a_text && b_text {
            let am = fs::metadata(&a.1).and_then(|m| m.modified()).ok();
            let bm = fs::metadata(&b.1).and_then(|m| m.modified()).ok();
            match (am, bm) {
                (Some(x), Some(y)) => x.cmp(&y),
                _ => compare_version_strings(&a.0, &b.0),
            }
        } else {
            compare_version_strings(&a.0, &b.0)
        }
    });
    // 只保留最高版本；同目录名不会重复
    vec![candidates.pop().expect("candidates 非空")]
}

/// 扫描插件目录中的 skill
/// 目录结构：{marketplace}/{plugin-name}/[{version}/]skills/
/// 多版本缓存只扫描活跃版本（Claude 以 installed_plugins.json 为准；
/// 无记录时取非孤儿的最高版本），避免同一技能在多个版本下重复出现。
fn scan_plugin_directory(
    plugins_dir: &Path,
    plugin_type: &str,
    vendor: &'static str,
    active_versions: Option<&HashMap<std::path::PathBuf, std::path::PathBuf>>,
    map: &mut HashMap<String, SkillEntry>,
    hash_cache: &mut crate::utils::hash::HashCache,
) -> Result<(), VibeError> {
    if !plugins_dir.exists() || !plugins_dir.is_dir() {
        return Ok(());
    }

    // 遍历第一层目录（marketplace）
    // F14：单个目录读取失败（权限等）只降级为警告，不绑架整次扫描
    let Ok(first_level_iter) = fs::read_dir(plugins_dir) else {
        tracing::warn!("插件市场目录不可读，跳过：{}", plugins_dir.display());
        return Ok(());
    };
    for first_level_entry in first_level_iter {
        let first_level_entry = match first_level_entry {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!("插件市场目录条目读取失败，跳过：{}", e);
                continue;
            }
        };
        let first_level_path = first_level_entry.path();
        if !first_level_path.is_dir() {
            continue;
        }
        let first_level_name = first_level_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if first_level_name.starts_with('.') || is_temp_plugin_dir_name(&first_level_name) {
            continue;
        }

        // 遍历第二层目录（plugin-name）——F14：读取失败降级为警告继续
        let Ok(second_level_iter) = fs::read_dir(&first_level_path) else {
            tracing::warn!("插件目录不可读，跳过：{}", first_level_path.display());
            continue;
        };
        for second_level_entry in second_level_iter {
            let second_level_entry = match second_level_entry {
                Ok(e) => e,
                Err(e) => {
                    tracing::warn!("插件目录条目读取失败，跳过：{}", e);
                    continue;
                }
            };
            let second_level_path = second_level_entry.path();
            if !second_level_path.is_dir() {
                continue;
            }
            // 跳过临时安装目录（如 Codex 的 plugin-install-XXXX，内含未完成的安装副本）
            let second_level_name = second_level_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if second_level_name.starts_with('.') || is_temp_plugin_dir_name(&second_level_name) {
                continue;
            }

            let plugin_name_for = |p: &Path| {
                p.file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default()
            };

            // 检查是否有 skills 目录（直接在第二层，未分版本的旧布局）
            let skills_dir = second_level_path.join("skills");
            if skills_dir.exists() && skills_dir.is_dir() {
                let ctx = PluginScanContext {
                    from_id: format!("{}:{}", plugin_type, first_level_name),
                    vendor,
                    marketplace: first_level_name.clone(),
                    plugin_name: plugin_name_for(&second_level_path),
                    version: None,
                };
                scan_directory(
                    &skills_dir,
                    &ctx.from_id,
                    map,
                    0,
                    &mut std::collections::HashSet::new(),
                    hash_cache,
                    None,
                    Some(&ctx),
                )?;
                continue;
            }

            // 收集版本目录并确定要扫描的版本集合：
            // 1) 有官方活跃版本记录且目录仍存在 → 只扫它
            // 2) 否则（无记录/记录已失效）跳过孤儿/临时目录后取最高版本
            let official_active = active_versions
                .and_then(|m| m.get(&vibe_fs::normalize_path(&second_level_path)))
                .filter(|dir| dir.is_dir())
                .cloned();
            let versions_to_scan: Vec<std::path::PathBuf> = match official_active {
                Some(active_dir) => vec![active_dir],
                None => pick_active_version_dirs(&second_level_path)
                    .into_iter()
                    .map(|(_, path)| path)
                    .collect(),
            };

            for version_dir in versions_to_scan {
                let skills_dir = version_dir.join("skills");
                if !skills_dir.exists() || !skills_dir.is_dir() {
                    continue;
                }
                let ctx = PluginScanContext {
                    from_id: format!("{}:{}", plugin_type, first_level_name),
                    vendor,
                    marketplace: first_level_name.clone(),
                    plugin_name: plugin_name_for(&second_level_path),
                    version: version_dir
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string()),
                };
                scan_directory(
                    &skills_dir,
                    &ctx.from_id,
                    map,
                    0,
                    &mut std::collections::HashSet::new(),
                    hash_cache,
                    None,
                    Some(&ctx),
                )?;
            }
        }
    }

    Ok(())
}

/// 递归扫描目录，找到所有包含 SKILL.md 的子目录
/// plugin_ctx 非 None 时表示处于插件市场缓存内，SkillSource 会携带插件身份信息
#[allow(clippy::too_many_arguments)]
fn scan_directory(
    dir: &Path,
    source_id: &str,
    map: &mut HashMap<String, SkillEntry>,
    depth: usize,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
    hash_cache: &mut crate::utils::hash::HashCache,
    ignored_root_dirs: Option<&std::collections::HashSet<String>>,
    plugin_ctx: Option<&PluginScanContext>,
) -> Result<(), VibeError> {
    if !dir.exists() {
        return Ok(());
    }

    if depth > MAX_SCAN_DEPTH || !visited.insert(vibe_fs::normalize_path(dir)) {
        return Ok(());
    }

    // F14：目录不可读时降级为警告（一个权限受限的 agent/项目目录
    // 不应让整次 list_skills 失败、全部技能不可见）
    let Ok(read_iter) = fs::read_dir(dir) else {
        tracing::warn!("scan_directory: 目录不可读，跳过：{}（source={}）", dir.display(), source_id);
        return Ok(());
    };
    for entry in read_iter {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!("scan_directory: 条目读取失败，跳过：{}", e);
                continue;
            }
        };
        let path = entry.path();

        if !path.is_dir() && !vibe_fs::is_link(&path) {
            continue;
        }

        let id = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();

        if id.starts_with('.') {
            continue;
        }

        // Legacy agent mirror directories (`~/.vibe-skills/{agent_id}/...`) are
        // not center-library skill entities. Keeping them out of vibe-lib scan
        // avoids merging mirrored agent links into the canonical skill list.
        if depth == 0
            && source_id == "vibe-lib"
            && ignored_root_dirs
                .map(|ignored| ignored.contains(&id))
                .unwrap_or(false)
        {
            continue;
        }

        let is_link = vibe_fs::is_link(&path);
        // v0.4（评审 P1-5）：不再跳过项目来源下的 symlink——「已转为链接/链接已失效」
        // 两态与摘链动作（detach_project_link）都依赖扫描数据；行为与 agent 目录对齐
        // （断链走下方 broken 分支，正常链接解析 SKILL.md/哈希时跟随）。
        let symlink_target = if is_link {
            vibe_fs::read_link_target(&path)
                .ok()
                .map(|p| p.to_string_lossy().to_string())
        } else {
            None
        };

        let is_broken_link = is_link
            && symlink_target
                .as_ref()
                .map(|target| !vibe_fs::normalize_path(Path::new(target)).exists())
                .unwrap_or(true);

        if is_broken_link {
            let modified_at = get_modified_at(&path);
            let origin = read_skill_origin(&path);
            let trust_level = trust_level_for(origin.as_ref());
            let update_status = update_status_for(origin.as_ref(), Some(&path));
            let source = SkillSource {
                from: source_id.to_string(),
                source_kind: source_kind_for(source_id),
                path: path.to_string_lossy().to_string(),
                name: id.clone(),
                description: String::new(),
                is_symlink: true,
                symlink_target,
                content_hash: String::new(),
                modified_at: modified_at.clone(),
                trust_level,
                update_status,
                origin,
                plugin_vendor: plugin_ctx.map(|c| c.vendor.to_string()),
                plugin_marketplace: plugin_ctx.map(|c| c.marketplace.clone()),
                plugin_name: plugin_ctx.map(|c| c.plugin_name.clone()),
                plugin_version: plugin_ctx.and_then(|c| c.version.clone()),
            };

            map.entry(id.clone())
                .and_modify(|e| {
                    e.sources.push(source.clone());
                })
                .or_insert_with(|| SkillEntry {
                    name: id.clone(),
                    description: String::new(),
                    path: path.to_string_lossy().to_string(),
                    sources: vec![source],
                    license: None,
                    compatibility: None,
                    metadata: None,
                    has_scripts: false,
                    has_references: false,
                    has_assets: false,
                    modified_at,
                });
            continue;
        }

        let skill_md_path = path.join("SKILL.md");
        if skill_md_path.exists() {
            // F18：symlink_only 参数恒为 false（6 个调用点全部传 false），
            // 死分支已删除——agent 目录的真实副本由上层语义决定是否保留

            let (name, description, license, compatibility, metadata, _body) =
                parse_skill_md_full(&skill_md_path).unwrap_or_else(|_| {
                    (id.clone(), String::new(), None, None, None, String::new())
                });

            // P1：哈希缓存——三元组未变时复用真哈希，避免重复读文件
            let hash = crate::utils::hash::dir_hash_into(hash_cache, &path);
            let modified_at = get_modified_at(&path);
            let origin = read_skill_origin(&path);
            let trust_level = trust_level_for(origin.as_ref());
            let update_status = update_status_for(origin.as_ref(), Some(&path));

            let source = SkillSource {
                from: source_id.to_string(),
                source_kind: source_kind_for(source_id),
                path: path.to_string_lossy().to_string(),
                name: name.clone(),
                description: description.clone(),
                is_symlink: is_link,
                symlink_target,
                content_hash: hash,
                modified_at: modified_at.clone(),
                trust_level,
                update_status,
                origin,
                plugin_vendor: plugin_ctx.map(|c| c.vendor.to_string()),
                plugin_marketplace: plugin_ctx.map(|c| c.marketplace.clone()),
                plugin_name: plugin_ctx.map(|c| c.plugin_name.clone()),
                plugin_version: plugin_ctx.and_then(|c| c.version.clone()),
            };

            map.entry(id.clone())
                .and_modify(|e| {
                    e.sources.push(source.clone());
                })
                .or_insert_with(|| SkillEntry {
                    name,
                    description,
                    path: path.to_string_lossy().to_string(),
                    sources: vec![source],
                    license,
                    compatibility,
                    metadata,
                    has_scripts: path.join("scripts").is_dir(),
                    has_references: path.join("references").is_dir(),
                    has_assets: path.join("assets").is_dir(),
                    modified_at,
                });
        } else {
            scan_directory(
                &path,
                source_id,
                map,
                depth + 1,
                visited,
                hash_cache,
                ignored_root_dirs,
                plugin_ctx,
            )?;
        }
    }

    Ok(())
}

/// H2：每个 agent 只扫描一次链接目录，构建 skill_id → agent 列表映射
fn build_linked_agents_map(agents: &[crate::models::agent::Agent]) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for agent in agents {
        if !agent.detected {
            continue;
        }
        for skill_id in crate::utils::config::scan_linked_skills(Path::new(&agent.skills_dir)) {
            map.entry(skill_id).or_default().push(agent.id.clone());
        }
    }
    map
}

fn get_modified_at(path: &Path) -> String {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .map(datetime::system_time_to_iso)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(path: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(args)
            .output()
            .expect("git should start");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn mock_git_update_is_detected() {
        let root = std::env::temp_dir().join(format!("qs-vibe-mg-mock-update-{}", Uuid::new_v4()));
        let source = root.join("source");
        let clone = root.join("clone");
        let destination = root.join("library-skill");
        fs::create_dir_all(&source).unwrap();
        fs::write(
            source.join("SKILL.md"),
            "---\nname: mock-skill\ndescription: initial\n---\n",
        )
        .unwrap();

        git(&source, &["init", "-b", "main"]);
        git(&source, &["config", "user.email", "mock@example.com"]);
        git(&source, &["config", "user.name", "mock"]);
        git(&source, &["add", "."]);
        git(&source, &["commit", "-m", "initial"]);
        let output = Command::new("git")
            .args(["clone", "-q"])
            .arg(&source)
            .arg(&clone)
            .output()
            .unwrap();
        assert!(output.status.success());
        fs::create_dir_all(&destination).unwrap();
        fs::copy(source.join("SKILL.md"), destination.join("SKILL.md")).unwrap();

        fs::write(
            source.join("SKILL.md"),
            "---\nname: mock-skill\ndescription: updated\n---\n",
        )
        .unwrap();
        git(&source, &["add", "."]);
        git(&source, &["commit", "-m", "update"]);

        let mut origin = crate::models::origin::SkillOrigin {
            method: SOURCE_METHOD_GIT.to_string(),
            provider: Some("local".to_string()),
            url: Some(source.to_string_lossy().to_string()),
            commit: git_output(&clone, &["rev-parse", "HEAD"]),
            branch: Some("main".to_string()),
            installed_at: datetime::chrono_now(),
            installed_by: Some("test".to_string()),
            trust_level: "explicit".to_string(),
            source_path: Some(clone.to_string_lossy().to_string()),
            command: None,
            update_command: Some("git pull --ff-only".to_string()),
            package_name: None,
            version: None,
            last_checked_at: None,
        };

        let result = check_git_source_update("mock-skill", &origin, datetime::chrono_now()).unwrap();
        assert!(result.available);
        assert!(result.current_commit.is_some());
        assert!(result.remote_commit.is_some());
        assert_ne!(result.current_commit, result.remote_commit);

        update_from_git_source(&destination, "mock-skill", &mut origin, false).unwrap();
        let updated_skill = fs::read_to_string(destination.join("SKILL.md")).unwrap();
        assert!(updated_skill.contains("description: updated"));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mock_git_update_ignores_commits_outside_the_skill_subtree() {
        // 回归：monorepo 源仓库里别处的提交（真实现象：aws-i18n-tools / wps-docs 改完，
        // java-thread-audit 就显示「有更新」，点更新只是把整仓库拉平）不应计为本技能更新。
        let root = std::env::temp_dir().join(format!("qs-vibe-mg-mock-subtree-{}", Uuid::new_v4()));
        let source = root.join("source");
        let clone = root.join("clone");
        let skill_subdir = "plugins/java-audit/skills/java-thread-audit";
        let skill_file = source.join(skill_subdir).join("SKILL.md");

        fs::create_dir_all(source.join(skill_subdir)).unwrap();
        fs::create_dir_all(source.join("plugins/vision/mcp")).unwrap();
        fs::write(&skill_file, "---\nname: mock-subtree\ndescription: initial\n---\n").unwrap();
        fs::write(source.join("plugins/vision/mcp/vision-mcp.ts"), "export const x = 1;\n").unwrap();
        git(&source, &["init", "-b", "main"]);
        git(&source, &["config", "user.email", "mock@example.com"]);
        git(&source, &["config", "user.name", "mock"]);
        git(&source, &["add", "."]);
        git(&source, &["commit", "-m", "initial"]);

        let output = Command::new("git")
            .args(["clone", "-q"])
            .arg(&source)
            .arg(&clone)
            .output()
            .unwrap();
        assert!(output.status.success());

        // 真实场景：origin.source_path 指向 monorepo 内的技能子目录（java-thread-audit 实测）
        let origin = crate::utils::origin::build_install_origin(&clone.join(skill_subdir));
        assert_eq!(origin.method, SOURCE_METHOD_GIT);
        assert_eq!(origin.branch.as_deref(), Some("main"));

        // 1) 上游只改了本技能子树之外的插件 → 不算本技能有更新
        fs::write(source.join("plugins/vision/mcp/vision-mcp.ts"), "export const x = 2;\n").unwrap();
        git(&source, &["commit", "-am", "unrelated"]);
        let result = check_git_source_update("mock-subtree", &origin, datetime::chrono_now()).unwrap();
        assert!(!result.available, "unrelated commit must not flag the skill");
        assert_eq!(result.current_commit, result.remote_commit);
        assert!(result.error.is_none());

        // 2) 上游真改了本技能内容 → 正常报有更新
        fs::write(&skill_file, "---\nname: mock-subtree\ndescription: updated\n---\n").unwrap();
        git(&source, &["commit", "-am", "skill change"]);
        let result = check_git_source_update("mock-subtree", &origin, datetime::chrono_now()).unwrap();
        assert!(result.available);
        assert!(result.current_commit.is_some());
        assert!(result.remote_commit.is_some());
        assert_ne!(result.current_commit, result.remote_commit);

        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn update_git_source_with_symlinked_library_path() {
        // 回归：引用安装的库条目是 symlink 且直接指向 git 源目录时，
        // 此前 normalize 把 symlink 解析到源目录，与源路径相等，
        // 被「Git 源路径与中心库路径相同」保护误拦（真实报错：更新 java-thread-audit 失败）。
        // 正确行为：走 is_link 分支只做 pull + 刷新 origin，不复制。
        let root = std::env::temp_dir().join(format!("qs-vibe-mg-symlink-update-{}", Uuid::new_v4()));
        let remote = root.join("remote");
        let source = root.join("source");
        let library_link = root.join("library-skill");
        fs::create_dir_all(&remote).unwrap();
        fs::write(
            remote.join("SKILL.md"),
            "---\nname: mock-skill\ndescription: initial\n---\n",
        )
        .unwrap();

        git(&remote, &["init", "-b", "main"]);
        git(&remote, &["config", "user.email", "mock@example.com"]);
        git(&remote, &["config", "user.name", "mock"]);
        git(&remote, &["add", "."]);
        git(&remote, &["commit", "-m", "initial"]);
        // 克隆出带 origin 跟踪分支的 git 源（与真实引用安装一致，pull 才可执行）
        let output = Command::new("git")
            .args(["clone", "-q"])
            .arg(&remote)
            .arg(&source)
            .output()
            .unwrap();
        assert!(output.status.success());

        // 中心库条目 = symlink 指向源目录（vs. 复制式安装的真实目录）
        vibe_fs::create_symlink(&source, &library_link).expect("symlink 创建失败");

        let mut origin = crate::models::origin::SkillOrigin {
            method: SOURCE_METHOD_GIT.to_string(),
            provider: Some("local".to_string()),
            url: Some(source.to_string_lossy().to_string()),
            commit: git_output(&source, &["rev-parse", "HEAD"]),
            branch: Some("main".to_string()),
            installed_at: datetime::chrono_now(),
            installed_by: Some("test".to_string()),
            trust_level: "explicit".to_string(),
            source_path: Some(source.to_string_lossy().to_string()),
            command: None,
            update_command: Some("git pull --ff-only".to_string()),
            package_name: None,
            version: None,
            last_checked_at: None,
        };

        let result = update_from_git_source(&library_link, "mock-skill", &mut origin, false);
        assert!(
            result.is_ok(),
            "symlink 指向源时应正常更新（pull + 刷新 origin），实际：{:?}",
            result.err()
        );
        assert!(origin.last_checked_at.is_some());

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn update_git_source_ignores_unrelated_dirty_files_in_monorepo() {
        // 回归：Git 源是 monorepo（一个仓库放多个插件）时，仓库其他位置的未提交修改
        // 不应拦住本技能的更新（真实报错：更新 java-thread-audit 失败，脏文件在 plugins/vision 下）。
        // 但技能自身子目录未提交时仍必须拦。
        let root = std::env::temp_dir().join(format!("qs-vibe-mg-monorepo-update-{}", Uuid::new_v4()));
        let remote = root.join("remote");
        let source = root.join("source");
        let skill_src_rel = "plugins/java-audit/skills/java-thread-audit";
        let skill_src = source.join(skill_src_rel);
        let dest = root.join("library-skill");
        fs::create_dir_all(remote.join(skill_src_rel)).unwrap();
        fs::create_dir_all(remote.join("plugins/vision/mcp")).unwrap();
        fs::write(
            remote.join(skill_src_rel).join("SKILL.md"),
            "---\nname: java-thread-audit\ndescription: initial\n---\n",
        )
        .unwrap();
        fs::write(remote.join("plugins/vision/mcp").join("vision-mcp.ts"), "export const x = 1;\n").unwrap();

        git(&remote, &["init", "-b", "main"]);
        git(&remote, &["config", "user.email", "mock@example.com"]);
        git(&remote, &["config", "user.name", "mock"]);
        git(&remote, &["add", "."]);
        git(&remote, &["commit", "-m", "initial"]);
        let output = Command::new("git")
            .args(["clone", "-q"])
            .arg(&remote)
            .arg(&source)
            .output()
            .unwrap();
        assert!(output.status.success());

        // 本地仓库其他插件有未提交修改，技能自身目录干净
        fs::write(source.join("plugins/vision/mcp").join("vision-mcp.ts"), "export const x = 2;\n").unwrap();
        // 远端技能有更新（不碰脏文件）
        fs::write(
            remote.join(skill_src_rel).join("SKILL.md"),
            "---\nname: java-thread-audit\ndescription: updated\n---\n",
        )
        .unwrap();
        git(&remote, &["add", "."]);
        git(&remote, &["commit", "-m", "skill update"]);

        fs::create_dir_all(&dest).unwrap();
        fs::write(
            dest.join("SKILL.md"),
            "---\nname: java-thread-audit\ndescription: initial\n---\n",
        )
        .unwrap();

        let mut origin = crate::models::origin::SkillOrigin {
            method: SOURCE_METHOD_GIT.to_string(),
            provider: Some("local".to_string()),
            url: Some(remote.to_string_lossy().to_string()),
            commit: git_output(&source, &["rev-parse", "HEAD"]),
            branch: Some("main".to_string()),
            installed_at: datetime::chrono_now(),
            installed_by: Some("test".to_string()),
            trust_level: "explicit".to_string(),
            source_path: Some(skill_src.to_string_lossy().to_string()),
            command: None,
            update_command: Some("git pull --ff-only".to_string()),
            package_name: None,
            version: None,
            last_checked_at: None,
        };

        update_from_git_source(&dest, "java-thread-audit", &mut origin, false)
            .expect("无关位置脏文件不应阻塞更新");
        assert!(fs::read_to_string(dest.join("SKILL.md")).unwrap().contains("description: updated"));

        // 技能自身子目录未提交 → 仍然 Conflict（错误里带上变更文件）
        fs::write(
            skill_src.join("SKILL.md"),
            "---\nname: java-thread-audit\ndescription: local-wip\n---\n",
        )
        .unwrap();
        let err = update_from_git_source(&dest, "java-thread-audit", &mut origin, false)
            .expect_err("技能自身未提交修改时不应静默覆盖");
        match err {
            VibeError::Conflict { details, .. } => {
                assert!(details.contains("未提交修改"), "实际：{details}");
                assert!(
                    details.replace('\\', "/").contains("java-thread-audit/SKILL.md"),
                    "报错应列出具体脏文件，实际：{details}"
                );
            }
            other => panic!("期望 Conflict，实际：{other:?}"),
        }
        // force 继续推进（此时 pull 无新提交，源工作区内容被当作事实来源）
        update_from_git_source(&dest, "java-thread-audit", &mut origin, true)
            .expect("force 应跳过前置脏检查");
        assert!(fs::read_to_string(dest.join("SKILL.md")).unwrap().contains("description: local-wip"));

        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn marketplace_update_also_refreshes_git_sourced_skill() {
        // 回归：插件页「更新此市场」对从 monorepo git 源引用安装的已认领技能也必须生效。
        // 旧实现只挑溯源 method==marketplace 的项，这类行被静默跳过：
        // 页面一直显示「有更新」，点了却返回 0 个并提示成功。
        let root = std::env::temp_dir().join(format!("qs-vibe-mg-mp-git-update-{}", Uuid::new_v4()));
        let remote = root.join("remote");
        let source = root.join("source");
        let skill_rel = "plugins/java-audit/skills/java-thread-audit";
        let library_dir = root.join("library");
        let library_link = library_dir.join("java-thread-audit");

        fs::create_dir_all(remote.join(skill_rel)).unwrap();
        fs::write(
            remote.join(skill_rel).join("SKILL.md"),
            "---\nname: java-thread-audit\ndescription: initial\n---\n",
        )
        .unwrap();
        git(&remote, &["init", "-b", "main"]);
        git(&remote, &["config", "user.email", "mock@example.com"]);
        git(&remote, &["config", "user.name", "mock"]);
        git(&remote, &["add", "."]);
        git(&remote, &["commit", "-m", "initial"]);
        let output = Command::new("git")
            .args(["clone", "-q"])
            .arg(&remote)
            .arg(&source)
            .output()
            .unwrap();
        assert!(output.status.success());

        // 库条目 = symlink 指向 git 工作区里的技能子目录（引用安装），溯源走 sidecar
        fs::create_dir_all(&library_dir).unwrap();
        vibe_fs::create_symlink(&source.join(skill_rel), &library_link).expect("symlink 创建失败");
        let origin = crate::models::origin::SkillOrigin {
            method: SOURCE_METHOD_GIT.to_string(),
            provider: Some("local".to_string()),
            url: Some(remote.to_string_lossy().to_string()),
            commit: git_output(&source, &["rev-parse", "HEAD"]),
            branch: Some("main".to_string()),
            installed_at: datetime::chrono_now(),
            installed_by: Some("test".to_string()),
            trust_level: "explicit".to_string(),
            source_path: Some(source.join(skill_rel).to_string_lossy().to_string()),
            command: None,
            update_command: Some("git pull --ff-only".to_string()),
            package_name: None,
            version: None,
            last_checked_at: None,
        };
        write_skill_origin_sidecar(&library_link, &origin).unwrap();

        // 市场上游发布新版本
        fs::write(
            remote.join(skill_rel).join("SKILL.md"),
            "---\nname: java-thread-audit\ndescription: updated\n---\n",
        )
        .unwrap();
        git(&remote, &["add", "."]);
        git(&remote, &["commit", "-m", "skill update"]);

        update_adopted_skill_from_marketplace(&library_link, "java-thread-audit", &origin)
            .expect("git 来源的已认领技能也应被市场更新拉动");

        assert!(
            fs::read_to_string(library_link.join("SKILL.md"))
                .unwrap()
                .contains("description: updated"),
            "引用安装的内容应随 pull 前进"
        );
        let refreshed = read_skill_origin(&library_link).expect("溯源应仍在 sidecar 可读");
        assert!(refreshed.last_checked_at.is_some());
        assert_eq!(
            refreshed.commit,
            git_output(&source, &["rev-parse", "HEAD"]),
            "溯源 commit 应刷新到 pull 后的 HEAD"
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn is_skills_cli_token_matches_versioned() {
        assert!(is_skills_cli_token("skills"));
        assert!(is_skills_cli_token("skills@latest"));
        assert!(is_skills_cli_token("skills@1.0.0"));
        assert!(!is_skills_cli_token("npx"));
        assert!(!is_skills_cli_token("add"));
    }

    #[test]
    fn extract_git_url_and_skill_from_skills_cli_versioned() {
        // owner/repo with --skill flag
        let result = extract_git_url_and_skill_from_skills_cli("npx skills@latest add mattpocock/skills --skill my-skill");
        assert!(result.is_some());
        let (url, skill) = result.unwrap();
        assert_eq!(url, "https://github.com/mattpocock/skills.git");
        assert_eq!(skill.as_deref(), Some("my-skill"));

        // 无 --skill：仍识别为 skills CLI 命令（URL 可用），技能名交调用方补齐
        let result = extract_git_url_and_skill_from_skills_cli("npx skills@latest add mattpocock/skills");
        assert_eq!(
            result,
            Some(("https://github.com/mattpocock/skills.git".to_string(), None))
        );

        // plain "skills" with --skill
        let result = extract_git_url_and_skill_from_skills_cli("npx skills add owner/repo --skill test");
        assert!(result.is_some());
        let (url, skill) = result.unwrap();
        assert_eq!(url, "https://github.com/owner/repo.git");
        assert_eq!(skill.as_deref(), Some("test"));

        // explicit git URL with --skill
        let result = extract_git_url_and_skill_from_skills_cli("npx skills@latest add https://github.com/foo/bar --skill baz");
        assert!(result.is_some());
        let (url, skill) = result.unwrap();
        assert_eq!(url, "https://github.com/foo/bar");
        assert_eq!(skill.as_deref(), Some("baz"));
    }

    #[test]
    fn ensure_non_interactive_flag_versioned() {
        let cmd = ensure_non_interactive_flag("npx skills@latest add mattpocock/skills");
        assert_eq!(cmd, "npx skills@latest add -y mattpocock/skills");

        // already has -y
        let cmd = ensure_non_interactive_flag("npx skills@latest add -y mattpocock/skills");
        assert_eq!(cmd, "npx skills@latest add -y mattpocock/skills");

        // plain "skills" still works
        let cmd = ensure_non_interactive_flag("npx skills add owner/repo");
        assert_eq!(cmd, "npx skills add -y owner/repo");
    }

    #[test]
    fn version_compare_handles_numeric_and_text_segments() {
        use std::cmp::Ordering;
        // 数字段按数值比较（修复 "0.10.0" < "0.9.0" 的字典序陷阱）
        assert_eq!(compare_version_strings("0.10.0", "0.9.0"), Ordering::Greater);
        assert_eq!(compare_version_strings("5.1.0", "5.1.0"), Ordering::Equal);
        assert_eq!(compare_version_strings("26.602.40724", "26.602.40723"), Ordering::Greater);
        // 非数字段（local/latest/unknown/SHA）回退字典序，不 panic
        assert_eq!(compare_version_strings("local", "latest"), Ordering::Greater);
        assert_eq!(compare_version_strings("abc123", "abc123"), Ordering::Equal);
        // 数字版本优先于文本版本
        assert_eq!(compare_version_strings("1.2.0", "unknown"), Ordering::Greater);
    }

    #[test]
    fn temp_plugin_dirs_are_detected() {
        assert!(is_temp_plugin_dir_name("plugin-install-kjmQs0"));
        assert!(is_temp_plugin_dir_name(".tmp-cache"));
        assert!(!is_temp_plugin_dir_name("browser"));
        assert!(!is_temp_plugin_dir_name("0.6.0"));
        assert!(!is_temp_plugin_dir_name("latest"));
    }

    #[test]
    fn orphaned_version_dirs_are_detected() {
        let root = std::env::temp_dir().join(format!("qs-vibe-mg-orphan-{}", Uuid::new_v4()));
        let active = root.join("0.6.0");
        let orphaned = root.join("0.1.0");
        fs::create_dir_all(&active).unwrap();
        fs::create_dir_all(&orphaned).unwrap();
        fs::write(orphaned.join(".orphaned_at"), "1785506842911").unwrap();

        assert!(!is_orphaned_version_dir(&active));
        assert!(is_orphaned_version_dir(&orphaned));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pick_active_version_dirs_skips_temp_orphan_and_picks_highest() {
        let root = std::env::temp_dir().join(format!("qs-vibe-mg-versions-{}", Uuid::new_v4()));
        for name in ["0.1.0", "0.6.0", "0.10.0", "plugin-install-x", ".hidden"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        fs::write(root.join("0.1.0").join(".orphaned_at"), "123").unwrap();
        fs::write(root.join("readme.md"), "x").unwrap(); // 文件不是目录，应被忽略

        let picked = pick_active_version_dirs(&root);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].0, "0.10.0"); // 数值比较：0.10 > 0.6 > 0.1
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pick_active_version_dirs_empty_when_missing() {
        let missing = std::env::temp_dir().join(format!("qs-vibe-mg-missing-{}", Uuid::new_v4()));
        assert!(pick_active_version_dirs(&missing).is_empty());
    }

    #[test]
    fn claude_installed_plugins_parse_camel_case_paths() {
        let json = r#"{
            "version": 2,
            "plugins": {
                "claude-hud@claude-hud": [{
                    "scope": "user",
                    "installPath": "C:\\Users\\u\\.claude\\plugins\\cache\\claude-hud\\claude-hud\\0.6.0",
                    "version": "0.6.0"
                }]
            }
        }"#;
        let parsed: ClaudeInstalledPluginsFile = serde_json::from_str(json).unwrap();
        let entries = parsed.plugins.get("claude-hud@claude-hud").unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].install_path.ends_with("0.6.0"));
    }

    #[test]
    fn resolve_plugin_skill_path_rejects_non_plugin_paths() {
        // 不含 skills 目录段的路径应报错而不是 panic
        let err = resolve_current_plugin_skill_path(Path::new("C:/not/a/plugin/skill"));
        assert!(err.is_err());
    }

    /// 构造与真实 Claude 插件缓存一致的目录结构：
    /// plugins/cache/{marketplace}/{plugin}/{version}/[.claude-plugin|.orphaned_at|skills]/...
    /// 复现 wps-docs 多版本缓存 + 认领失败问题。
    struct FakeClaudeCache {
        root: std::path::PathBuf,
    }

    impl FakeClaudeCache {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("qs-vibe-mg-claude-cache-{}", Uuid::new_v4()));
            let skill_dir = |version: &str| {
                root.join("plugins")
                    .join("cache")
                    .join("r-d-center")
                    .join("wps-docs")
                    .join(version)
                    .join("skills")
                    .join("custom-wps365-doc")
            };
            // 活跃版本 1.0.0：带 .claude-plugin 标记
            fs::create_dir_all(&skill_dir("1.0.0")).unwrap();
            fs::write(
                skill_dir("1.0.0").join("SKILL.md"),
                "---\nname: custom-wps365-doc\ndescription: x\n---\n",
            )
            .unwrap();
            fs::create_dir_all(
                root.join("plugins")
                    .join("cache")
                    .join("r-d-center")
                    .join("wps-docs")
                    .join("1.0.0")
                    .join(".claude-plugin"),
            )
            .unwrap();
            fs::write(
                root.join("plugins")
                    .join("cache")
                    .join("r-d-center")
                    .join("wps-docs")
                    .join("1.0.0")
                    .join(".claude-plugin")
                    .join("plugin.json"),
                "{}",
            )
            .unwrap();
            // 旧版本 0.1.0：已被官方标记孤儿（.orphaned_at）
            fs::create_dir_all(&skill_dir("0.1.0")).unwrap();
            fs::write(
                skill_dir("0.1.0").join("SKILL.md"),
                "---\nname: custom-wps365-doc\ndescription: old\n---\n",
            )
            .unwrap();
            fs::write(
                root.join("plugins")
                    .join("cache")
                    .join("r-d-center")
                    .join("wps-docs")
                    .join("0.1.0")
                    .join(".orphaned_at"),
                "1785506842911",
            )
            .unwrap();
            // 官方活跃版本记录：installPath 指向 1.0.0
            let install_path = root
                .join("plugins")
                .join("cache")
                .join("r-d-center")
                .join("wps-docs")
                .join("1.0.0")
                .to_string_lossy()
                .replace('\\', "/");
            fs::create_dir_all(root.join("plugins")).unwrap();
            fs::write(
                root.join("plugins").join("installed_plugins.json"),
                format!(
                    r#"{{"version":2,"plugins":{{"wps-docs@r-d-center":[{{"scope":"user","installPath":"{}","version":"1.0.0"}}]}}}}"#,
                    install_path
                ),
            )
            .unwrap();
            Self { root }
        }

        fn wps_docs_root(&self) -> std::path::PathBuf {
            self.root
                .join("plugins")
                .join("cache")
                .join("r-d-center")
                .join("wps-docs")
        }
    }

    impl Drop for FakeClaudeCache {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn resolve_plugin_skill_path_from_versioned_source_path() {
        // 扫描器只会扫活跃版本，source.path 形如 cache/{m}/{p}/{v}/skills/{skill}（已含版本段）。
        // 回归：此类路径此前被误当旧布局，二次拼接 skills 段导致解析失败
        //（真实报错：No valid plugin source found for skill custom-wps365-doc）。
        let _guard = crate::utils::test_env::env_lock();
        let cache = FakeClaudeCache::new();
        std::env::set_var("CLAUDE_CONFIG_DIR", &cache.root);

        let source = cache
            .wps_docs_root()
            .join("1.0.0")
            .join("skills")
            .join("custom-wps365-doc");
        let resolved = resolve_current_plugin_skill_path(&source).expect("版本化路径应解析成功");
        assert_eq!(resolved, source);

        // stale origin：记录的路径在已被孤儿化的 0.1.0，仍应解析回当前活跃版本 1.0.0
        let stale = cache
            .wps_docs_root()
            .join("0.1.0")
            .join("skills")
            .join("custom-wps365-doc");
        let resolved = resolve_current_plugin_skill_path(&stale).expect("孤儿版本路径应重解析到活跃版本");
        assert_eq!(resolved, source);
    }

    #[test]
    fn resolve_plugin_skill_path_fallback_to_highest_version() {
        // 无 installed_plugins.json 记录时退化为「取最高非孤儿版本」
        let _guard = crate::utils::test_env::env_lock();
        let cache = FakeClaudeCache::new();
        std::env::set_var("CLAUDE_CONFIG_DIR", &cache.root);
        std::fs::remove_file(
            cache.root.join("plugins").join("installed_plugins.json"),
        )
        .unwrap();

        let source = cache
            .wps_docs_root()
            .join("1.0.0")
            .join("skills")
            .join("custom-wps365-doc");
        let resolved = resolve_current_plugin_skill_path(&source).expect("无官方记录应回退到最高版本");
        assert_eq!(resolved, source);
    }

    #[test]
    fn resolve_plugin_skill_path_legacy_layout() {
        // 旧布局：cache/{m}/{p}/skills/{skill}，无版本目录 → 原样返回自身
        let _guard = crate::utils::test_env::env_lock();
        let cache = FakeClaudeCache::new();
        std::env::set_var("CLAUDE_CONFIG_DIR", &cache.root);

        let legacy = cache
            .root
            .join("plugins")
            .join("cache")
            .join("r-d-center")
            .join("legacy-plugin")
            .join("skills")
            .join("legacy-skill");
        fs::create_dir_all(&legacy).unwrap();
        fs::write(
            legacy.join("SKILL.md"),
            "---\nname: legacy-skill\ndescription: old-layout\n---\n",
        )
        .unwrap();

        let resolved = resolve_current_plugin_skill_path(&legacy).expect("旧布局应原样解析");
        assert_eq!(resolved, legacy);
    }

    #[test]
    fn resolve_plugin_skill_path_codex_versioned_layout() {
        // Codex 缓存无 .claude-plugin 标记：cache/{m}/{p}/{v}/skills/{skill}
        // 依赖结构判定（父目录含其它带 skills 的目录）识别版本目录
        let _guard = crate::utils::test_env::env_lock();
        let cache = FakeClaudeCache::new();
        std::env::set_var("CLAUDE_CONFIG_DIR", &cache.root);

        let plugin_root = cache
            .root
            .join("plugins")
            .join("cache")
            .join("codex-market")
            .join("visualize");
        for v in ["1.0.15", "1.0.16"] {
            fs::create_dir_all(plugin_root.join(v).join("skills").join("chart-gen")).unwrap();
            fs::write(
                plugin_root.join(v).join("skills").join("chart-gen").join("SKILL.md"),
                "---\nname: chart-gen\ndescription: x\n---\n",
            )
            .unwrap();
        }

        let source = plugin_root.join("1.0.16").join("skills").join("chart-gen");
        let resolved = resolve_current_plugin_skill_path(&source).expect("Codex 版本化路径应解析成功");
        assert_eq!(resolved, source);
    }

    #[test]
    fn resolve_plugin_skill_path_nested_group_layout() {
        // 部分插件在 skills 下再按功能分组：cache/{m}/{p}/{v}/skills/{group}/{skill}
        //（实机：mattpocock-skills 的 skills/engineering/code-review）。扫描器递归可发现
        // 这类技能，resolve 也必须保留分组段，否则同一目录「扫描说存在、认领说不存在」
        //（真实报错：No valid plugin source found for skill code-review）。
        let _guard = crate::utils::test_env::env_lock();
        let cache = FakeClaudeCache::new();
        std::env::set_var("CLAUDE_CONFIG_DIR", &cache.root);

        let plugin_root = cache
            .root
            .join("plugins")
            .join("cache")
            .join("mattpocock")
            .join("mattpocock-skills");
        let nested_skill = |version: &str| {
            plugin_root
                .join(version)
                .join("skills")
                .join("engineering")
                .join("code-review")
        };
        for version in ["1.1.0", "1.2.0"] {
            fs::create_dir_all(nested_skill(version)).unwrap();
            fs::write(
                nested_skill(version).join("SKILL.md"),
                "---\nname: code-review\ndescription: x\n---\n",
            )
            .unwrap();
        }
        // 旧版本打孤儿标记：应重解析到活跃版本 1.2.0 下的同组路径
        fs::write(plugin_root.join("1.1.0").join(".orphaned_at"), "").unwrap();

        let resolved = resolve_current_plugin_skill_path(&nested_skill("1.1.0"))
            .expect("分组布局的过期版本路径应解析到活跃版本");
        assert_eq!(resolved, nested_skill("1.2.0"));
    }

    #[test]
    fn plugin_version_dir_name_skips_group_levels() {
        // 溯源里的版本名不能按固定层数上溯：分组布局下 nth(2) 会拿到分组名
        let root = std::env::temp_dir().join(format!("qs-vibe-mg-ver-{}", Uuid::new_v4()));
        let nested = root.join("cache/mkt/plugin/1.2.0/skills/engineering/code-review");
        let flat = root.join("cache/mkt/plain/2.0.0/skills/solo");
        let legacy = root.join("cache/mkt/old-plugin/skills/solo");
        for dir in [&nested, &flat, &legacy] {
            fs::create_dir_all(dir).unwrap();
        }

        assert_eq!(plugin_version_dir_name(&nested).as_deref(), Some("1.2.0"));
        assert_eq!(plugin_version_dir_name(&flat).as_deref(), Some("2.0.0"));
        assert_eq!(plugin_version_dir_name(&legacy), None);
        let _ = fs::remove_dir_all(&root);
    }

    /// P0 检测/护栏用例共用的环境：插件缓存（FakeClaudeCache）+ 库沙箱。
    /// Sandbox 内部已持全局 env_lock，故用例内不能再次 env_lock()；
    /// CLAUDE_CONFIG_DIR 由本结构自行还原。
    struct PluginUpdateFixture {
        cache: FakeClaudeCache,
        sandbox: crate::utils::test_env::Sandbox,
        prev_claude: Option<std::ffi::OsString>,
    }

    impl PluginUpdateFixture {
        fn new() -> Self {
            let sandbox = crate::utils::test_env::Sandbox::new(&[]);
            let cache = FakeClaudeCache::new();
            let prev_claude = std::env::var_os("CLAUDE_CONFIG_DIR");
            std::env::set_var("CLAUDE_CONFIG_DIR", &cache.root);
            Self {
                cache,
                sandbox,
                prev_claude,
            }
        }

        /// 缓存活跃版本（1.0.0，FakeClaudeCache 的 installPath）中的技能目录
        fn cached_skill(&self) -> PathBuf {
            self.cache
                .wps_docs_root()
                .join("1.0.0")
                .join("skills")
                .join("custom-wps365-doc")
        }

        /// 写入库内技能内容（与缓存内容不同 → 哈希不等）
        fn write_library(&self, body: &str) -> PathBuf {
            crate::utils::test_env::make_skill(&self.sandbox.vibe_dir, "custom-wps365-doc", body)
        }

        /// 库内溯源：marketplace 来源，source_path 指向缓存活跃版本
        fn origin(&self, version: Option<&str>) -> crate::models::origin::SkillOrigin {
            let cached = self.cached_skill();
            let mut origin = crate::utils::origin::build_install_origin(&cached);
            origin.method = SOURCE_METHOD_MARKETPLACE.to_string();
            origin.source_path = Some(cached.to_string_lossy().to_string());
            origin.version = version.map(|value| value.to_string());
            origin
        }

        /// 新增一个带 plugin.json 版本号的缓存版本目录，返回其技能目录
        fn add_cache_version(&self, version: &str, body: &str) -> PathBuf {
            let version_dir = self.cache.wps_docs_root().join(version);
            fs::create_dir_all(version_dir.join(".claude-plugin")).unwrap();
            fs::write(
                version_dir.join(".claude-plugin").join("plugin.json"),
                format!(r#"{{"name":"wps-docs","version":"{}"}}"#, version),
            )
            .unwrap();
            let skill = version_dir.join("skills").join("custom-wps365-doc");
            fs::create_dir_all(&skill).unwrap();
            fs::write(
                skill.join("SKILL.md"),
                format!(
                    "---\nname: custom-wps365-doc\ndescription: {}\n---\n",
                    body
                ),
            )
            .unwrap();
            skill
        }

        /// 伪造官方 CLI 维护的市场克隆（git 副本）：
        /// {root}/plugins/marketplaces/r-d-center/plugins/wps-docs/...
        fn add_clone_skill(&self, version: &str, body: &str) -> PathBuf {
            let plugin_root = self
                .cache
                .root
                .join("plugins")
                .join("marketplaces")
                .join("r-d-center")
                .join("plugins")
                .join("wps-docs");
            fs::create_dir_all(plugin_root.join(".claude-plugin")).unwrap();
            fs::write(
                plugin_root.join(".claude-plugin").join("plugin.json"),
                format!(r#"{{"name":"wps-docs","version":"{}"}}"#, version),
            )
            .unwrap();
            let skill = plugin_root.join("skills").join("custom-wps365-doc");
            fs::create_dir_all(&skill).unwrap();
            fs::write(
                skill.join("SKILL.md"),
                format!(
                    "---\nname: custom-wps365-doc\ndescription: {}\n---\n",
                    body
                ),
            )
            .unwrap();
            skill
        }

        /// 改写官方 installed_plugins.json，把活跃版本指向指定版本目录
        fn point_installed_plugin_at(&self, version: &str) {
            let install_path = self
                .cache
                .wps_docs_root()
                .join(version)
                .to_string_lossy()
                .replace('\\', "/");
            fs::write(
                self.cache
                    .root
                    .join("plugins")
                    .join("installed_plugins.json"),
                format!(
                    r#"{{"version":2,"plugins":{{"wps-docs@r-d-center":[{{"scope":"user","installPath":"{}","version":"{}"}}]}}}}"#,
                    install_path, version
                ),
            )
            .unwrap();
        }
    }

    impl Drop for PluginUpdateFixture {
        fn drop(&mut self) {
            match &self.prev_claude {
                Some(value) => std::env::set_var("CLAUDE_CONFIG_DIR", value),
                None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
            }
        }
    }

    #[test]
    fn compare_plugin_versions_only_handles_numeric_versions() {
        use std::cmp::Ordering;
        assert_eq!(
            compare_plugin_versions("1.2.0", "1.10.0"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_plugin_versions("1.10.0", "1.2.0"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_plugin_versions("v1.2.0", "1.2.0"),
            Some(Ordering::Equal)
        );
        assert_eq!(
            compare_plugin_versions("26.812.11052", "26.812.11052"),
            Some(Ordering::Equal)
        );
        // 段数不同沿用既有比较器语义（"1.0" < "1.0.0"）：方向为 Less 时按降级拦截，保守但安全
        assert_eq!(compare_plugin_versions("1.0", "1.0.0"), Some(Ordering::Less));
        // 文本版本名、存量脏值、预发布后缀一律不可比 → None（沿用旧行为，不误判方向）
        assert_eq!(compare_plugin_versions("local", "1.0.0"), None);
        assert_eq!(compare_plugin_versions("skills", "1.0.0"), None);
        assert_eq!(compare_plugin_versions("1.0.0-beta", "1.0.0"), None);
    }

    #[test]
    fn check_plugin_update_flags_same_version_content_change() {
        // P0 回归（实机 zentao-bug-analyze）：插件版本号未变 → Claude 自己也不会刷新
        // 该缓存；此时「库内内容 ≠ 缓存内容」不是「有更新」，报有更新会引导用户点更新，
        // 而更新是清空后从缓存复制 = 把库内容降级覆盖。
        let fixture = PluginUpdateFixture::new();
        fixture.write_library("library-newer-than-cache");

        let origin = fixture.origin(Some("1.0.0"));
        // 哈希缓存：测试用空缓存（等价于无缓存命中，但调用契约与产线一致）
        let mut hash_cache = crate::utils::hash::HashCache::default();
        let check = check_plugin_update(
            "custom-wps365-doc",
            &origin,
            "now".to_string(),
            &mut hash_cache,
        )
        .unwrap();

        assert!(!check.available, "同版本内容差异不应报「有更新」");
        let error = check.error.unwrap_or_default();
        assert!(
            error.contains("版本号未变更"),
            "应给出不算更新的原因：{}",
            error
        );
    }

    #[test]
    fn check_plugin_update_available_when_cache_version_bumped() {
        // 正常更新路径不得被 P0 门控破坏：上游 bump 版本号 → 缓存重建为新版本 → 有更新
        let fixture = PluginUpdateFixture::new();
        fixture.write_library("old-library-content");
        fixture.add_cache_version("1.1.0", "newer-content");
        fixture.point_installed_plugin_at("1.1.0");

        let origin = fixture.origin(Some("1.0.0"));
        // 哈希缓存：测试用空缓存（等价于无缓存命中，但调用契约与产线一致）
        let mut hash_cache = crate::utils::hash::HashCache::default();
        let check = check_plugin_update(
            "custom-wps365-doc",
            &origin,
            "now".to_string(),
            &mut hash_cache,
        )
        .unwrap();

        assert!(check.available, "版本号前进应报有更新");
        assert!(check.error.is_none());
    }

    #[test]
    fn check_plugin_update_keeps_hash_behavior_without_version_baseline() {
        // 无基线（脏值 "skills" —— 旧 nth(2) 上溯 bug 的存量数据、或 version 缺失）不参与
        // 方向判定，沿用「哈希不同即有更新」，避免静默吞掉真更新。
        let fixture = PluginUpdateFixture::new();
        fixture.write_library("library-content");

        for dirty in [Some("skills"), None] {
            let origin = fixture.origin(dirty);
            let mut hash_cache = crate::utils::hash::HashCache::default();
            let check = check_plugin_update(
                "custom-wps365-doc",
                &origin,
                "now".to_string(),
                &mut hash_cache,
            )
            .unwrap();
            assert!(
                check.available,
                "无基线时仍应按哈希报更新（version={:?}）",
                dirty
            );
            assert!(check.error.is_none());
        }
    }

    #[test]
    fn check_plugin_update_uses_marketplace_clone_when_cache_is_stale() {
        // 实机 zentao-bug-analyze：插件版本号没变 → 官方缓存永不重建（停在旧内容），
        // 而市场克隆 `git pull` 后已是新内容。此时必须判「有更新」，否则用户永远升不上去。
        let fixture = PluginUpdateFixture::new();
        fixture.write_library("library-old");
        fixture.add_clone_skill("1.0.0", "clone-new");

        let origin = fixture.origin(Some("1.0.0"));
        // 哈希缓存：测试用空缓存（等价于无缓存命中，但调用契约与产线一致）
        let mut hash_cache = crate::utils::hash::HashCache::default();
        let check = check_plugin_update(
            "custom-wps365-doc",
            &origin,
            "now".to_string(),
            &mut hash_cache,
        )
        .unwrap();

        assert!(
            check.available,
            "克隆内容与库内不同应判有更新：{:?}",
            check.error
        );
        assert!(check.error.is_none());
    }

    #[test]
    fn check_plugin_update_stays_quiet_when_library_matches_clone() {
        // 库内已是克隆内容（先前从克隆更新过），缓存陈旧不构成「有更新」
        let fixture = PluginUpdateFixture::new();
        fixture.write_library("clone-new");
        fixture.add_clone_skill("1.0.0", "clone-new");

        let origin = fixture.origin(Some("1.0.0"));
        // 哈希缓存：测试用空缓存（等价于无缓存命中，但调用契约与产线一致）
        let mut hash_cache = crate::utils::hash::HashCache::default();
        let check = check_plugin_update(
            "custom-wps365-doc",
            &origin,
            "now".to_string(),
            &mut hash_cache,
        )
        .unwrap();

        assert!(!check.available);
        assert!(check.error.is_none());
    }

    #[test]
    fn marketplace_update_skips_skills_without_update() {
        // F：库内已与市场副本一致（无更新）时不应快照+复制——实机 custom-wps365-doc
        // 单技能 25MB，每次点「更新市场」都整目录快照进 trash 再原样复制一遍纯属浪费。
        let fixture = PluginUpdateFixture::new();
        // 与缓存 1.0.0 完全一致（FakeClaudeCache 的 SKILL.md 就是 description: x）
        let library = fixture.write_library("x");
        crate::utils::origin::write_skill_origin(&library, &fixture.origin(Some("1.0.0")))
            .unwrap();

        let updated = update_plugin_skills_from_marketplace_sync("r-d-center".to_string())
            .expect("更新应成功");

        assert!(updated.is_empty(), "无更新时不应报告已更新: {:?}", updated);
        // 没有产生「更新前快照」= 确实没 snapshot、没复制
        let pre_update = fixture.sandbox.vibe_dir.join(".trash").join("pre-update");
        let has_snapshot = fs::read_dir(&pre_update)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false);
        assert!(!has_snapshot, "无更新时不应快照: {}", pre_update.display());
    }

    #[test]
    fn update_plugin_skill_falls_back_to_marketplace_clone() {
        // 缓存门控会拦截（同版本 + 内容不同），但不能把用户挡死：克隆有更新内容 → 从克隆更新
        let fixture = PluginUpdateFixture::new();
        let library = fixture.write_library("library-old");
        fixture.add_clone_skill("1.0.0", "clone-new");

        let mut origin = fixture.origin(Some("1.0.0"));
        update_plugin_skill(&library, "custom-wps365-doc", &mut origin).unwrap();

        let content = fs::read_to_string(library.join("SKILL.md")).unwrap();
        assert!(
            content.contains("clone-new"),
            "应从市场克隆复制新内容，实际：{}",
            content
        );
        // 溯源仍保持缓存形态路径：身份解析依赖 cache/{marketplace}/{plugin} 段
        assert!(origin
            .source_path
            .as_deref()
            .unwrap_or_default()
            .contains("/cache/r-d-center/wps-docs/1.0.0/skills/custom-wps365-doc"));
    }

    #[test]
    fn update_plugin_skill_rejects_downgrade_before_clearing_library() {
        // P0 护栏：缓存版本低于库内记录版本 → 必须在清空库内容之前中止
        let fixture = PluginUpdateFixture::new();
        let library = fixture.write_library("library-content");
        let before = fs::read_to_string(library.join("SKILL.md")).unwrap();

        let mut origin = fixture.origin(Some("2.0.0"));
        let error = update_plugin_skill(&library, "custom-wps365-doc", &mut origin).unwrap_err();

        let message = error.to_string();
        assert!(message.contains("低于库内记录版本"), "错误应说明降级：{}", message);
        assert_eq!(
            fs::read_to_string(library.join("SKILL.md")).unwrap(),
            before,
            "库内内容不得被改动"
        );
        assert_eq!(
            origin.version.as_deref(),
            Some("2.0.0"),
            "中止时溯源不得被刷新"
        );
    }

    #[test]
    fn update_plugin_skill_rejects_same_version_overwrite() {
        // P0 护栏：版本号未变且两侧内容不一致 → 拒绝静默回退（库内内容未改动）
        let fixture = PluginUpdateFixture::new();
        let library = fixture.write_library("library-content");
        let before = fs::read_to_string(library.join("SKILL.md")).unwrap();

        let mut origin = fixture.origin(Some("1.0.0"));
        let error = update_plugin_skill(&library, "custom-wps365-doc", &mut origin).unwrap_err();

        let message = error.to_string();
        assert!(message.contains("版本号未变更"), "错误应说明同版本：{}", message);
        assert_eq!(
            fs::read_to_string(library.join("SKILL.md")).unwrap(),
            before,
            "库内内容不得被改动"
        );
    }

    #[test]
    fn update_plugin_skill_allows_same_version_when_content_identical() {
        // 两侧内容一致时更新是幂等空操作，不应被门控拦下
        let fixture = PluginUpdateFixture::new();
        let library = fixture.write_library("x");

        let mut origin = fixture.origin(Some("1.0.0"));
        update_plugin_skill(&library, "custom-wps365-doc", &mut origin)
            .expect("同版本同内容不应被拦");
        assert_eq!(origin.version.as_deref(), Some("1.0.0"));
    }
}

#[cfg(test)]
mod project_scope_tests {
    use super::*;
    use crate::utils::target::resolve_project_target;
    use crate::utils::test_env::{make_skill, Sandbox};
    use std::path::PathBuf;

    fn unique_tmp(label: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "qs-vibe-skill-{}-{}-{}",
            label,
            std::process::id(),
            stamp
        ))
    }

    #[test]
    fn install_folder_to_project_copies_without_origin_and_rejects_exists() {
        let project = unique_tmp("root");
        let sandbox = Sandbox::new(&[project.as_path()]);
        let root_raw = project.to_string_lossy().replace('\\', "/");
        let source = unique_tmp("src");
        make_skill(&source, "gamma-skill", "v1");
        let target = resolve_project_target(&root_raw, ".claude/skills").unwrap();

        let skill = install_skill_from_path(
            &source,
            &InstallOptions {
                project_target: Some(&target),
                ..Default::default()
            },
        )
        .expect("install");
        let dest = project.join(".claude/skills/gamma-skill");
        assert!(dest.join("SKILL.md").exists());
        assert_eq!(skill.sources[0].source_kind, "project");
        // 恒复制 + 不写 origin 进项目（D1/D3）+ 库不落位
        assert!(!dest.join(".vibe-origin.json").exists());
        assert!(!sandbox.vibe_skill("gamma-skill").exists());
        // 同名已存在 → 报错（幂等/冲突交给显式动作）
        let err = install_skill_from_path(
            &source,
            &InstallOptions {
                project_target: Some(&target),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(matches!(err, VibeError::SkillAlreadyExists { .. }), "{:?}", err);
        // agent 目标经安装通道 → 拒绝
        let agent_target = SyncTarget::Agent { agent_id: "claude-code".into() };
        assert!(resolve_project_target_compat(agent_target).is_err());
    }

    fn resolve_project_target_compat(t: SyncTarget) -> Result<(), VibeError> {
        match t {
            SyncTarget::Agent { .. } => Err(VibeError::Path("unsupported".into())),
            SyncTarget::Project { root, subdir } => resolve_project_target(&root, &subdir).map(|_| ()),
        }
    }

    #[cfg(unix)]
    #[test]
    fn scan_exposes_project_symlinks_and_project_drift_is_not_conflict() {
        let project = unique_tmp("root");
        let sandbox = Sandbox::new(&[project.as_path()]);
        let skill_id = format!("sk-{}", Uuid::new_v4().simple());
        let short_id = &skill_id[..12.min(skill_id.len())];
        // 库副本
        let lib = sandbox.vibe_skill(short_id);
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("SKILL.md"), format!("---\nname: {}\n---\n", short_id)).unwrap();
        // 项目漂移副本
        let pskill = project.join(".claude/skills").join(short_id);
        std::fs::create_dir_all(&pskill).unwrap();
        std::fs::write(pskill.join("SKILL.md"), format!("---\nname: {}\n---\ndrift\n", short_id)).unwrap();

        let skills = list_skills_sync().unwrap();
        let skill = skills.iter().find(|s| s.id == short_id).expect("scanned");
        // D7：项目来源剔除出 has_conflict——漂移不再点亮全局冲突徽章
        assert!(!skill.has_conflict);
        let proj = skill.sources.iter().find(|s| s.source_kind == "project").expect("project source");
        assert_ne!(proj.content_hash, skill.sources.iter().find(|s| s.source_kind=="library").unwrap().content_hash);

        // 转链后扫描可见（「已转为链接」有数据来源）
        std::fs::remove_dir_all(&pskill).unwrap();
        std::os::unix::fs::symlink(&lib, &pskill).unwrap();
        let skills = list_skills_sync().unwrap();
        let skill = skills.iter().find(|s| s.id == short_id).unwrap();
        let proj = skill.sources.iter().find(|s| s.source_kind == "project").expect("linked project source scanned");
        assert!(proj.is_symlink);
        assert!(proj.symlink_target.is_some());
        // 链接指向库 → 内容哈希与库一致
        assert_eq!(
            proj.content_hash,
            skill.sources.iter().find(|s| s.source_kind == "library").unwrap().content_hash
        );

        // 死链：扫描出悬空来源并点亮 has_dangling
        std::fs::remove_file(&pskill).unwrap();
        std::os::unix::fs::symlink(unique_tmp("vanished"), &pskill).unwrap();
        let skills = list_skills_sync().unwrap();
        let skill = skills.iter().find(|s| s.id == short_id).unwrap();
        assert!(skill.has_dangling);
        let proj = skill.sources.iter().find(|s| s.source_kind == "project").unwrap();
        assert!(proj.is_symlink && proj.content_hash.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn adopt_plugin_skill_to_project_target_is_sandboxed() {
        let project = unique_tmp("root");
        let _sandbox = Sandbox::new(&[project.as_path()]);
        // 未配置 root → 沙箱拒绝（不触达文件系统写入）
        let stranger = unique_tmp("stranger");
        let t = SyncTarget::Project {
            root: stranger.to_string_lossy().replace('\\', "/"),
            subdir: ".claude/skills".into(),
        };
        let err = adopt_plugin_skill_sync("whatever-skill".into(), Some(t)).unwrap_err();
        assert!(err.to_string().contains("project_roots"), "{:?}", err);
    }

    /// 构造 legacy 布局插件缓存并指向 CLAUDE_CONFIG_DIR，返回 (cache_root, skill_source_path)
    fn fake_legacy_plugin_skill(label: &str, skill_name: &str) -> (PathBuf, PathBuf) {
        let root = unique_tmp(label);
        let plugin_root = root
            .join("plugins")
            .join("cache")
            .join("test-market")
            .join("test-plugin");
        let skill_dir = plugin_root.join("skills").join(skill_name);
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {}\ndescription: plugin-made\n---\n", skill_name),
        )
        .unwrap();
        (root, skill_dir)
    }

    #[test]
    fn adopt_plugin_skill_to_project_lands_copy_without_origin_and_blocks_duplicates() {
        // Sandbox::new 内部持全局 env_lock 到 drop——其存续期内可安全 set_var；
        // 不能再显式加锁（std Mutex 不可重入，显式嵌套即死锁）
        let project = unique_tmp("adoptroot");
        let sandbox = Sandbox::new(&[project.as_path()]);
        let (cache_root, _skill_dir) = fake_legacy_plugin_skill("adoptcache", "pk-skill");
        let empty_codex = unique_tmp("empty-codex");
        fs::create_dir_all(&empty_codex).unwrap();
        let prev_claude = std::env::var_os("CLAUDE_CONFIG_DIR");
        let prev_codex = std::env::var_os("CODEX_HOME");
        std::env::set_var("CLAUDE_CONFIG_DIR", &cache_root);
        std::env::set_var("CODEX_HOME", &empty_codex);
        let root_raw = project.to_string_lossy().replace('\\', "/");

        let outcome = (|| -> Result<(), VibeError> {
            let target = SyncTarget::Project {
                root: root_raw.clone(),
                subdir: ".claude/skills".into(),
            };
            adopt_plugin_skill_sync("pk-skill".into(), Some(target)).map(|_| ())?;
            let dest = project.join(".claude/skills/pk-skill");
            assert!(dest.join("SKILL.md").exists(), "项目内应出现真实副本");
            assert!(!sandbox.vibe_skill("pk-skill").exists(), "库内不应落位");
            assert!(!dest.join(".vibe-origin.json").exists(), "D3：项目内无 vibe 状态文件");
            assert!(!dest.join(".vibe-origin").exists());
            // D4：目标已存在 → 中文引导错误（拒绝而非静默覆盖）
            let err = adopt_plugin_skill_sync(
                "pk-skill".into(),
                Some(SyncTarget::Project { root: root_raw, subdir: ".claude/skills".into() }),
            )
            .unwrap_err();
            assert!(err.to_string().contains("认领到库"), "D4 文案应引导改认领到库：{}", err);
            // 历史：InstallToProject + 目标字段
            let store = crate::utils::history::load_history().unwrap();
            let e = store.entries.last().unwrap();
            assert_eq!(e.action, HistoryAction::InstallToProject);
            Ok(())
        })();

        match &prev_claude {
            Some(v) => std::env::set_var("CLAUDE_CONFIG_DIR", v),
            None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
        }
        match &prev_codex {
            Some(v) => std::env::set_var("CODEX_HOME", v),
            None => std::env::remove_var("CODEX_HOME"),
        }
        let _ = fs::remove_dir_all(&cache_root);
        let _ = fs::remove_dir_all(&empty_codex);
        outcome.expect("adopt-to-project flow");
    }

    #[test]
    fn project_deployments_expose_structured_root_and_subdir() {
        // v0.4 重构契约：project_deployments 为结构化对象数组（root/subdir 分离），
        // 探测用启用派生集——`.github/skills` 遗留目录即使真实存在也不再上报
        // （不暴露为可分发目标；沙箱仍放行见 project.rs 的对应测试）。
        // Sandbox::new 内部持全局 env_lock 到 drop——其存续期内可安全 set_var。
        let project = unique_tmp("deproot");
        let _sandbox = Sandbox::new(&[project.as_path()]);
        let (cache_root, _skill_dir) = fake_legacy_plugin_skill("depcache", "dep-skill");
        let empty_codex = unique_tmp("empty-codex-dep");
        fs::create_dir_all(&empty_codex).unwrap();
        let prev_claude = std::env::var_os("CLAUDE_CONFIG_DIR");
        let prev_codex = std::env::var_os("CODEX_HOME");
        std::env::set_var("CLAUDE_CONFIG_DIR", &cache_root);
        std::env::set_var("CODEX_HOME", &empty_codex);
        let root_raw = project.to_string_lossy().replace('\\', "/");

        make_skill(&project.join(".claude/skills"), "dep-skill", "d");
        make_skill(&project.join(".github/skills"), "dep-skill", "legacy");

        let outcome = (|| -> Result<(), VibeError> {
            let skills = list_plugin_skills_sync()?;
            let skill = skills
                .iter()
                .find(|s| s.id == "dep-skill")
                .expect("插件技能应被扫描到");
            assert_eq!(
                skill.project_deployments.len(),
                1,
                "启用派生集外的 .github/skills 不应上报：{:?}",
                skill.project_deployments
            );
            let dep = &skill.project_deployments[0];
            assert_eq!(dep.root, root_raw);
            assert_eq!(dep.subdir, ".claude/skills");

            // 序列化契约（前端消费）：对象数组、字段名 root/subdir（snake_case 无嵌套改名）
            let v = serde_json::to_value(&skill.project_deployments).unwrap();
            let arr = v.as_array().unwrap();
            assert!(arr[0].is_object(), "元素必须是对象：{}", arr[0]);
            assert_eq!(arr[0]["root"], serde_json::json!(root_raw.as_str()));
            assert_eq!(arr[0]["subdir"], serde_json::json!(".claude/skills"));
            // 反解不再是字符串拼接：root 含 '/' 时也不会与 subdir 混叠
            let back: Vec<ProjectDeployment> = serde_json::from_value(v).unwrap();
            assert_eq!(back[0].subdir, ".claude/skills");
            Ok(())
        })();

        match &prev_claude {
            Some(v) => std::env::set_var("CLAUDE_CONFIG_DIR", v),
            None => std::env::remove_var("CLAUDE_CONFIG_DIR"),
        }
        match &prev_codex {
            Some(v) => std::env::set_var("CODEX_HOME", v),
            None => std::env::remove_var("CODEX_HOME"),
        }
        let _ = fs::remove_dir_all(&cache_root);
        let _ = fs::remove_dir_all(&empty_codex);
        outcome.expect("project_deployments 结构化契约");
    }

}


#[cfg(test)]
mod bind_source_tests {
    //! 「给库内既有技能补标来源」（install + overwrite）与 npm/npx 基线口径。
    use super::*;
    use crate::utils::history::{load_history, perform_undo};
    use crate::utils::test_env::{make_skill, Sandbox};
    use std::path::PathBuf;

    fn unique_tmp(label: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
            std::env::temp_dir().join(format!(
            "qs-vibe-bind-{}-{}-{}",
            label,
            std::process::id(),
            stamp
        ))
    }

    fn body_of(skill_dir: &Path) -> String {
        fs::read_to_string(skill_dir.join("SKILL.md")).unwrap_or_default()
    }

    fn bind_folder(source: &Path, overwrite: bool, expected: Option<&str>) -> Result<Skill, VibeError> {
        install_skill_from_source_sync(
            "folder".to_string(),
            source.to_string_lossy().to_string(),
            false,
            None,
            Some(overwrite),
            expected.map(str::to_string),
        )
    }

    #[test]
    fn overwrite_bind_replaces_content_writes_origin_and_is_undoable() {
        let sandbox = Sandbox::new(&[]);
        let lib_entry = sandbox.vibe_skill("bind-me");
        fs::create_dir_all(&lib_entry).unwrap();
        fs::write(
            lib_entry.join("SKILL.md"),
            "---\nname: bind-me\ndescription: manual\n---\n",
        )
        .unwrap();

        // 绑定前：无溯源 → 检测口径是 unknown（静默不报错，正是补标要消除的状态）
        let before = check_skill_update_inner("bind-me").unwrap();
        assert_eq!(before.method, "unknown");
        assert!(!before.available);

        // 旧检测缓存里留一条陈旧结果，绑定后应被清掉（否则徽章还拿着旧状态）
        merge_update_check(&SkillUpdateCheck {
            skill_id: "bind-me".to_string(),
            method: "unknown".to_string(),
            available: false,
            current_commit: None,
            remote_commit: None,
            checked_at: "2020-01-01T00:00:00Z".to_string(),
            error: Some("stale".to_string()),
        });
        assert!(sandbox
            .vibe_dir
            .join(UPDATE_CHECKS_FILE)
            .to_string_lossy()
            .contains(UPDATE_CHECKS_FILE));

        let source = unique_tmp("src");
        make_skill(&source, "bind-me", "upstream");

        // 不覆盖 → 保持现状报错（零回归）
        let err = bind_folder(&source, false, Some("bind-me")).unwrap_err();
        assert!(matches!(err, VibeError::SkillAlreadyExists { .. }), "{:?}", err);

        // 覆盖绑定
        let skill = bind_folder(&source, true, Some("bind-me")).expect("bind");
        assert!(skill.sources[0].origin.is_some());
        assert_eq!(skill.sources[0].update_status, "best_effort");
        assert!(body_of(&lib_entry).contains("upstream"));
        assert!(lib_entry.join(".vibe-origin.json").is_file());
        // 库条目自身仍不是链接（引用/链接语义未被覆盖分支改写）
        assert!(!vibe_fs::is_link(&lib_entry));
        // 检测口径换档：不再是大面积的 unknown
        let after = check_skill_update_inner("bind-me").unwrap();
        assert_eq!(after.method, "local-folder");
        assert!(after.error.is_none());
        // 陈旧检测缓存被清除
        let checks: Vec<SkillUpdateCheck> = serde_json::from_str(
            &fs::read_to_string(sandbox.vibe_dir.join(UPDATE_CHECKS_FILE)).unwrap(),
        )
        .unwrap();
        assert!(checks.iter().all(|c| c.skill_id != "bind-me"));

        // 历史：Update + mode=bind + 指向绑定前快照；undo 回到绑定前
        let entry = load_history()
            .unwrap()
            .entries
            .into_iter()
            .find(|e| e.skill_id == "bind-me" && e.action == HistoryAction::Update)
            .expect("bind history entry");
        assert_eq!(entry.mode.as_deref(), Some("bind"));
        let snapshot = PathBuf::from(entry.source_path.as_ref().expect("snapshot path"));
        assert!(snapshot.join("SKILL.md").is_file());
        perform_undo(&entry).expect("undo bind");
        assert!(body_of(&lib_entry).contains("manual"));
        assert!(
            !lib_entry.join(".vibe-origin.json").exists(),
            "undo 后应回到无溯源状态"
        );
        let _ = fs::remove_dir_all(&source);
    }

    #[test]
    fn overwrite_bind_refuses_name_mismatch_without_touching_library() {
        let sandbox = Sandbox::new(&[]);
        let lib_entry = sandbox.vibe_skill("bind-me");
        fs::create_dir_all(&lib_entry).unwrap();
        fs::write(
            lib_entry.join("SKILL.md"),
            "---\nname: bind-me\ndescription: manual\n---\n",
        )
        .unwrap();

        let source = unique_tmp("src");
        make_skill(&source, "totally-other", "upstream");
        let err = bind_folder(&source, true, Some("bind-me")).unwrap_err();
        assert!(
            matches!(&err, VibeError::Path(msg) if msg.contains("不一致")),
            "{:?}",
            err
        );
        // 既不覆盖目标，也不新建同名不同体技能
        assert!(body_of(&lib_entry).contains("manual"));
        assert!(!lib_entry.join(".vibe-origin.json").exists());
        assert!(!sandbox.vibe_skill("totally-other").exists());
        let _ = fs::remove_dir_all(&source);
    }

    #[test]
    fn overwrite_bind_refuses_source_inside_the_target_entry() {
        let sandbox = Sandbox::new(&[]);
        let lib_entry = sandbox.vibe_skill("foo");
        fs::create_dir_all(&lib_entry).unwrap();
        fs::write(
            lib_entry.join("SKILL.md"),
            "---\nname: foo\ndescription: manual-content\n---\n",
        )
        .unwrap();
        let nested = lib_entry.join("sub");
        fs::create_dir_all(&nested).unwrap();
        fs::write(
            nested.join("SKILL.md"),
            "---\nname: foo\ndescription: x\n---\n",
        )
        .unwrap();

        let err = install_skill_from_source_sync(
            "folder".to_string(),
            nested.to_string_lossy().to_string(),
            false,
            None,
            Some(true),
            Some("foo".to_string()),
        )
        .unwrap_err();
        assert!(
            matches!(&err, VibeError::Path(msg) if msg.contains("内部")),
            "{:?}",
            err
        );
        // 未被清空
        assert!(body_of(&lib_entry).contains("manual-content"));
    }

    #[test]
    fn overwrite_bind_refuses_to_replace_a_real_copy_with_a_link() {
        let sandbox = Sandbox::new(&[]);
        let lib_entry = sandbox.vibe_skill("solid-copy");
        fs::create_dir_all(&lib_entry).unwrap();
        fs::write(
            lib_entry.join("SKILL.md"),
            "---\nname: solid-copy\ndescription: manual\n---\n",
        )
        .unwrap();
        let source = make_skill(&unique_tmp("src"), "solid-copy", "upstream");

        let err = install_skill_from_source_sync(
            "folder".to_string(),
            source.to_string_lossy().to_string(),
            true, // reference=true：要把真实目录换成链接
            None,
            Some(true),
            Some("solid-copy".to_string()),
        )
        .unwrap_err();
        assert!(
            matches!(&err, VibeError::Path(msg) if msg.contains("真实副本")),
            "{:?}",
            err
        );
        // 既没删也没建链，旧内容完整
        assert!(!vibe_fs::is_link(&lib_entry));
        assert!(body_of(&lib_entry).contains("manual"));
        let _ = fs::remove_dir_all(source.parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn overwrite_bind_never_writes_through_a_link_but_relink_binds() {
        let sandbox = Sandbox::new(&[]);
        let upstream = unique_tmp("upstream");
        let source = make_skill(&upstream, "bind-link", "v1");
        let lib_entry = sandbox.vibe_skill("bind-link");
        vibe_fs::create_symlink_with_report(&source, &lib_entry).expect("initial link");

        // 复制式覆盖 = 往引用仓库里写：拒绝
        let err = bind_folder(&source, true, Some("bind-link")).unwrap_err();
        assert!(
            matches!(&err, VibeError::Path(msg) if msg.contains("链接")),
            "{:?}",
            err
        );
        assert!(vibe_fs::is_link(&lib_entry));

        // 引用装引用：允许改链，溯源落 sidecar（不写进目标仓库）
        let newer = make_skill(&upstream, "bind-link-2", "v2");
        std::fs::write(
            newer.join("SKILL.md"),
            "---\nname: bind-link\ndescription: v2\n---\n",
        )
        .unwrap();
        let skill = install_skill_from_source_sync(
            "folder".to_string(),
            newer.to_string_lossy().to_string(),
            true,
            None,
            Some(true),
            Some("bind-link".to_string()),
        )
        .expect("relink bind");
        assert!(skill.sources[0].origin.is_some());
        assert!(vibe_fs::is_link(&lib_entry));
        assert_eq!(vibe_fs::read_link_target(&lib_entry).unwrap(), newer);
        assert!(sandbox
            .vibe_dir
            .join(".vibe-origin")
            .join("bind-link.json")
            .is_file());
        assert!(!newer.join(".vibe-origin.json").exists());
        let _ = fs::remove_dir_all(&upstream);
    }

    #[test]
    fn npm_baseline_package_skips_skills_cli_and_non_npm_methods() {
        // skills CLI 的包版本跟的是 CLI 自身，拿它当技能版本基线会恒误报
        assert_eq!(npm_baseline_package("npx skills@latest add owner/repo"), None);
        assert_eq!(npm_baseline_package("npx skills add owner/repo"), None);
        assert_eq!(
            npm_baseline_package("npx @scope/skill-pack@1.2.3 install foo").as_deref(),
            Some("@scope/skill-pack")
        );

        // git 来源不掺和 npm 基线（也不该在此处触网）
        let mut git = build_install_origin(Path::new("/tmp/whatever"));
        git.method = SOURCE_METHOD_GIT.to_string();
        seed_npm_version_baseline(&mut git);
        assert!(git.version.is_none() && git.package_name.is_none());

        // npx 但包名是 skills CLI：不播基线（不编造版本）
        let mut cli = build_command_origin(Path::new("/tmp/whatever"), "npx skills add owner/repo");
        seed_npm_version_baseline(&mut cli);
        assert!(cli.version.is_none() && cli.package_name.is_none());

        // 已有版本不覆盖
        let mut seeded = build_command_origin(
            Path::new("/tmp/whatever"),
            "npx @scope/skill-pack install foo",
        );
        seeded.version = Some("1.0.0".to_string());
        seed_npm_version_baseline(&mut seeded);
        assert_eq!(seeded.version.as_deref(), Some("1.0.0"));
    }

    /// 绑定后必须能真的检测更新：source_path 要落在技能子目录（不是仓库根），
    /// 否则更新会把整仓库复制进库条目、子树哈希退化成整仓库比对。
    #[test]
    fn bind_from_local_git_repo_tracks_the_skill_subtree() {
        let sandbox = Sandbox::new(&[]);
        let repo = unique_tmp("upstream-repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("README.md"), "# monorepo\n").unwrap();
        make_skill(&repo.join("skills"), "alpha", "alpha-upstream");
        make_skill(&repo.join("skills"), "beta", "beta-upstream");
        git_ok(&repo, &["init", "-b", "main"]);
        git_ok(&repo, &["config", "user.email", "t@example.com"]);
        git_ok(&repo, &["config", "user.name", "t"]);
        git_ok(&repo, &["add", "."]);
        git_ok(&repo, &["commit", "-m", "initial"]);

        // 库内既有条目：手工放的，无溯源
        let lib_entry = sandbox.vibe_skill("beta");
        fs::create_dir_all(&lib_entry).unwrap();
        fs::write(
            lib_entry.join("SKILL.md"),
            "---\nname: beta\ndescription: manual\n---\n",
        )
        .unwrap();

        let skill = install_skill_from_source_sync(
            "git".to_string(),
            repo.to_string_lossy().to_string(),
            false,
            None,
            Some(true),
            Some("beta".to_string()),
        )
        .expect("bind from local git repo");
        let origin = skill.sources[0].origin.as_ref().expect("origin written");
        assert_eq!(origin.method, SOURCE_METHOD_GIT);
        assert_eq!(origin.url.as_deref(), Some(repo.to_string_lossy().as_ref()));
        let source_path = PathBuf::from(origin.source_path.as_ref().expect("source_path"));
        assert!(source_path.ends_with("skills/beta"), "{:?}", source_path);
        // 库内只应有技能本体，不该混进仓库根的 README/docs
        assert!(lib_entry.join("SKILL.md").exists());
        assert!(!lib_entry.join("README.md").exists());
        assert!(body_of(&lib_entry).contains("beta-upstream"));
        // 比对基准就是该子树
        assert_eq!(
            git_subtree_prefix(&source_path).as_deref(),
            Some("skills/beta")
        );

        // 检测管线跑通：无变更时不误报
        let quiet = check_skill_update_inner("beta").unwrap();
        assert_eq!(quiet.method, "git");
        assert!(!quiet.available);

        // 上游只改另一个技能（alpha）→ 本技能不该被误报有更新
        fs::write(
            repo.join("skills/alpha/SKILL.md"),
            "---\nname: alpha\ndescription: alpha-changed\n---\n",
        )
        .unwrap();
        git_ok(&repo, &["commit", "-am", "touch alpha"]);
        let unrelated = check_skill_update_inner("beta").unwrap();
        assert!(
            !unrelated.available,
            "无关子树变更不应让 beta 显示有更新: {:?}",
            unrelated
        );

        // 上游改 beta 自身 → 立刻能检测到，且点更新即生效
        fs::write(
            repo.join("skills/beta/SKILL.md"),
            "---\nname: beta\ndescription: beta-v2\n---\n",
        )
        .unwrap();
        git_ok(&repo, &["commit", "-am", "touch beta"]);
        let pending = check_skill_update_inner("beta").unwrap();
        assert!(
            pending.available,
            "补标后应能检测到本技能的上游变更: {:?}",
            pending
        );
        apply_skill_update(&lib_entry, "beta", false).expect("apply update after bind");
        assert!(body_of(&lib_entry).contains("beta-v2"));
        assert!(!lib_entry.join("README.md").exists());
        let _ = fs::remove_dir_all(&repo);
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("git should start");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn find_skill_by_name_accepts_folder_name_match() {
        // 手工放进库里的技能常是「文件夹名才是用户认的名字」
        let repo = unique_tmp("repo");
        let nested = repo.join("packages").join("odd-name");
        fs::create_dir_all(&nested).unwrap();
        fs::write(
            nested.join("SKILL.md"),
            "---\nname: frontmatter-differs\ndescription: x\n---\n",
        )
        .unwrap();
        assert_eq!(find_skill_by_name(&repo, "odd-name").unwrap(), nested);
        assert_eq!(
            find_skill_by_name(&repo, "frontmatter-differs").unwrap(),
            nested
        );
        assert!(find_skill_by_name(&repo, "nope").is_err());
        let _ = fs::remove_dir_all(&repo);
    }
}

#[cfg(all(test, unix))]
mod marketplace_upgrade_tests {
    //! 应用内插件市场升级（`upgrade_marketplace_plugins`）：
    //! 用临时 CLAUDE_CONFIG_DIR / CODEX_HOME + 伪 CLI 脚本验证官方 CLI 调用契约。
    //! 全程不读真实家目录：CLI 发现一律指向 `QS_VIBE_*_BIN` 注入的临时脚本，
    //! 配置根一律指向临时目录。
    use super::*;
    use std::ffi::OsString;
    use std::path::PathBuf;

    /// 市场升级用例共用的环境：全局 env 锁 + 临时配置根 + 伪 CLI。
    struct UpgradeFixture {
        _lock: std::sync::MutexGuard<'static, ()>,
        root: PathBuf,
        claude_home: PathBuf,
        codex_home: PathBuf,
        prev: Vec<(&'static str, Option<OsString>)>,
    }

    const UPGRADE_ENV_KEYS: [&str; 4] = [
        "CLAUDE_CONFIG_DIR",
        "CODEX_HOME",
        "QS_VIBE_CLAUDE_BIN",
        "QS_VIBE_CODEX_BIN",
    ];

    impl UpgradeFixture {
        fn new() -> Self {
            let lock = crate::utils::test_env::env_lock();
            let root = std::env::temp_dir().join(format!(
                "qs-vibe-upgrade-{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4()
            ));
            let claude_home = root.join("claude");
            let codex_home = root.join("codex");
            fs::create_dir_all(claude_home.join("plugins")).unwrap();
            fs::create_dir_all(&codex_home).unwrap();

            let prev = UPGRADE_ENV_KEYS
                .iter()
                .map(|key| (*key, std::env::var_os(key)))
                .collect();
            std::env::set_var("CLAUDE_CONFIG_DIR", &claude_home);
            std::env::set_var("CODEX_HOME", &codex_home);
            // 默认指向不存在的 CLI：用例漏注入时也不会回退去 PATH 命中开发机上的真 CLI
            std::env::set_var("QS_VIBE_CLAUDE_BIN", root.join("missing-claude"));
            std::env::set_var("QS_VIBE_CODEX_BIN", root.join("missing-codex"));

            Self {
                _lock: lock,
                root,
                claude_home,
                codex_home,
                prev,
            }
        }

        /// 伪造 Claude 市场克隆目录（`plugins/marketplaces/{市场}`）
        fn add_claude_marketplace_clone(&self, marketplace: &str) {
            fs::create_dir_all(
                self.claude_home
                    .join("plugins")
                    .join("marketplaces")
                    .join(marketplace)
                    .join("plugins"),
            )
            .unwrap();
        }

        /// 写官方 installed_plugins.json：entries 为 (plugin, marketplace, scope)
        fn write_claude_installed(&self, entries: &[(&str, &str, &str)]) {
            let mut plugins = serde_json::Map::new();
            for (plugin, marketplace, scope) in entries {
                plugins.insert(
                    format!("{}@{}", plugin, marketplace),
                    serde_json::json!([{
                        "scope": scope,
                        "installPath": "/tmp/qs-vibe-upgrade-fixture-does-not-exist",
                        "version": "1.0.0"
                    }]),
                );
            }
            let body = serde_json::json!({"version": 2, "plugins": plugins});
            fs::write(
                self.claude_home
                    .join("plugins")
                    .join("installed_plugins.json"),
                body.to_string(),
            )
            .unwrap();
        }

        /// 写 Codex `config.toml`：市场段（source_type 决定 git/local）+ 已装插件键
        fn write_codex_marketplace(&self, marketplace: &str, source_type: &str, plugins: &[&str]) {
            let mut body = format!(
                "[marketplaces.{}]\nsource_type = \"{}\"\nsource = \"/tmp/qs-vibe-fixture-{}\"\n",
                marketplace, source_type, marketplace
            );
            for plugin in plugins {
                body.push_str(&format!(
                    "\n[plugins.\"{}@{}\"]\nenabled = true\n",
                    plugin, marketplace
                ));
            }
            fs::write(self.codex_home.join("config.toml"), body).unwrap();
        }

        /// 伪造 Codex 的 git 市场快照 `{CODEX_HOME}/.tmp/marketplaces/{市场}`（含 .git 与一个插件技能）
        fn add_codex_tmp_clone(&self, marketplace: &str) -> PathBuf {
            let root = self
                .codex_home
                .join(".tmp")
                .join("marketplaces")
                .join(marketplace);
            fs::create_dir_all(root.join(".git")).unwrap();
            let skill = root
                .join("plugins")
                .join("wps-docs")
                .join("skills")
                .join("x");
            fs::create_dir_all(&skill).unwrap();
            fs::write(skill.join("SKILL.md"), "name: x\ndescription: fixture\n").unwrap();
            root
        }

        /// 写 Claude `plugins/known_marketplaces.json`：登记市场来源声明
        fn write_claude_known_marketplace(&self, marketplace: &str, source: &str) {
            let mut entries = serde_json::Map::new();
            entries.insert(
                marketplace.to_string(),
                serde_json::json!({
                    "source": { "source": source },
                    "installLocation": self
                        .claude_home
                        .join("plugins")
                        .join("marketplaces")
                        .join(marketplace)
                        .to_string_lossy(),
                    "lastUpdated": "2026-01-01T00:00:00.000Z"
                }),
            );
            fs::write(
                self.claude_home
                    .join("plugins")
                    .join("known_marketplaces.json"),
                serde_json::Value::Object(entries).to_string(),
            )
            .unwrap();
        }

        fn arg_log(&self, vendor: &str) -> PathBuf {
            self.root.join(format!("{}-args.log", vendor))
        }

        /// 每次调用都把参数追加进 log 的伪 CLI 脚本正文（不含 shebang）
        fn log_script(&self, vendor: &str, tail: &str) -> String {
            format!(
                "printf '%s\\n' \"$*\" >> \"{}\"\n{}",
                self.arg_log(vendor).display(),
                tail
            )
        }

        /// 写可执行的伪 CLI 并把 `QS_VIBE_*_BIN` 指向它
        fn write_fake_cli(&self, vendor: &str, script_body: &str) -> PathBuf {
            let dir = self.root.join("bin");
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join(vendor);
            fs::write(&path, format!("#!/bin/sh\n{}\n", script_body)).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let key = if vendor == "codex" {
                "QS_VIBE_CODEX_BIN"
            } else {
                "QS_VIBE_CLAUDE_BIN"
            };
            std::env::set_var(key, &path);
            path
        }

        fn read_arg_log(&self, vendor: &str) -> String {
            fs::read_to_string(self.arg_log(vendor)).unwrap_or_default()
        }
    }

    impl Drop for UpgradeFixture {
        fn drop(&mut self) {
            for (key, value) in self.prev.drain(..) {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn rejects_non_plain_marketplace_name() {
        // 市场名来自前端参数，拼路径/命令前必须挡住 `..` 与分隔符
        for name in ["../evil", "a/b", "a\\b", ""] {
            let error = upgrade_marketplace_plugins_sync(name.to_string())
                .expect_err("非法市场名必须报错");
            assert!(matches!(error, VibeError::Path(_)), "{:?}", error);
        }
    }

    #[test]
    fn unknown_market_is_an_error() {
        let fixture = UpgradeFixture::new();
        let error = upgrade_marketplace_plugins_sync("nope".to_string())
            .expect_err("两边都没有该市场记录时应报错");
        assert!(matches!(error, VibeError::Path(_)), "{:?}", error);
        // 未触发任何 CLI 调用
        assert!(fixture.read_arg_log("claude").is_empty());
        assert!(fixture.read_arg_log("codex").is_empty());
    }

    #[test]
    fn claude_upgrade_refreshes_marketplace_and_updates_installed_plugins() {
        let fixture = UpgradeFixture::new();
        fixture.add_claude_marketplace_clone("r-d-center");
        fixture.write_claude_installed(&[
            ("wps-docs", "r-d-center", "user"),
            ("aws-assistant", "r-d-center", "project"),
            ("other-plugin", "another-market", "user"),
        ]);
        fixture.write_fake_cli("claude", &fixture.log_script("claude", "echo \"ok: $*\"\nexit 0"));

        let report =
            upgrade_marketplace_plugins_sync("r-d-center".to_string()).expect("升级应成功");

        assert_eq!(report.marketplace, "r-d-center");
        assert!(report.cli_missing.is_empty(), "{:?}", report.cli_missing);
        assert!(
            report.steps.iter().all(|step| step.ok),
            "所有步骤应成功: {:?}",
            report.steps
        );
        assert!(report
            .upgraded_plugins
            .contains(&"wps-docs@r-d-center".to_string()));
        assert!(report
            .upgraded_plugins
            .contains(&"aws-assistant@r-d-center".to_string()));
        assert_eq!(report.upgraded_plugins.len(), 2);

        let args = fixture.read_arg_log("claude");
        assert!(
            args.contains("plugin marketplace update r-d-center"),
            "应先刷新市场: {args}"
        );
        assert!(
            args.contains("plugin update wps-docs -s user"),
            "应按安装作用域更新: {args}"
        );
        assert!(
            args.contains("plugin update aws-assistant -s project"),
            "project 作用域条目也需更新: {args}"
        );
        assert!(
            !args.contains("other-plugin"),
            "其它市场的插件不应被升级: {args}"
        );
        // Codex 没有该市场的任何记录 → 不产生 codex 步骤
        assert!(report.steps.iter().all(|step| step.vendor == "claude"));
    }

    #[test]
    fn claude_installed_plugins_alone_enable_upgrade() {
        // 无市场克隆（本地路径市场）但装过插件 → 仍应走官方 CLI 刷新+更新
        let fixture = UpgradeFixture::new();
        fixture.write_claude_installed(&[("wps-docs", "r-d-center", "user")]);
        fixture.write_fake_cli("claude", &fixture.log_script("claude", "exit 0"));

        let report =
            upgrade_marketplace_plugins_sync("r-d-center".to_string()).expect("升级应成功");

        assert!(report
            .upgraded_plugins
            .contains(&"wps-docs@r-d-center".to_string()));
        assert!(fixture
            .read_arg_log("claude")
            .contains("plugin marketplace update r-d-center"));
    }

    #[test]
    fn failed_cli_steps_are_reported_without_error() {
        let fixture = UpgradeFixture::new();
        fixture.add_claude_marketplace_clone("r-d-center");
        fixture.write_claude_installed(&[("wps-docs", "r-d-center", "user")]);
        fixture.write_fake_cli(
            "claude",
            &fixture.log_script(
                "claude",
                "echo 'boom: marketplace unavailable' 1>&2\nexit 1",
            ),
        );

        // 单步失败只体现在 steps 里，整条命令不报 Err
        let report = upgrade_marketplace_plugins_sync("r-d-center".to_string())
            .expect("单步失败不应导致整体报错");

        assert!(report.upgraded_plugins.is_empty());
        assert!(report.steps.iter().all(|step| !step.ok), "{:?}", report.steps);
        assert!(report
            .steps
            .iter()
            .any(|step| step.target == "marketplace:r-d-center"));
        let messages: Vec<&str> = report
            .steps
            .iter()
            .map(|step| step.message.as_str())
            .collect();
        assert!(
            messages.iter().any(|message| message.contains("boom")),
            "失败原因应进入 step.message: {:?}",
            messages
        );
        // 每条 command step 都带厂商与目标
        assert!(report
            .steps
            .iter()
            .all(|step| step.vendor == "claude" && !step.target.is_empty()));
    }

    #[test]
    fn missing_cli_is_reported_not_fatal() {
        let fixture = UpgradeFixture::new();
        fixture.add_claude_marketplace_clone("r-d-center");
        fixture.write_claude_installed(&[("wps-docs", "r-d-center", "user")]);
        // 不注入伪 CLI：环境变量指向不存在的路径 → 记 cli_missing，不 panic、不 Err

        let report = upgrade_marketplace_plugins_sync("r-d-center".to_string())
            .expect("缺 CLI 不应导致命令报错");

        assert_eq!(report.cli_missing, vec!["claude".to_string()]);
        assert!(report.upgraded_plugins.is_empty());
        assert!(report
            .steps
            .iter()
            .any(|step| !step.ok && step.vendor == "claude"));
        assert!(report.steps.iter().any(|step| step.message.contains("未找到 claude CLI")));
    }

    #[test]
    fn codex_upgrade_uses_plugin_list_and_add() {
        let fixture = UpgradeFixture::new();
        fs::write(
            fixture.codex_home.join("config.toml"),
            "[marketplaces.r-d-center]\nsource_type = \"git\"\nsource = \"git@example:r-d-center.git\"\n\n[plugins.\"wps-docs@r-d-center\"]\nenabled = true\n",
        )
        .unwrap();
        // 真实 `codex plugin list --json` 是「市场快照里可见的插件」清单，含未安装项：
        // 只有 installed=true 且 marketplaceName 命中才允许 plugin add
        let list_json = r#"{"installed":[
            {"pluginId":"wps-docs@r-d-center","name":"wps-docs","marketplaceName":"r-d-center","installed":true},
            {"pluginId":"unused@r-d-center","name":"unused","marketplaceName":"r-d-center","installed":false},
            {"pluginId":"other@another-market","name":"other","marketplaceName":"another-market","installed":true}
        ]}"#;
        let script = fixture.log_script(
            "codex",
            &format!(
                "case \"$1 $2\" in\n  \"plugin list\") printf '%s' '{}'; exit 0 ;;\nesac\nexit 0",
                list_json
            ),
        );
        fixture.write_fake_cli("codex", &script);

        let report =
            upgrade_marketplace_plugins_sync("r-d-center".to_string()).expect("升级应成功");

        assert_eq!(
            report.upgraded_plugins,
            vec!["wps-docs@r-d-center".to_string()]
        );
        assert!(report.cli_missing.is_empty(), "{:?}", report.cli_missing);
        assert!(report.steps.iter().all(|step| step.ok), "{:?}", report.steps);
        assert!(report.steps.iter().all(|step| step.vendor == "codex"));

        let args = fixture.read_arg_log("codex");
        assert!(
            args.contains("plugin marketplace upgrade r-d-center --json"),
            "应先刷新市场快照: {args}"
        );
        assert!(args.contains("plugin list --json"), "{args}");
        assert!(args.contains("plugin add wps-docs@r-d-center"), "{args}");
        assert!(!args.contains("unused"), "未安装插件不应被 add: {args}");
        assert!(!args.contains("add other@"), "其它市场的插件不应被升级: {args}");
    }

    #[test]
    fn codex_falls_back_to_config_when_list_fails() {
        let fixture = UpgradeFixture::new();
        fs::write(
            fixture.codex_home.join("config.toml"),
            "[marketplaces.r-d-center]\nsource_type = \"git\"\n\n[plugins.\"wps-docs@r-d-center\"]\nenabled = true\n",
        )
        .unwrap();
        // 老版本 CLI 没有 plugin list --json → 退回 config.toml 枚举
        fixture.write_fake_cli(
            "codex",
            &fixture.log_script(
                "codex",
                "case \"$1 $2\" in\n  \"plugin list\") echo 'list unavailable' 1>&2; exit 2 ;;\nesac\nexit 0",
            ),
        );

        let report =
            upgrade_marketplace_plugins_sync("r-d-center".to_string()).expect("升级应成功");

        assert_eq!(
            report.upgraded_plugins,
            vec!["wps-docs@r-d-center".to_string()]
        );
        assert!(
            report
                .steps
                .iter()
                .any(|step| !step.ok && step.target == "installed-plugins"),
            "list 失败的步骤应被记录: {:?}",
            report.steps
        );
        assert!(fixture
            .read_arg_log("codex")
            .contains("plugin add wps-docs@r-d-center"));
    }

    #[test]
    fn step_message_is_truncated() {
        // 官方 CLI 可能吐大段 JSON/堆栈，step.message 必须截断（前端明细不被撑爆）
        let long = "x".repeat(2000);
        let message = truncate_cli_message(&long);
        assert!(message.chars().count() <= CLI_MESSAGE_LIMIT + 8, "{}", message.chars().count());
        assert!(message.ends_with("…（已截断）"));
        assert!(!truncate_cli_message("short").ends_with('…'));
    }

    // ── A：克隆发现与同步语义 ───────────────────────────────────────────

    #[test]
    fn codex_tmp_marketplace_clone_is_discovered() {
        // Codex 的 git 市场快照落在 {CODEX_HOME}/.tmp/marketplaces/{市场}（官方实现细节），
        // 只查 plugins/marketplaces 会让 codex 的 git 市场被判成「无克隆」→ 误报「未找到克隆」。
        let fixture = UpgradeFixture::new();
        let root = fixture.add_codex_tmp_clone("r-d-center");
        assert_eq!(
            marketplace_clone_root("codex", "r-d-center"),
            Some(root.clone())
        );

        // 非 git 目录不算克隆：未完成的临时快照不该被当成克隆去 pull
        let plain = fixture
            .codex_home
            .join(".tmp")
            .join("marketplaces")
            .join("plain");
        fs::create_dir_all(&plain).unwrap();
        assert_eq!(marketplace_clone_root("codex", "plain"), None);

        // 同步时把无效克隆归为 failed（返回 Ok，不 Err）
        let results =
            sync_plugin_marketplace_sync("r-d-center".to_string()).expect("有克隆时不应报错");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].vendor, "codex");
        assert_eq!(results[0].status, "failed", "{:?}", results[0]);
        assert!(results[0].path.is_some());
    }

    #[test]
    fn local_market_sync_is_skipped_not_error() {
        // 本地来源市场（codex source_type="local"）没有 git 克隆：应返回 skipped，
        // 而不是 Err（旧实现让前端第①步报「未找到本地克隆」的误报）。
        let fixture = UpgradeFixture::new();
        fixture.write_codex_marketplace("openai-primary-runtime", "local", &[]);
        let results = sync_plugin_marketplace_sync("openai-primary-runtime".to_string())
            .expect("本地来源市场不应报错");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].vendor, "codex");
        assert_eq!(results[0].status, "skipped");
        assert!(!results[0].updated);
        assert!(results[0].path.is_none());
        assert!(results[0].message.contains("无需拉取"), "{:?}", results[0].message);

        // Claude 侧同口径：known_marketplaces.json 有记录也算有市场（即使无克隆）
        fixture.write_claude_known_marketplace("local-claude-market", "local");
        let claude_results = sync_plugin_marketplace_sync("local-claude-market".to_string())
            .expect("本地来源市场不应报错");
        assert_eq!(claude_results.len(), 1);
        assert_eq!(claude_results[0].vendor, "claude");
        assert_eq!(claude_results[0].status, "skipped");

        // 完全查无此市场仍然报错（保留原错误文案）
        let error =
            sync_plugin_marketplace_sync("nope".to_string()).expect_err("查无此市场应报错");
        assert!(matches!(error, VibeError::Path(_)), "{:?}", error);
    }

    // ── B：本地来源市场跳过 CLI 市场索引刷新 ─────────────────────────────

    #[test]
    fn codex_local_market_skips_marketplace_refresh() {
        // codex 对本地市场执行 `plugin marketplace upgrade` 实测必失败
        // （"not configured as a Git marketplace"）：应改为成功跳过步，且仍逐插件 add。
        let fixture = UpgradeFixture::new();
        fixture.write_codex_marketplace("openai-primary-runtime", "local", &["wps-docs"]);
        // plugin list 失败 → 回退 config.toml 枚举（顺带覆盖兜底路径）
        fixture.write_fake_cli(
            "codex",
            &fixture.log_script(
                "codex",
                "case \"$1 $2\" in\n  \"plugin list\") exit 2 ;;\nesac\nexit 0",
            ),
        );

        let report = upgrade_marketplace_plugins_sync("openai-primary-runtime".to_string())
            .expect("升级应成功");

        let refresh_steps: Vec<&MarketplaceUpgradeStep> = report
            .steps
            .iter()
            .filter(|step| step.target == "marketplace:openai-primary-runtime")
            .collect();
        assert_eq!(refresh_steps.len(), 1, "{:?}", report.steps);
        assert!(
            refresh_steps[0].ok,
            "本地市场的刷新步应为成功跳过: {:?}",
            refresh_steps[0]
        );
        assert!(
            refresh_steps[0].message.contains("本地市场"),
            "{:?}",
            refresh_steps[0].message
        );
        let args = fixture.read_arg_log("codex");
        assert!(
            !args.contains("marketplace upgrade"),
            "本地市场无远程索引，不应调用 CLI 市场刷新: {args}"
        );
        assert!(
            args.contains("plugin add wps-docs@openai-primary-runtime"),
            "{args}"
        );
        assert_eq!(
            report.upgraded_plugins,
            vec!["wps-docs@openai-primary-runtime".to_string()]
        );
    }

    #[test]
    fn claude_local_market_skips_marketplace_update() {
        let fixture = UpgradeFixture::new();
        fixture.write_claude_known_marketplace("local-market", "local");
        fixture.write_claude_installed(&[("wps-docs", "local-market", "user")]);
        fixture.write_fake_cli("claude", &fixture.log_script("claude", "exit 0"));

        let report =
            upgrade_marketplace_plugins_sync("local-market".to_string()).expect("升级应成功");

        let refresh = report
            .steps
            .iter()
            .find(|step| step.target == "marketplace:local-market")
            .expect("应有市场刷新步");
        assert!(refresh.ok, "{:?}", refresh);
        assert!(refresh.message.contains("本地市场"), "{:?}", refresh.message);
        let args = fixture.read_arg_log("claude");
        assert!(
            !args.contains("marketplace update"),
            "本地市场无远程索引，不应调用 CLI 刷新: {args}"
        );
        assert!(args.contains("plugin update wps-docs -s user"), "{args}");
        assert_eq!(
            report.upgraded_plugins,
            vec!["wps-docs@local-market".to_string()]
        );
    }
}
