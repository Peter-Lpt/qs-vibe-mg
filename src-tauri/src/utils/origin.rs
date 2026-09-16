use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::errors::VibeError;
use crate::models::origin::SkillOrigin;
use crate::utils::datetime::chrono_now;

const ORIGIN_FILE: &str = ".vibe-origin.json";
const ORIGIN_SIDECAR_DIR: &str = ".vibe-origin";
pub const SOURCE_METHOD_LOCAL_FOLDER: &str = "local-folder";
pub const SOURCE_METHOD_GIT: &str = "git";
pub const SOURCE_METHOD_NPM: &str = "npm";
pub const SOURCE_METHOD_NPX: &str = "npx";
pub const SOURCE_METHOD_MARKETPLACE: &str = "marketplace";
pub const UPDATE_STATUS_AUTO: &str = "auto_update";
pub const UPDATE_STATUS_BEST_EFFORT: &str = "best_effort";
pub const UPDATE_STATUS_UNKNOWN: &str = "unknown";
const SOURCE_COMMAND_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitProbe {
    pub remote_url: String,
    pub commit: String,
    pub branch: Option<String>,
}

pub fn origin_file_path(skill_dir: &Path) -> PathBuf {
    skill_dir.join(ORIGIN_FILE)
}

pub fn origin_sidecar_file_path(skill_dir: &Path) -> Option<PathBuf> {
    let parent = skill_dir.parent()?;
    let name = skill_dir.file_name()?.to_string_lossy().to_string();
    Some(parent.join(ORIGIN_SIDECAR_DIR).join(format!("{}.json", name)))
}

pub fn build_install_origin(source_path: &Path) -> SkillOrigin {
    if let Some(probe) = probe_git_origin(source_path) {
        return build_git_origin(source_path, &probe);
    }

    SkillOrigin {
        method: SOURCE_METHOD_LOCAL_FOLDER.to_string(),
        provider: None,
        url: None,
        commit: None,
        branch: None,
        installed_at: chrono_now(),
        installed_by: Some("qs-vibe-mg".to_string()),
        trust_level: "explicit".to_string(),
        source_path: Some(source_path.to_string_lossy().to_string()),
        command: Some(format!("local-folder {}", source_path.to_string_lossy())),
        update_command: None,
        refresh_command: None,
        package_name: None,
        version: None,
        sync_mode: Some("copy".to_string()),
        last_checked_at: None,
    }
}

pub fn build_command_origin(source_path: &Path, command: &str) -> SkillOrigin {
    let method = infer_source_method_from_text(command)
        .unwrap_or_else(|| SOURCE_METHOD_LOCAL_FOLDER.to_string());

    SkillOrigin {
        method,
        provider: None,
        url: None,
        commit: None,
        branch: None,
        installed_at: chrono_now(),
        installed_by: Some("qs-vibe-mg".to_string()),
        trust_level: "explicit".to_string(),
        source_path: Some(source_path.to_string_lossy().to_string()),
        command: Some(command.to_string()),
        update_command: Some(command.to_string()),
        refresh_command: Some(command.to_string()),
        package_name: None,
        version: None,
        sync_mode: Some("copy".to_string()),
        last_checked_at: None,
    }
}

pub fn build_git_origin(source_path: &Path, probe: &GitProbe) -> SkillOrigin {
    SkillOrigin {
        method: SOURCE_METHOD_GIT.to_string(),
        provider: infer_provider_from_url(&probe.remote_url),
        url: Some(probe.remote_url.clone()),
        commit: Some(probe.commit.clone()),
        branch: probe.branch.clone(),
        installed_at: chrono_now(),
        installed_by: Some("qs-vibe-mg".to_string()),
        trust_level: "explicit".to_string(),
        source_path: Some(source_path.to_string_lossy().to_string()),
        command: Some(format!("git-source {}", source_path.to_string_lossy())),
        update_command: Some("git pull --ff-only".to_string()),
        refresh_command: Some("git pull --ff-only".to_string()),
        package_name: None,
        version: None,
        sync_mode: Some("copy".to_string()),
        last_checked_at: None,
    }
}

pub fn trust_level_for(origin: Option<&SkillOrigin>) -> String {
    origin
        .map(|o| {
            if o.trust_level.trim().is_empty() {
                "explicit".to_string()
            } else {
                o.trust_level.clone()
            }
        })
        .unwrap_or_else(|| "unknown".to_string())
}

#[allow(dead_code)]
pub fn source_method_for(origin: Option<&SkillOrigin>) -> String {
    origin
        .map(|o| normalize_source_method(&o.method))
        .unwrap_or_else(|| UPDATE_STATUS_UNKNOWN.to_string())
}

pub fn update_status_for(origin: Option<&SkillOrigin>, skill_dir: Option<&Path>) -> String {
    let Some(origin) = origin else {
        return UPDATE_STATUS_UNKNOWN.to_string();
    };

    let method = normalize_source_method(&origin.method);
    let command = origin.command.as_deref().unwrap_or_default();
    let update_command = origin.update_command.as_deref().unwrap_or_default();

    if !update_command.trim().is_empty() {
        return UPDATE_STATUS_AUTO.to_string();
    }

    if let Some(inferred) = infer_source_method_from_text(command) {
        if inferred == SOURCE_METHOD_NPM
            || inferred == SOURCE_METHOD_NPX
            || inferred == SOURCE_METHOD_MARKETPLACE
        {
            return UPDATE_STATUS_BEST_EFFORT.to_string();
        }
    }

    if method == SOURCE_METHOD_GIT {
        if origin
            .url
            .as_ref()
            .is_some_and(|url| !url.trim().is_empty())
            || skill_dir.and_then(probe_git_origin).is_some()
        {
            return UPDATE_STATUS_AUTO.to_string();
        }
        return UPDATE_STATUS_BEST_EFFORT.to_string();
    }

    if matches!(
        method.as_str(),
        SOURCE_METHOD_NPM | SOURCE_METHOD_NPX | SOURCE_METHOD_MARKETPLACE
    ) || infer_source_method_from_text(command).is_some()
    {
        return UPDATE_STATUS_BEST_EFFORT.to_string();
    }

    if method == SOURCE_METHOD_LOCAL_FOLDER {
        if skill_dir.and_then(probe_git_origin).is_some() {
            return UPDATE_STATUS_AUTO.to_string();
        }
        return UPDATE_STATUS_BEST_EFFORT.to_string();
    }

    UPDATE_STATUS_UNKNOWN.to_string()
}

pub fn normalize_source_method(method: &str) -> String {
    match method.trim().to_ascii_lowercase().as_str() {
        "local-folder" | "local_folder" | "folder" | "local" => {
            SOURCE_METHOD_LOCAL_FOLDER.to_string()
        }
        "git" | "github" | "gitee" | "gitlab" => SOURCE_METHOD_GIT.to_string(),
        "npm" => SOURCE_METHOD_NPM.to_string(),
        "npx" => SOURCE_METHOD_NPX.to_string(),
        "marketplace" | "market" => SOURCE_METHOD_MARKETPLACE.to_string(),
        other if other.is_empty() => UPDATE_STATUS_UNKNOWN.to_string(),
        other => other.to_string(),
    }
}

pub fn infer_provider_from_url(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    if lower.contains("github.com") {
        Some("github".to_string())
    } else if lower.contains("gitee.com") {
        Some("gitee".to_string())
    } else if lower.contains("gitlab.com") {
        Some("gitlab".to_string())
    } else {
        None
    }
}

pub fn infer_source_method_from_text(text: &str) -> Option<String> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.contains("npx ") || lower.starts_with("npx") {
        Some(SOURCE_METHOD_NPX.to_string())
    } else if lower.contains("npm exec")
        || lower.contains("npm install")
        || lower.contains("npm i ")
        || lower.contains("pnpm add")
    {
        Some(SOURCE_METHOD_NPM.to_string())
    } else if lower.contains("plugin marketplace")
        || lower.contains("skill store")
        // F11：裸 "claude"/"marketplace" 子串误判率过高（如 `my-claude-tools install`），
        // 只有明确的「claude/codex + plugin install」组合才推断为 marketplace
        || ((lower.contains("claude") || lower.contains("codex"))
            && (lower.contains(" plugin install") || lower.contains(" plugin add")
                || lower.contains("plugins install")))
    {
        Some(SOURCE_METHOD_MARKETPLACE.to_string())
    } else {
        None
    }
}

pub fn probe_git_origin(path: &Path) -> Option<GitProbe> {
    if !path.exists() {
        return None;
    }

    let remote_url = run_git(path, ["remote", "get-url", "origin"])?;
    let commit = run_git(path, ["rev-parse", "HEAD"])?;
    let branch = run_git(path, ["rev-parse", "--abbrev-ref", "HEAD"]);

    Some(GitProbe {
        remote_url,
        commit,
        branch,
    })
}

/// 列出 `path` **子树内**的未提交变更，返回变更路径（相对仓库根）。
///
/// 必须带 `-- .` 路径限定：Git 源仓库常是 monorepo（一个仓库放多个插件/技能，
/// 如 plugin-marketplace/r-d-center 下的 java-audit、vision、wps-docs），
/// 不加限定时仓库别处的脏文件会让所有技能更新一起被拦（真实报错：
/// 更新 java-thread-audit 失败，而它自己目录是干净的）。
/// 真会被本次更新覆盖的冲突文件，`git pull --ff-only --no-rebase`（merge 模式）
/// 自己会拒绝，不会丢改动——子树限定的前提是 pull 必须走 merge，见 git_pull_ff_only。
///
/// `path` 为仓库根时行为与全仓库检查一致。
pub fn git_dirty_paths(path: &Path) -> Result<Vec<String>, VibeError> {
    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["status", "--porcelain", "--", "."])
        .output()
        .map_err(VibeError::Io)?;

    if !output.status.success() {
        return Err(VibeError::Path(format!(
            "Unable to inspect Git status for {}",
            path.display()
        )));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    // porcelain v1 每行格式为「两列状态码 + 空格 + 路径」，只保留路径部分
    Ok(stdout
        .lines()
        .map(|line| line.splitn(2, ' ').nth(1).unwrap_or(line).trim())
        .filter(|line| !line.is_empty())
        .map(String::from)
        .collect())
}

pub fn git_pull_ff_only(path: &Path) -> Result<(), VibeError> {
    // F9：网络操作必须有超时上限，否则一条挂网的 pull 卡死整个更新流程
    const PULL_TIMEOUT: Duration = Duration::from_secs(120);

    // --no-rebase 必须显式传：源仓库若配置了 pull.rebase / branch.<name>.rebase，
    // git 会丢弃 --ff-only 改跑 rebase，而 rebase 要求**整仓库干净**——monorepo 里
    // 别处的脏文件（本技能子树干净、上方脏检查已放行）会让更新恒失败。真实报错：
    // 更新 java-thread-audit 失败，`cannot pull with rebase: You have unstaged changes`。
    // 强制 merge 后语义与 git_dirty_paths 的子树限定一致：只在本技能文件会被覆盖时拒绝。
    let mut child = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["pull", "--ff-only", "--no-rebase"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(VibeError::Io)?;

    let started = Instant::now();
    loop {
        match child.try_wait().map_err(VibeError::Io)? {
            Some(_) => break,
            None if started.elapsed() >= PULL_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(VibeError::Path(format!(
                    "Git pull timed out after {}s: {}",
                    PULL_TIMEOUT.as_secs(),
                    path.display()
                )));
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }

    let output = child.wait_with_output().map_err(VibeError::Io)?;
    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(VibeError::Path(format!(
        "Git pull failed for {}: {}",
        path.display(),
        if stderr.is_empty() {
            "check remote access, permissions, or local conflicts".to_string()
        } else {
            stderr
        }
    )))
}

pub fn run_update_command(command: &str, cwd: Option<&Path>) -> Result<(), VibeError> {
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(command);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-lc").arg(command);
        c
    };

    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }

    // F8：接管 stdio，失败时才能把 stderr 透传给用户（此前恒空、诊断全丢）
    cmd.env("CI", "1")
        .env("NPM_CONFIG_YES", "true")
        .env("npm_config_yes", "true")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    tracing::info!(command = %command, cwd = ?cwd, timeout_seconds = SOURCE_COMMAND_TIMEOUT.as_secs(), "Running skill source command");
    let mut child = cmd.spawn().map_err(|error| {
        tracing::error!(command = %command, error = %error, "Skill source command could not start");
        VibeError::Io(error)
    })?;

    // 排水线程：防止管道写满阻塞子进程，同时保留输出用于诊断
    let stdout_handle = child.stdout.take().map(spawn_drain);
    let stderr_handle = child.stderr.take().map(spawn_drain);

    let started_at = Instant::now();
    loop {
        if child.try_wait().map_err(VibeError::Io)?.is_some() {
            break;
        }
        if started_at.elapsed() >= SOURCE_COMMAND_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            let message = format!("command timed out after {} seconds", SOURCE_COMMAND_TIMEOUT.as_secs());
            tracing::warn!(command = %command, timeout_seconds = SOURCE_COMMAND_TIMEOUT.as_secs(), "Skill source command timed out");
            return Err(VibeError::Path(format!("Update command failed for {}: {}", command, message)));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let status = child.wait().map_err(VibeError::Io)?;
    let stdout = stdout_handle.and_then(join_drain).unwrap_or_default();
    let stderr = stderr_handle.and_then(join_drain).unwrap_or_default();

    if status.success() {
        let stdout = String::from_utf8_lossy(&stdout).trim().to_string();
        if !stdout.is_empty() {
            tracing::debug!(command = %command, output = %stdout, "Skill source command completed");
        }
        return Ok(());
    }

    let stderr_text = String::from_utf8_lossy(&stderr).trim().to_string();
    let stdout_text = String::from_utf8_lossy(&stdout).trim().to_string();
    let detail = if !stderr_text.is_empty() { stderr_text } else { stdout_text };
    tracing::warn!(command = %command, exit_code = ?status.code(), output = %detail, "Skill source command failed");
    Err(VibeError::Path(format!(
        "Update command failed for {}: {}",
        command,
        if detail.is_empty() {
            "check command availability, permissions, or source configuration".to_string()
        } else {
            detail
        }
    )))
}

/// 起线程持续排空管道，避免子进程因管道写满而阻塞
fn spawn_drain(pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut reader = pipe;
        let _ = std::io::Read::read_to_end(&mut reader, &mut buf);
        buf
    })
}

fn join_drain(handle: std::thread::JoinHandle<Vec<u8>>) -> Option<Vec<u8>> {
    handle.join().ok()
}

pub fn refresh_git_origin(origin: &mut SkillOrigin, probe: &GitProbe) {
    origin.method = SOURCE_METHOD_GIT.to_string();
    origin.provider = infer_provider_from_url(&probe.remote_url).or_else(|| origin.provider.clone());
    origin.url = Some(probe.remote_url.clone());
    origin.commit = Some(probe.commit.clone());
    origin.branch = probe.branch.clone();
    origin.update_command = Some("git pull --ff-only".to_string());
    origin.refresh_command = Some("git pull --ff-only".to_string());
    origin.last_checked_at = Some(chrono_now());
    if origin.trust_level.trim().is_empty() {
        origin.trust_level = "explicit".to_string();
    }
}

fn run_git<const N: usize>(path: &Path, args: [&str; N]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(args)
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

pub fn read_skill_origin(skill_dir: &Path) -> Option<SkillOrigin> {
    if let Some(origin) = read_skill_origin_direct_or_sidecar(skill_dir) {
        return Some(normalize_loaded_origin(origin));
    }

    if let Ok(target) = crate::utils::fs::read_link_target(skill_dir) {
        if let Some(origin) = read_skill_origin_direct_or_sidecar(&target) {
            return Some(normalize_loaded_origin(origin));
        }
    }

    None
}

pub fn write_skill_origin(skill_dir: &Path, origin: &SkillOrigin) -> Result<(), VibeError> {
    write_skill_origin_to_path(&origin_file_path(skill_dir), origin)
}

pub fn write_skill_origin_sidecar(skill_dir: &Path, origin: &SkillOrigin) -> Result<(), VibeError> {
    let path = origin_sidecar_file_path(skill_dir).ok_or_else(|| {
        VibeError::Path(format!(
            "Unable to generate origin sidecar for {}",
            skill_dir.display()
        ))
    })?;
    write_skill_origin_to_path(&path, origin)
}

fn write_skill_origin_to_path(path: &Path, origin: &SkillOrigin) -> Result<(), VibeError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let content =
        serde_json::to_string_pretty(origin).map_err(|e| VibeError::Config(e.to_string()))?;
    fs::write(path, content)?;
    Ok(())
}

fn read_skill_origin_from_path(path: &Path) -> Option<SkillOrigin> {
    let content = fs::read_to_string(path).ok()?;
    serde_json::from_str::<SkillOrigin>(&content).ok()
}

fn read_skill_origin_direct_or_sidecar(skill_dir: &Path) -> Option<SkillOrigin> {
    if let Some(origin) = read_skill_origin_from_path(&origin_file_path(skill_dir)) {
        return Some(origin);
    }
    if let Some(sidecar_path) = origin_sidecar_file_path(skill_dir) {
        if let Some(origin) = read_skill_origin_from_path(&sidecar_path) {
            return Some(origin);
        }
    }
    None
}

fn normalize_loaded_origin(mut origin: SkillOrigin) -> SkillOrigin {
    if let Some(inferred) = infer_source_method_from_text(origin.command.as_deref().unwrap_or("")) {
        if origin.method.trim().is_empty()
            || normalize_source_method(&origin.method) == SOURCE_METHOD_LOCAL_FOLDER
        {
            origin.method = inferred;
        }
    }

    if origin.update_command.is_none()
        && matches!(
            normalize_source_method(&origin.method).as_str(),
            SOURCE_METHOD_NPM | SOURCE_METHOD_NPX | SOURCE_METHOD_MARKETPLACE
        )
    {
        origin.update_command = origin.command.clone();
    }

    if origin.refresh_command.is_none() {
        origin.refresh_command = origin.update_command.clone();
    }

    origin
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_install_origin_sets_explicit_trust() {
        let origin = build_install_origin(Path::new("F:/skill-source"));
        assert_eq!(origin.method, SOURCE_METHOD_LOCAL_FOLDER);
        assert_eq!(origin.trust_level, "explicit");
        assert_eq!(origin.installed_by.as_deref(), Some("qs-vibe-mg"));
        assert_eq!(update_status_for(Some(&origin), None), UPDATE_STATUS_BEST_EFFORT);
    }

    #[test]
    fn update_status_requires_origin_for_unknown() {
        assert_eq!(update_status_for(None, None), UPDATE_STATUS_UNKNOWN);
    }

    #[test]
    fn update_status_allows_explicit_update_command() {
        let mut origin = build_install_origin(Path::new("F:/skill-source"));
        origin.update_command = Some("git pull".to_string());
        assert_eq!(update_status_for(Some(&origin), None), UPDATE_STATUS_AUTO);
    }

    #[test]
    fn normalize_source_method_maps_aliases() {
        assert_eq!(normalize_source_method("github"), SOURCE_METHOD_GIT);
        assert_eq!(normalize_source_method("npx"), SOURCE_METHOD_NPX);
        assert_eq!(normalize_source_method("market"), SOURCE_METHOD_MARKETPLACE);
    }

    #[test]
    fn build_git_origin_uses_git_method() {
        let probe = GitProbe {
            remote_url: "https://github.com/example/skill.git".to_string(),
            commit: "abc123".to_string(),
            branch: Some("main".to_string()),
        };
        let origin = build_git_origin(Path::new("F:/skill-source"), &probe);
        assert_eq!(origin.method, SOURCE_METHOD_GIT);
        assert_eq!(origin.provider.as_deref(), Some("github"));
        assert_eq!(
            origin.url.as_deref(),
            Some("https://github.com/example/skill.git")
        );
        assert_eq!(origin.commit.as_deref(), Some("abc123"));
        assert_eq!(origin.branch.as_deref(), Some("main"));
        assert_eq!(origin.update_command.as_deref(), Some("git pull --ff-only"));
    }

    #[test]
    fn build_command_origin_records_command() {
        let origin = build_command_origin(Path::new("F:/skill-source"), "npx my-skill");
        assert_eq!(origin.method, SOURCE_METHOD_NPX);
        assert_eq!(origin.source_path.as_deref(), Some("F:/skill-source"));
        assert_eq!(origin.command.as_deref(), Some("npx my-skill"));
        assert_eq!(origin.update_command.as_deref(), Some("npx my-skill"));
        assert_eq!(origin.refresh_command.as_deref(), Some("npx my-skill"));
    }

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "vibe_{}_{}",
            tag,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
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
    fn git_dirty_paths_is_scoped_to_the_requested_subtree() {
        // 回归：monorepo 源仓库（一个仓库放多个插件）中别处的脏文件不应计入本技能的脏检查
        let root = temp_dir("dirty_scope");
        let skill = root.join("plugins/java-audit/skills/java-thread-audit");
        let other = root.join("plugins/vision/mcp");
        fs::create_dir_all(&skill).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(skill.join("SKILL.md"), "---\nname: a\n---\n").unwrap();
        fs::write(other.join("vision-mcp.ts"), "export const x = 1;\n").unwrap();

        git_ok(&root, &["init", "-b", "main"]);
        git_ok(&root, &["config", "user.email", "t@example.com"]);
        git_ok(&root, &["config", "user.name", "t"]);
        git_ok(&root, &["add", "."]);
        git_ok(&root, &["commit", "-m", "initial"]);

        // 1) 无关子目录 modified → 本技能子树干净
        fs::write(other.join("vision-mcp.ts"), "export const x = 2;\n").unwrap();
        assert!(git_dirty_paths(&skill).unwrap().is_empty());

        // 2) 本技能子目录 modified → 列出变更路径（相对仓库根）
        fs::write(skill.join("SKILL.md"), "---\nname: a\ndescription: dirty\n---\n").unwrap();
        let dirty = git_dirty_paths(&skill).unwrap();
        assert_eq!(dirty.len(), 1);
        assert!(dirty[0].replace('\\', "/").ends_with("java-thread-audit/SKILL.md"));

        // 3) 本技能子目录新增未跟踪文件同样计入
        fs::write(skill.join("notes.md"), "x\n").unwrap();
        fs::write(other.join("vision-mcp.ts"), "export const x = 1;\n").unwrap();
        let dirty = git_dirty_paths(&skill).unwrap();
        assert_eq!(dirty.len(), 2);

        // 4) 仓库根上检查 → 全仓库口径不变
        fs::write(other.join("vision-mcp.ts"), "export const x = 3;\n").unwrap();
        assert_eq!(git_dirty_paths(&root).unwrap().len(), 3);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn git_pull_ff_only_ignores_rebase_config() {
        // 回归：源仓库配置 pull.rebase=true 时，git 会丢弃 --ff-only 改跑 rebase，
        // 而 rebase 要求整仓库干净——monorepo 里别处的脏文件（本技能子树干净）
        // 会让更新恒失败。真实报错：cannot pull with rebase: You have unstaged changes。
        let root = temp_dir("pull_rebase");
        let upstream = root.join("upstream");
        let clone = root.join("clone");
        let skill_subdir = "plugins/java-audit/skills/java-thread-audit";

        fs::create_dir_all(&root).unwrap();
        git_ok(&root, &["init", "-b", "main", "upstream"]);
        git_ok(&upstream, &["config", "user.email", "t@example.com"]);
        git_ok(&upstream, &["config", "user.name", "t"]);
        fs::create_dir_all(upstream.join(skill_subdir)).unwrap();
        fs::create_dir_all(upstream.join("plugins/vision/mcp")).unwrap();
        fs::write(upstream.join(skill_subdir).join("SKILL.md"), "---\nname: a\n---\n").unwrap();
        fs::write(upstream.join("plugins/vision/mcp/vision-mcp.ts"), "export const x = 1;\n").unwrap();
        git_ok(&upstream, &["add", "."]);
        git_ok(&upstream, &["commit", "-m", "initial"]);

        git_ok(&root, &["clone", "upstream", "clone"]);
        git_ok(&clone, &["config", "user.email", "t@example.com"]);
        git_ok(&clone, &["config", "user.name", "t"]);

        // 上游新增无关插件（本技能目录不变），本地落后一个提交
        fs::create_dir_all(upstream.join("plugins/aws-i18n-tools")).unwrap();
        fs::write(upstream.join("plugins/aws-i18n-tools/SKILL.md"), "---\nname: b\n---\n").unwrap();
        git_ok(&upstream, &["add", "."]);
        git_ok(&upstream, &["commit", "-m", "aws-i18n-tools"]);

        // 本地：开启 rebase 配置 + 本技能子树之外的脏文件
        git_ok(&clone, &["config", "pull.rebase", "true"]);
        fs::write(clone.join("plugins/vision/mcp/vision-mcp.ts"), "export const x = 2;\n").unwrap();
        assert!(git_dirty_paths(&clone.join(skill_subdir)).unwrap().is_empty());

        git_pull_ff_only(&clone.join(skill_subdir)).unwrap();

        assert!(clone.join("plugins/aws-i18n-tools/SKILL.md").exists());
        assert_eq!(
            run_git(&clone, ["rev-parse", "HEAD"]),
            run_git(&upstream, ["rev-parse", "HEAD"])
        );
        // 脏文件保留原样，pull 不动工作区未提交修改
        assert_eq!(
            fs::read_to_string(clone.join("plugins/vision/mcp/vision-mcp.ts")).unwrap(),
            "export const x = 2;\n"
        );

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn write_and_read_sidecar_origin() {
        let dir = temp_dir("origin_sidecar");
        let skill_dir = dir.join("skill");
        fs::create_dir_all(&skill_dir).unwrap();

        let mut origin = build_install_origin(Path::new("F:/skill-source"));
        origin.method = SOURCE_METHOD_GIT.to_string();
        write_skill_origin_sidecar(&skill_dir, &origin).unwrap();

        let loaded = read_skill_origin(&skill_dir).unwrap();
        assert_eq!(loaded.method, SOURCE_METHOD_GIT);
        assert_eq!(loaded.source_path.as_deref(), Some("F:/skill-source"));

        let _ = fs::remove_dir_all(&dir);
    }
}
