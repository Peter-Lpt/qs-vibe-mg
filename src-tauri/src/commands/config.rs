use std::fs;

use crate::errors::VibeError;
use crate::utils::config::{
    invalidate_agents_cache,
    load_config,
    normalize_project_roots,
    save_config,
    suggest_project_roots as build_project_root_suggestions,
    Config,
    ProjectRootSuggestion,
};
use crate::utils::fs::copy_dir_all;
use crate::utils::path::{expand_tilde, vibe_skills_dir};

/// 获取配置
#[tauri::command]
pub async fn get_config() -> Result<Config, VibeError> {
    tauri::async_runtime::spawn_blocking(load_config)
        .await
        .map_err(|error| VibeError::Path(format!("get_config task failed: {}", error)))?
}

#[tauri::command]
pub async fn suggest_project_roots() -> Result<Vec<ProjectRootSuggestion>, VibeError> {
    tauri::async_runtime::spawn_blocking(|| Ok(build_project_root_suggestions()))
        .await
        .map_err(|error| VibeError::Path(format!("suggest_project_roots task failed: {}", error)))?
}

/// 更新配置
#[tauri::command]
pub async fn update_config(
    theme: Option<String>,
    locale: Option<String>,
    sync_mode_default: Option<String>,
    max_history: Option<u32>,
    project_roots: Option<Vec<String>>,
    auto_check_updates: Option<bool>,
    project_deploy_mode_default: Option<String>,
) -> Result<Config, VibeError> {
    tauri::async_runtime::spawn_blocking(move || {
        update_config_sync(
            theme,
            locale,
            sync_mode_default,
            max_history,
            project_roots,
            auto_check_updates,
            project_deploy_mode_default,
        )
    })
    .await
    .map_err(|error| VibeError::Path(format!("update_config task failed: {}", error)))?
}

fn update_config_sync(
    theme: Option<String>,
    locale: Option<String>,
    sync_mode_default: Option<String>,
    max_history: Option<u32>,
    project_roots: Option<Vec<String>>,
    auto_check_updates: Option<bool>,
    project_deploy_mode_default: Option<String>,
) -> Result<Config, VibeError> {
    let mut config = load_config()?;

    if let Some(t) = theme {
        config.ui.theme = t;
    }
    if let Some(l) = locale {
        config.ui.locale = l;
    }
    if let Some(s) = sync_mode_default {
        config.sync_mode_default = s;
    }
    if let Some(m) = max_history {
        // H4：钳制下限，避免 record_action 对空历史 remove(0) panic
        config.history.max_entries = m.max(1);
    }
    if let Some(roots) = project_roots {
        config.project_roots = normalize_project_roots(roots);
    }
    if let Some(auto) = auto_check_updates {
        config.ui.auto_check_updates = auto;
    }
    if let Some(mode) = project_deploy_mode_default {
        // D1：白名单校验，脏值回退 copy
        config.project_deploy_mode_default = match mode.as_str() {
            "symlink" => "symlink",
            _ => "copy",
        }
        .to_string();
    }

    // 注：update_config 只按显式参数改字段——project_subdir_defaults 由
    // set_project_subdir_default 独立维护，load_config 新读后原样保留，无覆盖问题。
    save_config(&config)?;
    Ok(config)
}

/// v0.4 §7.6：设置某项目根的默认分发子目录（subdir=None 清除该根的记忆项）。
#[tauri::command]
pub async fn set_project_subdir_default(
    root: String,
    subdir: Option<String>,
) -> Result<Config, VibeError> {
    tauri::async_runtime::spawn_blocking(move || set_project_subdir_default_sync(root, subdir))
        .await
        .map_err(|error| {
            VibeError::Path(format!("set_project_subdir_default task failed: {}", error))
        })?
}

fn set_project_subdir_default_sync(
    root: String,
    subdir: Option<String>,
) -> Result<Config, VibeError> {
    let mut config = load_config()?;
    let normalized = crate::utils::target::normalize_root_str(&root);
    match subdir {
        Some(s) => {
            // 沙箱校验集（启用派生 ∪ 全部 agent 声明 ∪ 通用 ∪ 遗留）：
            // 允许遗留值作为默认，避免用户已有配置在 agent 禁用/下架后报错。
            if !crate::utils::config::project_skill_subdir_sandbox(&config).contains(&s) {
                return Err(VibeError::Path(format!("非法的项目技能子目录：{}", s)));
            }
            config.project_subdir_defaults.insert(normalized, s);
        }
        None => {
            config.project_subdir_defaults.remove(&normalized);
        }
    }
    save_config(&config)?;
    Ok(config)
}

/// 设置 vibe-skills 目录路径，可选迁移旧数据
#[tauri::command]
pub async fn set_vibe_skills_path(new_path: String, migrate: bool) -> Result<Config, VibeError> {
    tauri::async_runtime::spawn_blocking(move || set_vibe_skills_path_sync(new_path, migrate))
        .await
        .map_err(|error| VibeError::Path(format!("set_vibe_skills_path task failed: {}", error)))?
}

fn set_vibe_skills_path_sync(new_path: String, migrate: bool) -> Result<Config, VibeError> {
    let expanded = expand_tilde(&new_path)?;
    let old_dir = vibe_skills_dir()?;

    let mut config = load_config()?;

    // 如果需要迁移，将旧目录内容复制到新目录
    if migrate && old_dir.exists() {
        if !expanded.exists() {
            fs::create_dir_all(&expanded)?;
        }

        // 迁移配置文件
        let old_config_path = old_dir.join(".vibe-config.json");
        let new_config_path = expanded.join(".vibe-config.json");
        if old_config_path.exists() && !new_config_path.exists() {
            fs::copy(&old_config_path, &new_config_path)?;
        }

        // 迁移历史文件
        let old_history_path = old_dir.join(".vibe-history.json");
        let new_history_path = expanded.join(".vibe-history.json");
        if old_history_path.exists() && !new_history_path.exists() {
            fs::copy(&old_history_path, &new_history_path)?;
        }

        // 迁移 .trash 回收站（含可恢复的删除快照），避免迁移后历史删除无法找回
        let old_trash = old_dir.join(".trash");
        let new_trash = expanded.join(".trash");
        if old_trash.exists() && !new_trash.exists() {
            copy_dir_all(&old_trash, &new_trash)?;
        }

        // 迁移 skill 目录
        for entry in fs::read_dir(&old_dir)? {
            let entry = entry?;
            let path = entry.path();
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();

            // 跳过配置和历史文件（.trash 已在上面单独迁移）
            if name.starts_with('.') {
                continue;
            }

            let dest = expanded.join(&name);
            if !dest.exists() {
                if path.is_dir() {
                    copy_dir_all(&path, &dest)?;
                } else {
                    fs::copy(&path, &dest)?;
                }
            }
        }
    }

    // 更新配置
    config.vibe_skills_path = Some(new_path);
    save_config(&config)?;
    invalidate_agents_cache(); // vibe 目录可能变更，agent 缓存失效（P5）

    Ok(config)
}
