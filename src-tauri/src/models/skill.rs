use serde::{Deserialize, Serialize};

use crate::models::origin::SkillOrigin;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillUpdateCheck {
    pub skill_id: String,
    pub method: String,
    pub available: bool,
    pub current_commit: Option<String>,
    pub remote_commit: Option<String>,
    pub checked_at: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    /// 文件夹名，作为唯一标识
    pub id: String,
    /// SKILL.md frontmatter 中的 name（可能为空）
    pub name: String,
    /// SKILL.md frontmatter 中的 description
    pub description: String,
    /// ~/.vibe-skills/{id} 绝对路径
    pub path: String,
    /// 已关联的 agent id 列表
    pub linked_agents: Vec<String>,
    /// skill 来源：vibe-lib（中心库）或各 agent id
    pub sources: Vec<SkillSource>,
    /// license
    pub license: Option<String>,
    /// compatibility
    pub compatibility: Option<String>,
    /// metadata key-value pairs
    pub metadata: Option<std::collections::HashMap<String, String>>,
    /// 是否包含 scripts/ 目录
    pub has_scripts: bool,
    /// 是否包含 references/ 目录
    pub has_references: bool,
    /// 是否包含 assets/ 目录
    pub has_assets: bool,
    /// 最后修改时间
    pub modified_at: String,
    /// 是否存在同名冲突（多个 source 的 content_hash 不同）
    pub has_conflict: bool,
    /// 是否存在断链（symlink 目标不存在）
    pub has_dangling: bool,
    /// 是否为重复条目（同文件夹名但 SKILL.md name 不同）
    pub is_duplicate: bool,
    /// 是否缺少 name 字段（frontmatter 中没有 name 或 name 为空）
    pub missing_name: bool,
    /// 是否来自 plugin（仅用于展示，不参与冲突检测）
    #[serde(default)]
    pub from_plugin: bool,
    /// plugin 来源名称（如 claude-plugin:ruflo 中的 ruflo）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_source: Option<String>,
    /// plugin 启用状态（仅对 plugin skills 有效）
    /// Some(true) = 已启用, Some(false) = 已禁用, None = 未配置（默认启用）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_enabled: Option<bool>,
    /// 是否已认领到中心库（仅对 plugin skills 有效）
    #[serde(default)]
    pub adopted: bool,
    /// v0.4（评审 P1-3）：已部署到哪些项目位置（仅 plugin skills 视图填充）。
    /// 结构化 root/subdir 分离（v0.4 重构：不再是 `"root/subdir"` 拼接字符串——
    /// subdir 本身含 `/`，拼接串无法可靠反解；且分发/摘链命令参数本就是 root+subdir 两字段）。
    /// 缺这个字段，项目认领的插件技能在插件视图永远显示「未认领」。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_deployments: Vec<ProjectDeployment>,
}

/// `Skill.project_deployments` 元素：一条项目部署（root 为配置原样 normalize 字符串，
/// subdir 为启用派生集之一）。序列化字段 snake_case（root、subdir），供前端
/// 直接作为 batch_project_link_action / detach / remove 的 targets 参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDeployment {
    pub root: String,
    pub subdir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSource {
    /// 来源标识：vibe-lib 或 agent id（如 claude-code）
    pub from: String,
    /// 来源类型：library / agent / project / external
    #[serde(default = "default_source_kind")]
    pub source_kind: String,
    /// 该来源下的绝对路径
    pub path: String,
    /// 该来源下 SKILL.md 中的 name
    pub name: String,
    /// 该来源下 SKILL.md 中的 description
    pub description: String,
    /// 是否为 symlink 或 junction
    pub is_symlink: bool,
    /// symlink 目标路径（如有）
    pub symlink_target: Option<String>,
    /// SKILL.md 内容的 SHA-256 hex hash
    pub content_hash: String,
    /// 该来源目录最后修改时间
    #[serde(default)]
    pub modified_at: String,
    /// 该来源的安装/导入来源记录
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<SkillOrigin>,
    /// 来源可信度：explicit / inferred / unknown
    #[serde(default = "default_trust_level")]
    pub trust_level: String,
    /// 更新状态：auto_update / best_effort / unknown
    #[serde(default = "default_update_status")]
    pub update_status: String,
    /// 插件厂商（claude / codex）——仅 marketplace 来源有值
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_vendor: Option<String>,
    /// 插件所在市场名（如 ruflo / openai-bundled）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_marketplace: Option<String>,
    /// 插件名（如 ruflo-core / browser），区别于市场名
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_name: Option<String>,
    /// 插件缓存版本目录名（如 0.2.1 / latest）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_version: Option<String>,
}

fn default_source_kind() -> String {
    "agent".to_string()
}

fn default_trust_level() -> String {
    "unknown".to_string()
}

fn default_update_status() -> String {
    "unknown".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ConflictType {
    /// 同名但 SKILL.md 内容不同
    SameNameDiffContent,
    /// symlink 指向已删除路径
    DanglingLink,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillIssue {
    pub skill_id: String,
    pub issue_type: ConflictType,
    pub description: String,
}
