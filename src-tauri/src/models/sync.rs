use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncResult {
    pub synced_count: usize,
    pub errors: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// v0.4：操作报告——项目分发/更新等「非链接创建」动作的返回值。
/// copy 模式没有 `format_link_report` 的 symlink/junction 语义，幂等必须显式反馈。
#[derive(Debug, Clone, Serialize)]
pub struct OpReport {
    /// "copy" | "symlink" | "idempotent" …
    pub mode: String,
    pub warning: Option<String>,
    pub idempotent: bool,
}

/// 作用域：用户级 agent 目录 vs 项目根技能子目录。
/// 两域的文件系统语义不同（agent=symlink 单源；项目=copy-first + git 友好）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    User,
    Project,
}

/// sync.rs 各 impl 函数的目标载体（原 `&Agent` 角色）。
/// 项目目标不进 agents 体系、不进配置、不出现在 list_agents——仅在命令内部
/// 以本结构表达「技能目录在哪」。
#[derive(Debug, Clone)]
pub struct LinkTarget {
    /// agent.skills_dir 或 root.join(subdir)
    pub skills_dir: PathBuf,
    /// agent id 或 "project:{root}/{subdir}"（仅日志/展示用途，不参与路径拼接）
    pub id: String,
    pub scope: Scope,
    /// 项目目标：配置原样 root 字符串（历史记录 target_root 字段直接取用）
    pub project_root: Option<String>,
    /// 项目目标：沙箱校验集之一（启用派生 ∪ 全部 agent 声明 ∪ 通用 ∪ 遗留；历史记录 target_subdir 字段）
    pub project_subdir: Option<String>,
}

impl LinkTarget {
    pub fn from_agent(agent: &crate::models::agent::Agent) -> Self {
        Self {
            skills_dir: PathBuf::from(&agent.skills_dir),
            id: agent.id.clone(),
            scope: Scope::User,
            project_root: None,
            project_subdir: None,
        }
    }

    pub fn is_project(&self) -> bool {
        self.scope == Scope::Project
    }
}

/// 跨 IPC 边界传递的同步目标（前端 InstallDialog / adopt_plugin_skill 用）。
/// 内部 tagged：`{"kind":"project","root":"...","subdir":"..."}`。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SyncTarget {
    /// 用户作用域（现状语义：agent_id → agent.skills_dir）
    Agent { agent_id: String },
    /// 项目作用域（v0.4 新增）：root ∈ config.project_roots、subdir ∈ 沙箱校验集（宽进，兼容遗留）
    Project { root: String, subdir: String },
}

/// `batch_project_link_action` 的 targets 元素：前端必须显式产生
/// （评审 P0-1：禁止「目标不存在即 deploy」的笛卡尔积自动展开）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectTargetRef {
    pub root: String,
    pub subdir: String,
}

/// `list_project_targets` 的行载体：由 config.project_roots × 启用派生集
/// （enabled agent 的 project_subdir ∪ 通用 "skills"）只读派生，
/// 不进配置、不进 agents 列表。
#[derive(Debug, Clone, Serialize)]
pub struct ProjectTarget {
    /// 与 config.project_roots 同源（normalize 后字符串，可能含 `~`）
    pub root: String,
    /// 启用派生集之一
    pub subdir: String,
    /// 展开后的绝对路径
    pub path: String,
    pub exists: bool,
    /// 直接子目录中含 SKILL.md 的技能数量
    pub skill_count: usize,
}
