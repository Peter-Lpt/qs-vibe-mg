//! 测试专用（`#[cfg(test)]`）：vibe 目录 + 项目根沙箱。
//!
//! M1 单测需要 config/trash/历史根注入点（评审遗漏-6：现有测试锚定真实
//! ~/.vibe-skills）。所有使用本沙箱的测试通过 `env_lock()` 串行——环境变量是
//! 进程级全局，两个沙箱并发会互相踩踏。

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::utils::path::VIBE_DIR_ENV;

fn lock_cell() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

/// 环境变量互斥锁（沙箱测试必须持有到用例结束——Sandbox 内部已持有）
pub fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    lock_cell()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 一次性的 vibe 目录沙箱：临时目录 + 指定 project_roots 的 `.vibe-config.json`，
/// 并设置 `QS_VIBE_SKILLS_DIR` 让全部 config/history/trash/hash-cache 随迁。
pub struct Sandbox {
    _lock: std::sync::MutexGuard<'static, ()>,
    pub vibe_dir: PathBuf,
    pub project_roots: Vec<PathBuf>,
    prev_env: Option<OsString>,
}

impl Sandbox {
    pub fn new(project_roots: &[&Path]) -> Self {
        let lock = env_lock();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let vibe_dir = std::env::temp_dir().join(format!(
            "qs-vibe-sandbox-{}-{}",
            std::process::id(),
            stamp
        ));
        std::fs::create_dir_all(&vibe_dir).unwrap();

        let roots_json: Vec<String> = project_roots
            .iter()
            .map(|root| root.to_string_lossy().replace('\\', "/"))
            .collect();
        for root in project_roots {
            std::fs::create_dir_all(root).unwrap();
        }
        let config = serde_json::json!({
            "version": 1,
            "project_roots": roots_json,
        });
        std::fs::write(
            vibe_dir.join(".vibe-config.json"),
            serde_json::to_string_pretty(&config).unwrap(),
        )
        .unwrap();

        let prev_env = std::env::var_os(VIBE_DIR_ENV);
        std::env::set_var(VIBE_DIR_ENV, &vibe_dir);

        Self {
            _lock: lock,
            vibe_dir,
            project_roots: project_roots.iter().map(|p| p.to_path_buf()).collect(),
            prev_env,
        }
    }

    /// 第一个项目根下某技能子目录（如 ".claude/skills"）
    pub fn project_skill_dir(&self, subdir: &str) -> PathBuf {
        self.project_roots[0].join(subdir)
    }

    pub fn vibe_skill(&self, skill_id: &str) -> PathBuf {
        self.vibe_dir.join(skill_id)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        match &self.prev_env {
            Some(value) => std::env::set_var(VIBE_DIR_ENV, value),
            None => std::env::remove_var(VIBE_DIR_ENV),
        }
        let _ = std::fs::remove_dir_all(&self.vibe_dir);
        for root in &self.project_roots {
            let _ = std::fs::remove_dir_all(root);
        }
        // 沙箱目录变了，agent 缓存立即失效，避免下个测试命中陈旧目录数据
        crate::utils::config::invalidate_agents_cache();
    }
}

/// 创建一个含 SKILL.md 的技能目录（内容为可配置的正文，便于制造哈希差异）
pub fn make_skill(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(
        path.join("SKILL.md"),
        format!("---\nname: {}\ndescription: {}\n---\n", name, body),
    )
    .unwrap();
    path
}
