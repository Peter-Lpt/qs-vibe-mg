//! v0.4：项目作用域命令面（copy-first 模型，见 docs/v0.4/01-project-scope-skills-design.md）。
//!
//! 安全红线（全部命令统一执行）：
//! 1. `validate_skill_id` 先行——skill_id 参与路径拼接；
//! 2. `resolve_project_target` 沙箱——root ∈ config.project_roots（normalize+expand
//!    精确匹配）、subdir ∈ 派生集（启用 agent 的项目目录 ∪ 通用 skills；校验集另含
//!    全部 agent 声明与遗留清单，见 utils::config::project_skill_subdir_sandbox）、目标必在根内；
//! 3. 覆盖必须显式 force 且先快照成功；库位为链接（reference 安装）时拒绝 force
//!    覆盖（清空 `clear_skill_dir_contents` 会穿透链接毁掉被引用源仓库，评审 P1-7）；
//! 4. 项目目录内不写任何 vibe 状态文件（D3）——复制一律走 `copy_skill_dir_all`
//!    （跳过 .git/.vibe-origin*，与 `hash.rs` 忽略列表同源）；
//! 5. 项目 symlink 禁用 junction 回退（D1/评审 P1-4）。

use std::fs;
use std::path::Path;

use tracing::warn;

use crate::errors::VibeError;
use crate::models::history::HistoryAction;
use crate::models::skill::Skill;
use crate::models::sync::{OpReport, ProjectTarget, ProjectTargetRef, SyncResult};
use crate::utils::config::{enabled_project_skill_subdirs, load_config};
use crate::utils::fs as vibe_fs;
use crate::utils::history::{
    record_action_for_project, record_action_with_source, snapshot_into_trash,
};
use crate::utils::path::{validate_skill_id, vibe_skills_dir};
use crate::utils::target::{configured_project_roots_from, resolve_project_target};

/// 列出项目同步目标（只读派生，不进配置、不进 agents 列表）。
/// 目标集 = config.project_roots × **启用派生集**（enabled agent 的项目目录 ∪
/// 通用 "skills"）——装了哪个 agent 就适配哪个目录；遗留 `.github/skills` 等
/// 不再暴露为可分发目标。默认仅返回已存在的目标；`include_missing=true`
/// 供分发对话框展示「将创建」项。
#[tauri::command]
pub async fn list_project_targets(include_missing: bool) -> Result<Vec<ProjectTarget>, VibeError> {
    tauri::async_runtime::spawn_blocking(move || list_project_targets_sync(include_missing))
        .await
        .map_err(|error| {
            VibeError::Path(format!("list_project_targets task failed: {}", error))
        })?
}

fn list_project_targets_sync(include_missing: bool) -> Result<Vec<ProjectTarget>, VibeError> {
    let config = load_config()?;
    let roots = configured_project_roots_from(&config);
    let subdirs = enabled_project_skill_subdirs(&config);
    let mut out = Vec::new();
    for (raw, expanded) in &roots {
        for relative in &subdirs {
            let skills_dir = expanded.join(relative);
            let exists = skills_dir.is_dir();
            let skill_count = count_skill_dirs(&skills_dir);
            if !exists && !include_missing {
                continue;
            }
            out.push(ProjectTarget {
                root: raw.clone(),
                subdir: relative.clone(),
                path: skills_dir.to_string_lossy().replace('\\', "/"),
                exists,
                skill_count,
            });
        }
    }
    Ok(out)
}

/// 直接子目录中含 SKILL.md 的数量（链接目录一并计入——项目「已转链」也代表有技能）
fn count_skill_dirs(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            !name.starts_with('.') && path.join("SKILL.md").exists()
        })
        .count()
}

/// 库→项目分发/更新（动作 1+2）。mode=None 时取配置 `project_deploy_mode_default`。
#[tauri::command]
pub async fn sync_library_to_project(
    skill_id: String,
    root: String,
    subdir: String,
    force: bool,
    mode: Option<String>,
) -> Result<OpReport, VibeError> {
    tauri::async_runtime::spawn_blocking(move || {
        sync_library_to_project_sync(&skill_id, &root, &subdir, force, mode.as_deref())
    })
    .await
    .map_err(|error| {
        VibeError::Path(format!("sync_library_to_project task failed: {}", error))
    })?
}

pub(crate) fn sync_library_to_project_sync(
    skill_id: &str,
    root: &str,
    subdir: &str,
    force: bool,
    mode: Option<&str>,
) -> Result<OpReport, VibeError> {
    validate_skill_id(skill_id)?;
    let target = resolve_project_target(root, subdir)?;
    let deploy_mode = normalize_deploy_mode(mode, &load_config()?.project_deploy_mode_default);

    let vibe_dir = vibe_skills_dir()?;
    let vibe_path = vibe_dir.join(skill_id);
    let vibe_is_entity = vibe_path.exists() || vibe_fs::is_link(&vibe_path);
    if !vibe_is_entity {
        return Err(VibeError::SkillNotFound {
            skill_id: skill_id.to_string(),
        });
    }

    let dest = target.skills_dir.join(skill_id);
    let root_str = target.project_root.clone().unwrap_or_default();
    let subdir_str = target.project_subdir.clone().unwrap_or_default();

    // 已转链：指向库 → 幂等；指向他处 → 拒绝（不猜测用户意图）
    if vibe_fs::is_link(&dest) {
        let link_target = vibe_fs::read_link_target(&dest)?;
        if vibe_fs::normalize_path(&link_target) == vibe_fs::normalize_path(&vibe_path) {
            return Ok(OpReport {
                mode: "symlink".to_string(),
                warning: None,
                idempotent: true,
            });
        }
        return Err(VibeError::Path(format!(
            "项目位置已是另一链接（指向 {}），请先移除后重试",
            link_target.display()
        )));
    }

    if dest.is_dir() {
        // 副本漂移检测：哈希一致 → 幂等（copy 模式）或转链（symlink 模式）
        let (lib_hash, dest_hash) = compare_dir_hashes(&vibe_path, &dest)?;
        let equal = !lib_hash.is_empty() && lib_hash == dest_hash;
        if equal && deploy_mode != "symlink" {
            return Ok(OpReport {
                mode: "copy".to_string(),
                warning: None,
                idempotent: true,
            });
        }
        if !equal && !force {
            return Err(VibeError::Conflict {
                skill_id: skill_id.to_string(),
                details: "项目副本与库内容不同，更新需显式 force".to_string(),
            });
        }
        // 覆盖路径：先快照项目副本，快照失败即中止（评审 P1：覆盖必须显式 force 且快照成功）
        let snapshot = snapshot_into_trash(&dest, "project-deploys", skill_id)?;
        let result = write_project_copy(&vibe_path, &dest, &deploy_mode, target.is_project());
        match result {
            Ok(report) => {
                refresh_hash_cache(&dest);
                record_project_history(
                    HistoryAction::UpdateProjectCopy,
                    skill_id,
                    &report.mode,
                    Some(&snapshot.to_string_lossy()),
                    &root_str,
                    &subdir_str,
                );
                return Ok(OpReport {
                    mode: report.mode,
                    warning: report.warning,
                    idempotent: false,
                });
            }
            Err(e) => {
                // 写入失败：尽力把快照放回原位，避免「项目副本已消失」的半截状态
                let _ = restore_snapshot_back(&snapshot, &dest);
                return Err(e);
            }
        }
    }

    // 目标不存在 → 分发（动作 1）；「将创建」子目录在此自然发生
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let report = write_project_copy(&vibe_path, &dest, &deploy_mode, target.is_project())?;
    refresh_hash_cache(&dest);
    record_project_history(
        HistoryAction::InstallToProject,
        skill_id,
        &report.mode,
        Some(&vibe_path.to_string_lossy()),
        &root_str,
        &subdir_str,
    );
    crate::utils::config::invalidate_agents_cache();
    Ok(OpReport {
        mode: report.mode,
        warning: report.warning,
        idempotent: false,
    })
}

fn normalize_deploy_mode(mode: Option<&str>, configured: &str) -> String {
    match mode {
        Some("symlink") => "symlink".to_string(),
        Some("copy") => "copy".to_string(),
        _ => {
            if configured == "symlink" {
                "symlink".to_string()
            } else {
                "copy".to_string()
            }
        }
    }
}

fn write_project_copy(
    vibe_path: &Path,
    dest: &Path,
    deploy_mode: &str,
    project_scope: bool,
) -> Result<vibe_fs::LinkCreationReport, VibeError> {
    if deploy_mode == "symlink" {
        // 项目作用域禁用 junction 回退（D1）；库内建链语义不变
        if project_scope {
            vibe_fs::create_symlink_no_junction(vibe_path, dest)
        } else {
            vibe_fs::create_symlink_with_report(vibe_path, dest)
        }
    } else {
        // copy_skill_dir_all 跳过 .git/.vibe-origin*：项目副本 git 友好且不带 vibe 状态（D3）
        vibe_fs::copy_skill_dir_all(vibe_path, dest)?;
        Ok(vibe_fs::LinkCreationReport {
            mode: "copy".to_string(),
            warning: None,
        })
    }
}

fn compare_dir_hashes(a: &Path, b: &Path) -> Result<(String, String), VibeError> {
    let vibe_dir = vibe_skills_dir()?;
    let mut cache = crate::utils::hash::load_hash_cache(&vibe_dir);
    let hash_a = crate::utils::hash::dir_hash_into(&mut cache, a);
    let hash_b = crate::utils::hash::dir_hash_into(&mut cache, b);
    crate::utils::hash::save_hash_cache(&vibe_dir, &mut cache);
    Ok((hash_a, hash_b))
}

/// 复制/覆盖后写回哈希缓存（评审 P2-8：与 install_skill_from_materialized_source 对齐）
pub(crate) fn refresh_hash_cache(dir: &Path) {
    let Ok(vibe_dir) = vibe_skills_dir() else {
        return;
    };
    let mut cache = crate::utils::hash::load_hash_cache(&vibe_dir);
    crate::utils::hash::dir_hash_into(&mut cache, dir);
    crate::utils::hash::save_hash_cache(&vibe_dir, &mut cache);
}

fn record_project_history(
    action: HistoryAction,
    skill_id: &str,
    mode: &str,
    source_path: Option<&str>,
    root: &str,
    subdir: &str,
) {
    if let Err(e) = record_action_for_project(
        action,
        skill_id,
        Some(vec![skill_id.to_string()]),
        Some(mode),
        source_path,
        Some(root),
        Some(subdir),
    ) {
        warn!("Failed to record project history ({}): {}", skill_id, e);
    }
}

/// 快照放回原位（写失败回滚用的尽力而为路径）
fn restore_snapshot_back(snapshot: &Path, dest: &Path) -> Result<(), VibeError> {
    if !snapshot.exists() {
        return Ok(());
    }
    if dest.exists() || vibe_fs::is_link(dest) {
        return Err(VibeError::Path(format!(
            "回滚放弃：目标位置已被占用 {}",
            dest.display()
        )));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(snapshot, dest).map_err(VibeError::Io)
}

/// 项目→库并入（动作 3/4/5）。
/// - 库无同名：复制入库、**项目文件原样保留**（D2）；link_mode=true 时高级路径：
///   项目副本快照进 trash 并改指库的链接（单一历史变体 ImportProjectLinked）。
/// - 库有同名：内容不同需 force——快照库版本后以项目版本覆盖（复用 Update 语义）；
///   **库位为链接时拒绝 force**（评审 P1-7）。
#[tauri::command]
pub async fn adopt_project_skill_to_library(
    skill_id: String,
    root: String,
    subdir: String,
    force: bool,
    link_mode: bool,
) -> Result<Skill, VibeError> {
    tauri::async_runtime::spawn_blocking(move || {
        adopt_project_skill_to_library_sync(&skill_id, &root, &subdir, force, link_mode)
    })
    .await
    .map_err(|error| {
        VibeError::Path(format!("adopt_project_skill_to_library task failed: {}", error))
    })?
}

pub(crate) fn adopt_project_skill_to_library_sync(
    skill_id: &str,
    root: &str,
    subdir: &str,
    force: bool,
    link_mode: bool,
) -> Result<Skill, VibeError> {
    validate_skill_id(skill_id)?;
    let target = resolve_project_target(root, subdir)?;
    let source = target.skills_dir.join(skill_id);
    if !source.exists() && !vibe_fs::is_link(&source) {
        return Err(VibeError::SkillNotFound {
            skill_id: skill_id.to_string(),
        });
    }
    let real_source = if vibe_fs::is_link(&source) {
        vibe_fs::read_link_target(&source)?
    } else {
        source.clone()
    };
    if !real_source.join("SKILL.md").exists() {
        return Err(VibeError::InvalidSkillMd {
            reason: format!("项目来源缺少 SKILL.md：{}", real_source.display()),
        });
    }

    let root_str = target.project_root.clone().unwrap_or_default();
    let subdir_str = target.project_subdir.clone().unwrap_or_default();
    let vibe_dir = vibe_skills_dir()?;
    let vibe_path = vibe_dir.join(skill_id);
    let vibe_exists = vibe_path.exists() || vibe_fs::is_link(&vibe_path);

    if !vibe_exists {
        // ── 动作 3（+ 高级 4）：新建库副本 ──
        vibe_fs::copy_skill_dir_all(&real_source, &vibe_path)?;
        // 溯源写在库内（D3）：method=local-folder，source_path=项目路径
        let origin = crate::utils::origin::build_install_origin(&real_source);
        let _ = crate::utils::origin::write_skill_origin(&vibe_path, &origin);
        refresh_hash_cache(&vibe_path);

        if link_mode && !vibe_fs::is_link(&source) {
            // 并入并转链：单一历史变体自带完整 undo（评审 P1-1）。
            // 审查 P1-2：建链失败（Windows 无开发者模式时 no-junction 必失败）
            // 必须把项目副本放回原位，不留「副本已消失 + 无历史条目」半截态。
            let snapshot = snapshot_into_trash(&source, "project-deploys", skill_id)?;
            if let Err(e) = vibe_fs::create_symlink_no_junction(&vibe_path, &source) {
                let _ = restore_snapshot_back(&snapshot, &source);
                // 库副本是本次刚建的：撤销它也尽力而为（删前带 undo-install 快照）
                let _ = std::fs::remove_dir_all(&vibe_path);
                return Err(e);
            }
            record_project_history(
                HistoryAction::ImportProjectLinked,
                skill_id,
                "symlink",
                Some(&snapshot.to_string_lossy()),
                &root_str,
                &subdir_str,
            );
        } else {
            record_project_history(
                HistoryAction::Install,
                skill_id,
                "copy",
                Some(&source.to_string_lossy()),
                &root_str,
                &subdir_str,
            );
        }
        crate::utils::config::invalidate_agents_cache();
        return find_scanned_skill(skill_id);
    }

    // ── 库已有同名：动作 5（force 覆盖）或幂等/转链 ──
    if vibe_fs::is_link(&vibe_path) {
        // 评审 P1-7 守卫：库位是 reference 安装的链接——force 覆盖会清空被引用源仓库
        let _ = force;
        let (lib_hash, src_hash) = compare_dir_hashes(&vibe_path, &real_source)?;
        if lib_hash == src_hash {
            // 内容一致：仅做转链（不改库内容，记 UpdateProjectCopy）
            if link_mode && !vibe_fs::is_link(&source) {
                convert_copy_to_link(skill_id, &source, &vibe_path, &root_str, &subdir_str)?;
            }
            return find_scanned_skill(skill_id);
        }
        return Err(VibeError::Path(format!(
            "技能库中 '{}' 是指向来源的链接（引用安装），拒绝以项目版本覆盖（会清空被引用仓库）。请先解除链接或改用其它名称",
            skill_id
        )));
    }

    let (lib_hash, src_hash) = compare_dir_hashes(&vibe_path, &real_source)?;
    let equal = !lib_hash.is_empty() && lib_hash == src_hash;
    if !equal && !force {
        return Err(VibeError::Conflict {
            skill_id: skill_id.to_string(),
            details: "技能库已有同名 skill 且内容不同；以项目版本覆盖需显式 force".to_string(),
        });
    }

    if !equal {
        // force 覆盖库版本：先快照（copy，不删——覆盖成功后旧内容以快照留档），
        // 快照失败中止不动原内容
        let snapshot = snapshot_library_for_update(&vibe_dir, &vibe_path, skill_id)?;
        let write_result = (|| -> Result<(), VibeError> {
            vibe_fs::clear_skill_dir_contents(&vibe_path)?;
            vibe_fs::copy_skill_dir_all(&real_source, &vibe_path)?;
            Ok(())
        })();
        if let Err(e) = write_result {
            let _ = restore_library_from_snapshot(&vibe_path, &snapshot);
            return Err(e);
        }
        // 覆盖后刷新库内 origin.source_path（clear_skill_dir_contents 保留旧
        // .vibe-origin.json，fs.rs:91——不刷新会留着指错地方）
        match crate::utils::origin::read_skill_origin(&vibe_path) {
            Some(mut origin) => {
                origin.source_path = Some(real_source.to_string_lossy().to_string());
                let _ = crate::utils::origin::write_skill_origin(&vibe_path, &origin);
            }
            None => {
                let origin = crate::utils::origin::build_install_origin(&real_source);
                let _ = crate::utils::origin::write_skill_origin(&vibe_path, &origin);
            }
        }
        refresh_hash_cache(&vibe_path);
        if let Err(e) = record_action_with_source(
            HistoryAction::Update,
            skill_id,
            Some(vec![skill_id.to_string()]),
            None,
            Some("update"),
            Some(&snapshot.to_string_lossy()),
        ) {
            warn!("Failed to record Update (project overwrite) action: {}", e);
        }
    }

    if link_mode && !vibe_fs::is_link(&source) {
        convert_copy_to_link(skill_id, &source, &vibe_path, &root_str, &subdir_str)?;
    }
    crate::utils::config::invalidate_agents_cache();
    find_scanned_skill(skill_id)
}

/// 库已有同名场景的转链：项目副本快照进 project-deploys + 建链。
/// 历史记 UpdateProjectCopy（undo 恢复项目副本、不动库）——不能用
/// ImportProjectLinked，其 undo 会删掉本就存在的库副本（数据安全权衡）。
fn convert_copy_to_link(
    skill_id: &str,
    source: &Path,
    vibe_path: &Path,
    root: &str,
    subdir: &str,
) -> Result<(), VibeError> {
    let snapshot = snapshot_into_trash(source, "project-deploys", skill_id)?;
    match vibe_fs::create_symlink_no_junction(vibe_path, source) {
        Ok(report) => {
            record_project_history(
                HistoryAction::UpdateProjectCopy,
                skill_id,
                &report.mode,
                Some(&snapshot.to_string_lossy()),
                root,
                subdir,
            );
            crate::utils::config::invalidate_agents_cache();
            Ok(())
        }
        Err(e) => {
            let _ = restore_snapshot_back(&snapshot, source);
            Err(e)
        }
    }
}

fn snapshot_library_for_update(vibe_dir: &Path, skill_path: &Path, skill_id: &str) -> Result<std::path::PathBuf, VibeError> {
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
    vibe_fs::copy_dir_all(skill_path, &dest)?;
    Ok(dest)
}

fn restore_library_from_snapshot(skill_path: &Path, snapshot: &Path) -> Result<(), VibeError> {
    let _ = fs::remove_dir_all(skill_path);
    vibe_fs::copy_dir_all(snapshot, skill_path)
}

fn find_scanned_skill(skill_id: &str) -> Result<Skill, VibeError> {
    let skills = crate::commands::skills::list_skills_sync()?;
    skills.into_iter().find(|s| s.id == skill_id).ok_or_else(|| {
        VibeError::Path(format!("技能 '{}' 扫描结果缺失", skill_id))
    })
}

/// 已转链的项目位置摘回独立副本（动作 8）。历史复用 DetachKeepLocalCopy 回放。
#[tauri::command]
pub async fn detach_project_link(
    skill_id: String,
    root: String,
    subdir: String,
) -> Result<String, VibeError> {
    tauri::async_runtime::spawn_blocking(move || {
        detach_project_link_sync(&skill_id, &root, &subdir)
    })
    .await
    .map_err(|error| {
        VibeError::Path(format!("detach_project_link task failed: {}", error))
    })?
}

pub(crate) fn detach_project_link_sync(skill_id: &str, root: &str, subdir: &str) -> Result<String, VibeError> {
    validate_skill_id(skill_id)?;
    let target = resolve_project_target(root, subdir)?;
    let link_path = target.skills_dir.join(skill_id);
    if !vibe_fs::is_link(&link_path) {
        return Err(VibeError::LinkNotFound {
            skill_id: skill_id.to_string(),
            agent_id: target.id.clone(),
        });
    }
    vibe_fs::detach_link_keep_copy(&link_path)?;
    record_project_history(
        HistoryAction::DetachKeepLocalCopy,
        skill_id,
        "copy",
        Some(&link_path.to_string_lossy()),
        &target.project_root.clone().unwrap_or_default(),
        &target.project_subdir.clone().unwrap_or_default(),
    );
    crate::utils::config::invalidate_agents_cache();
    Ok("copy".to_string())
}

/// 项目作用域批量（单技能 × 多目标）。每个目标记独立历史（撤销精确回放）。
/// action：deploy=分发（无 force，D6）| import=并入库（无 force、保留项目文件）
/// | detach=摘链回副本 | remove=移除项目副本（trash 可找回）。
#[tauri::command]
pub async fn batch_project_link_action(
    skill_id: String,
    targets: Vec<ProjectTargetRef>,
    action: String,
) -> Result<SyncResult, VibeError> {
    tauri::async_runtime::spawn_blocking(move || {
        batch_project_link_action_sync(&skill_id, targets, &action)
    })
    .await
    .map_err(|error| {
        VibeError::Path(format!("batch_project_link_action task failed: {}", error))
    })?
}

fn batch_project_link_action_sync(
    skill_id: &str,
    targets: Vec<ProjectTargetRef>,
    action: &str,
) -> Result<SyncResult, VibeError> {
    validate_skill_id(skill_id)?;
    let mut result = SyncResult {
        synced_count: 0,
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    for t in &targets {
        let outcome: Result<OpReport, VibeError> = match action {
            // D6：批量不带 force——漂移目标诚实报 Conflict，「更新副本」走单项确认
            "deploy" => sync_library_to_project_sync(skill_id, &t.root, &t.subdir, false, None),
            "import" => adopt_project_skill_to_library_sync(skill_id, &t.root, &t.subdir, false, false)
                .map(|_| OpReport {
                    mode: "import".to_string(),
                    warning: None,
                    idempotent: false,
                }),
            "detach" => detach_project_link_sync(skill_id, &t.root, &t.subdir).map(|mode| OpReport {
                mode,
                warning: None,
                idempotent: false,
            }),
            "remove" => remove_project_copy_sync(skill_id, &t.root, &t.subdir).map(|mode| OpReport {
                mode,
                warning: None,
                idempotent: false,
            }),
            other => Err(VibeError::Path(format!("Unknown project action: {}", other))),
        };
        match outcome {
            Ok(report) => {
                result.synced_count += 1;
                if let Some(warning) = report.warning {
                    result.warnings.push(format!("{}: {}", t.root, warning));
                }
            }
            Err(e) => result.errors.push(format!("{}/{}: {}", t.root, t.subdir, e)),
        }
    }
    Ok(result)
}

/// 移除项目副本（真实目录 trash 可找回；链接仅摘除）。历史 DeleteProjectSource。
#[tauri::command]
pub async fn remove_project_copy(
    skill_id: String,
    root: String,
    subdir: String,
) -> Result<String, VibeError> {
    tauri::async_runtime::spawn_blocking(move || {
        remove_project_copy_sync(&skill_id, &root, &subdir)
    })
    .await
    .map_err(|error| {
        VibeError::Path(format!("remove_project_copy task failed: {}", error))
    })?
}

pub(crate) fn remove_project_copy_sync(skill_id: &str, root: &str, subdir: &str) -> Result<String, VibeError> {
    validate_skill_id(skill_id)?;
    let target = resolve_project_target(root, subdir)?;
    let dest = target.skills_dir.join(skill_id);
    if vibe_fs::is_link(&dest) {
        // 是链接才摘：悬空死链也允许清理（unlink 即净）
        vibe_fs::remove_symlink(&dest)?;
        crate::utils::config::invalidate_agents_cache();
        return Ok("symlink".to_string());
    }
    if !dest.is_dir() {
        return Err(VibeError::SkillNotFound {
            skill_id: skill_id.to_string(),
        });
    }
    snapshot_into_trash(&dest, "project-sources", skill_id)?;
    if let Err(e) = record_action_for_project(
        HistoryAction::DeleteProjectSource,
        skill_id,
        None,
        Some("delete"),
        Some(&dest.to_string_lossy()),
        Some(root),
        Some(subdir),
    ) {
        warn!("Failed to record DeleteProjectSource (remove copy): {}", e);
    }
    crate::utils::config::invalidate_agents_cache();
    Ok("delete".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::hash::dir_hash;
    use crate::utils::history::{load_history, perform_redo, perform_undo};
    use crate::utils::test_env::{make_skill, Sandbox};
    use std::path::PathBuf;

    fn unique_tmp(label: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "qs-vibe-proj-{}-{}-{}",
            label,
            std::process::id(),
            stamp
        ))
    }

    /// 沙箱：一个项目根 + 库内技能 "alpha"（含 origin 文件，验证 D3 哈希等价）
    struct Fixture {
        sandbox: Sandbox,
        root_raw: String,
        project_skill: PathBuf, // 项目内技能位置（可能不存在）
    }

    impl Fixture {
        fn new() -> Self {
            let project = unique_tmp("root");
            let sandbox = Sandbox::new(&[project.as_path()]);
            let root_raw = project.to_string_lossy().replace('\\', "/");
            Self {
                sandbox,
                root_raw,
                project_skill: project.join(".claude/skills/alpha"),
            }
        }

        fn make_library(&self, body: &str, with_origin: bool) {
            let dir = self.sandbox.vibe_skill("alpha");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: alpha\ndescription: {}\n---\n", body),
            )
            .unwrap();
            if with_origin {
                std::fs::write(dir.join(".vibe-origin.json"), b"{\"method\":\"git\"}").unwrap();
            }
        }

        fn make_project_copy(&self, body: &str) {
            std::fs::create_dir_all(self.project_skill.parent().unwrap()).unwrap();
            make_skill(self.project_skill.parent().unwrap(), "alpha", body);
        }

        fn sync(&self, force: bool, mode: Option<&str>) -> Result<OpReport, VibeError> {
            sync_library_to_project_sync(
                "alpha",
                &self.root_raw,
                ".claude/skills",
                force,
                mode,
            )
        }

        fn adopt(&self, force: bool, link_mode: bool) -> Result<Skill, VibeError> {
            adopt_project_skill_to_library_sync(
                "alpha",
                &self.root_raw,
                ".claude/skills",
                force,
                link_mode,
            )
        }

        fn last_entry(&self) -> crate::models::history::HistoryEntry {
            let store = load_history().unwrap();
            store.entries.last().cloned().expect("history entry")
        }
    }

    #[test]
    fn deploy_copies_library_skill_and_records_history() {
        let fx = Fixture::new();
        fx.make_library("lib", true);

        let report = fx.sync(false, None).expect("deploy");
        assert_eq!(report.mode, "copy");
        assert!(!report.idempotent);
        assert!(fx.project_skill.join("SKILL.md").exists());
        // D3：项目副本不得携带 vibe 状态文件
        assert!(!fx.project_skill.join(".vibe-origin.json").exists());
        assert!(!fx.project_skill.join(".vibe-origin").exists());

        let entry = fx.last_entry();
        assert_eq!(entry.action, HistoryAction::InstallToProject);
        assert_eq!(entry.target_root.as_deref(), Some(fx.root_raw.as_str()));
        assert_eq!(entry.target_subdir.as_deref(), Some(".claude/skills"));
    }

    #[test]
    fn deploy_is_idempotent_when_hash_equal_even_with_library_origin() {
        // 哈希忽略列表是 copy-first 幂等地基：库有 .vibe-origin.json、项目没有 → 仍相等
        let fx = Fixture::new();
        fx.make_library("lib", true);
        fx.sync(false, None).unwrap();
        assert_eq!(
            dir_hash(&fx.project_skill),
            dir_hash(&fx.sandbox.vibe_skill("alpha"))
        );

        let again = fx.sync(false, None).expect("second deploy");
        assert!(again.idempotent, "hash-equal re-deploy must be idempotent");
        // 幂等不追加历史
        let store = load_history().unwrap();
        assert_eq!(store.entries.len(), 1);
    }

    #[test]
    fn drifted_copy_conflict_without_force_and_undo_restores_drifted_content() {
        let fx = Fixture::new();
        fx.make_library("lib", false);
        fx.sync(false, None).unwrap();
        // 用户改项目副本 → 漂移
        std::fs::write(fx.project_skill.join("SKILL.md"), "local edit") .unwrap();

        let err = fx.sync(false, None).unwrap_err();
        assert!(matches!(err, VibeError::Conflict { .. }), "{:?}", err);

        let report = fx.sync(true, None).expect("force update copy");
        assert_eq!(report.mode, "copy");
        assert_eq!(
            std::fs::read_to_string(fx.project_skill.join("SKILL.md")).unwrap(),
            std::fs::read_to_string(fx.sandbox.vibe_skill("alpha").join("SKILL.md")).unwrap()
        );

        let entry = fx.last_entry();
        assert_eq!(entry.action, HistoryAction::UpdateProjectCopy);
        let snapshot = PathBuf::from(entry.source_path.as_ref().unwrap());
        assert!(snapshot.starts_with(fx.sandbox.vibe_dir.join(".trash").join("project-deploys")));

        // undo：恢复漂移后的内容
        perform_undo(&entry).expect("undo update copy");
        assert_eq!(
            std::fs::read_to_string(fx.project_skill.join("SKILL.md")).unwrap(),
            "local edit"
        );
        // redo 不支持（诚实报错）
        assert!(perform_redo(&entry).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn deploy_symlink_mode_links_and_undo_removes_link_only() {
        let fx = Fixture::new();
        fx.make_library("lib", false);
        let report = fx.sync(false, Some("symlink")).expect("symlink deploy");
        assert_eq!(report.mode, "symlink");
        assert!(vibe_fs::is_link(&fx.project_skill));
        assert_eq!(
            vibe_fs::normalize_path(&vibe_fs::read_link_target(&fx.project_skill).unwrap()),
            vibe_fs::normalize_path(&fx.sandbox.vibe_skill("alpha"))
        );

        let entry = fx.last_entry();
        assert_eq!(entry.action, HistoryAction::InstallToProject);
        perform_undo(&entry).unwrap();
        assert!(!fx.project_skill.exists() && !vibe_fs::is_link(&fx.project_skill));
        // 库不受波及
        assert!(fx.sandbox.vibe_skill("alpha").exists());
    }

    #[cfg(unix)]
    #[test]
    fn deploy_rejects_link_pointing_elsewhere() {
        let fx = Fixture::new();
        fx.make_library("lib", false);
        std::fs::create_dir_all(fx.project_skill.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(unique_tmp("elsewhere"), &fx.project_skill).unwrap();
        let err = fx.sync(true, Some("copy")).unwrap_err();
        assert!(err.to_string().contains("链接"), "{:?}", err);
    }

    #[test]
    fn deploy_creates_missing_subdir_and_rejects_unconfigured_root() {
        let fx = Fixture::new();
        fx.make_library("lib", false);
        assert!(!fx.root_raw.is_empty());
        let missing_dir = fx.project_skill.parent().unwrap();
        assert!(!missing_dir.exists());
        fx.sync(false, None).unwrap();
        assert!(missing_dir.exists());

        // 沙箱外 root 必拒
        let stranger = unique_tmp("stranger");
        let err = sync_library_to_project_sync("alpha", &stranger.to_string_lossy(), ".claude/skills", false, None).unwrap_err();
        assert!(err.to_string().contains("project_roots"), "{:?}", err);
        // 非法 subdir 必拒
        assert!(resolve_project_target(&fx.root_raw, "../evil").is_err());
        // 非法 skill_id 必拒
        assert!(sync_library_to_project_sync("../escape", &fx.root_raw, ".claude/skills", false, None).is_err());
    }

    #[test]
    fn import_keeps_project_files_and_undo_deletes_only_library() {
        let fx = Fixture::new();
        fx.make_project_copy("project version");

        let skill = fx.adopt(false, false).expect("import");
        assert!(skill.path.ends_with("alpha"));
        let lib = fx.sandbox.vibe_skill("alpha");
        assert!(lib.join("SKILL.md").exists());
        // 溯源写库内（method=local-folder、source_path=项目路径）
        let origin = crate::utils::origin::read_skill_origin(&lib).expect("origin");
        assert_eq!(origin.method, crate::utils::origin::SOURCE_METHOD_LOCAL_FOLDER);
        assert!(origin.source_path.is_some());
        // D2：项目文件原样保留、仍是真实目录
        assert!(fx.project_skill.is_dir() && !vibe_fs::is_link(&fx.project_skill));

        let entry = fx.last_entry();
        assert_eq!(entry.action, HistoryAction::Install);
        assert_eq!(entry.target_root.as_deref(), Some(fx.root_raw.as_str()));
        perform_undo(&entry).unwrap();
        assert!(!lib.exists());
        assert!(fx.project_skill.exists()); // 项目不受波及
    }

    #[cfg(unix)]
    #[test]
    fn import_linked_full_undo_chain() {
        let fx = Fixture::new();
        fx.make_project_copy("unique content");

        fx.adopt(false, true).expect("import+link");
        let lib = fx.sandbox.vibe_skill("alpha");
        assert!(lib.exists());
        assert!(vibe_fs::is_link(&fx.project_skill));

        let entry = fx.last_entry();
        assert_eq!(entry.action, HistoryAction::ImportProjectLinked);
        let snapshot = PathBuf::from(entry.source_path.as_ref().unwrap());
        assert!(snapshot.is_dir());

        perform_undo(&entry).expect("undo import-linked");
        // ① 库副本删除 ② 项目恢复真实副本（内容=并入时版本）③ 链接消失
        assert!(!lib.exists());
        assert!(!vibe_fs::is_link(&fx.project_skill));
        assert!(fx.project_skill.join("SKILL.md").exists());
        assert!(std::fs::read_to_string(fx.project_skill.join("SKILL.md"))
            .unwrap()
            .contains("unique content"));
        assert!(perform_redo(&entry).is_err());
    }

    #[test]
    fn import_conflict_requires_force_and_force_updates_origin_and_undo_restores() {
        let fx = Fixture::new();
        fx.make_library("library version", false);
        fx.make_project_copy("project version");

        let err = fx.adopt(false, false).unwrap_err();
        assert!(matches!(err, VibeError::Conflict { .. }), "{:?}", err);
        // 未 force 前库内容不可被动过
        assert!(std::fs::read_to_string(fx.sandbox.vibe_skill("alpha").join("SKILL.md"))
            .unwrap()
            .contains("library version"));

        fx.adopt(true, false).expect("force overwrite");
        assert!(std::fs::read_to_string(fx.sandbox.vibe_skill("alpha").join("SKILL.md"))
            .unwrap()
            .contains("project version"));
        // 覆盖后刷新库内 origin.source_path（clear 保留旧 origin 文件不刷新会指错）
        let origin = crate::utils::origin::read_skill_origin(&fx.sandbox.vibe_skill("alpha")).unwrap();
        assert_eq!(
            origin.source_path.as_deref(),
            Some(fx.project_skill.to_string_lossy().as_ref())
        );

        let entry = fx.last_entry();
        assert_eq!(entry.action, HistoryAction::Update);
        perform_undo(&entry).unwrap();
        assert!(std::fs::read_to_string(fx.sandbox.vibe_skill("alpha").join("SKILL.md"))
            .unwrap()
            .contains("library version"));
    }

    #[cfg(unix)]
    #[test]
    fn force_overwrite_rejected_when_library_is_reference_link() {
        // 评审 P1-7：库位是 reference 安装的 symlink——force 会穿透清空被引用源仓库
        let fx = Fixture::new();
        fx.make_project_copy("project wins?");
        let real_repo = unique_tmp("source-repo");
        make_skill(&real_repo, "alpha", "repo content");
        std::fs::create_dir_all(&fx.sandbox.vibe_dir).unwrap();
        std::os::unix::fs::symlink(&real_repo, fx.sandbox.vibe_skill("alpha")).unwrap();

        let err = fx.adopt(true, false).unwrap_err();
        assert!(err.to_string().contains("链接"), "{:?}", err);
        // 源仓库毫发无损
        assert!(real_repo.join("alpha/SKILL.md").exists());
    }

    #[cfg(unix)]
    #[test]
    fn detach_project_link_roundtrip_via_history() {
        let fx = Fixture::new();
        fx.make_library("lib", false);
        fx.sync(false, Some("symlink")).unwrap();

        let mode = detach_project_link_sync("alpha", &fx.root_raw, ".claude/skills").unwrap();
        assert_eq!(mode, "copy");
        assert!(!vibe_fs::is_link(&fx.project_skill));
        assert!(fx.project_skill.join("SKILL.md").exists());

        let entry = fx.last_entry();
        assert_eq!(entry.action, HistoryAction::DetachKeepLocalCopy);
        // 绝对 source_path（现网 bug 回归面）：undo 先归档现副本再重链
        assert!(PathBuf::from(entry.source_path.as_ref().unwrap()).is_absolute());
        perform_undo(&entry).expect("undo detach (absolute source_path)");
        assert!(vibe_fs::is_link(&fx.project_skill));
        perform_redo(&entry).expect("redo detach");
        assert!(!vibe_fs::is_link(&fx.project_skill));
    }

    #[test]
    fn batch_deploy_multiple_targets_records_per_target_history() {
        let project_a = unique_tmp("rootA");
        let project_b = unique_tmp("rootB");
        let sandbox = Sandbox::new(&[project_a.as_path(), project_b.as_path()]);
        let lib = sandbox.vibe_skill("alpha");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("SKILL.md"), "---\nname: alpha\n---\n").unwrap();
        let raw_a = project_a.to_string_lossy().replace('\\', "/");
        let raw_b = project_b.to_string_lossy().replace('\\', "/");

        let result = batch_project_link_action_sync(
            "alpha",
            vec![
                ProjectTargetRef { root: raw_a.clone(), subdir: ".claude/skills".into() },
                ProjectTargetRef { root: raw_b.clone(), subdir: "skills".into() },
            ],
            "deploy",
        )
        .unwrap();
        assert_eq!(result.synced_count, 2, "{:?}", result.errors);
        assert!(project_a.join(".claude/skills/alpha/SKILL.md").exists());
        assert!(project_b.join("skills/alpha/SKILL.md").exists());
        let store = load_history().unwrap();
        let actions: Vec<_> = store
            .entries
            .iter()
            .filter(|e| e.action == HistoryAction::InstallToProject)
            .collect();
        assert_eq!(actions.len(), 2);
    }

    #[test]
    fn list_project_targets_filters_missing_by_default() {
        let project = unique_tmp("targets");
        let _sandbox = Sandbox::new(&[project.as_path()]);
        make_skill(&project.join(".claude/skills"), "x", "1");

        let existing = list_project_targets_sync(false).unwrap();
        assert_eq!(existing.len(), 1);
        assert!(existing[0].exists);
        assert_eq!(existing[0].skill_count, 1);
        assert_eq!(existing[0].subdir, ".claude/skills");

        // 目标数随启用派生集动态变化（未来加 agent 不漂移）
        let all = list_project_targets_sync(true).unwrap();
        assert_eq!(
            all.len(),
            enabled_project_skill_subdirs(&load_config().unwrap()).len()
        );
        assert!(all.iter().filter(|t| !t.exists).count() > 0);
    }

    #[test]
    fn legacy_github_subdir_not_exposed_as_target_but_sandbox_accepts() {
        // v0.4 重构：`.github/skills` 不再主动扫描/暴露为分发目标（启用派生集无此项，
        // 内置清单也无 Copilot agent），但沙箱校验放行——存量历史条目 undo 不破坏。
        let project = unique_tmp("github-legacy");
        let _sandbox = Sandbox::new(&[project.as_path()]);
        make_skill(&project.join(".github/skills"), "x", "1");

        for include_missing in [false, true] {
            let listed = list_project_targets_sync(include_missing).unwrap();
            assert!(
                listed.iter().all(|t| t.subdir != ".github/skills"),
                "遗留 .github/skills 不应暴露为可分发目标：{:?}",
                listed.iter().map(|t| &t.subdir).collect::<Vec<_>>()
            );
        }

        let raw = project.to_string_lossy().replace('\\', "/");
        assert!(
            resolve_project_target(&raw, ".github/skills").is_ok(),
            "沙箱必须放行遗留 subdir"
        );
    }

    #[test]
    fn remove_project_copy_link_and_realdir_paths() {
        let fx = Fixture::new();
        // 真实副本：trash + DeleteProjectSource，undo 恢复内容
        fx.make_project_copy("precious");
        remove_project_copy_sync("alpha", &fx.root_raw, ".claude/skills").unwrap();
        assert!(!fx.project_skill.exists());
        let entry = fx.last_entry();
        assert_eq!(entry.action, HistoryAction::DeleteProjectSource);
        perform_undo(&entry).unwrap();
        assert!(fx.project_skill.join("SKILL.md").exists());

        // 悬空死链：仅摘除
        std::fs::remove_dir_all(&fx.project_skill).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(unique_tmp("gone"), &fx.project_skill).unwrap();
            remove_project_copy_sync("alpha", &fx.root_raw, ".claude/skills").unwrap();
            assert!(!vibe_fs::is_link(&fx.project_skill));
        }
    }
}
