use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    /// ISO 8601 格式时间戳
    pub timestamp: String,
    pub action: HistoryAction,
    pub skill_id: String,
    /// 受影响 skill 列表（批量/同步操作使用）；单条操作为空，回退到 `skill_id`
    #[serde(default)]
    pub skill_ids: Vec<String>,
    /// agent 专用。v0.4：项目目标**不**编码进本字段（root 含 `/` 与 Windows 盘符冒号，
    /// 编码反解脆弱）——改由下方结构化字段承载。
    pub agent_id: Option<String>,
    /// 精确操作路径。嵌套 skill 或断链清理时用于撤销/重做定位原链接位置。
    /// 绝对路径合法（前端传 source.path）——回放侧经目标沙箱校验后放行（评审 P1-3）。
    #[serde(default)]
    pub source_path: Option<String>,
    /// "symlink" | "junction" | "copy"
    pub mode: Option<String>,
    /// v0.4：项目目标根（normalize 后字符串，可能含 `~`）。仅项目作用域条目携带。
    #[serde(default)]
    pub target_root: Option<String>,
    /// v0.4：项目目标技能子目录（沙箱校验集之一；历史条目可能携带遗留值如 `.github/skills`）。
    #[serde(default)]
    pub target_subdir: Option<String>,
    pub undone: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HistoryAction {
    Link,
    Unlink,
    DetachKeepLocalCopy,
    Install,
    Delete,
    BatchLink,
    BatchUnlink,
    /// 删除 agent 本地真实副本（快照位于 .trash/agent-copies/{agent_id}/{skill_id}-*）
    RemoveAgentCopy,
    /// 删除项目作用域来源（快照位于 .trash/project-sources/{skill_id}-*）
    DeleteProjectSource,
    /// 更新库内技能内容（undo 恢复更新前快照，redo 不支持）；
    /// source_path 记录更新前快照目录
    Update,
    /// v0.4 动作1/6/7：库/插件/安装来源 → 项目落位（copy 或 symlink）。
    /// source_path 语义**封口**：快照/来源展示路径，不是还原目的地；
    /// 撤销目的地由 target_root/target_subdir + skill_id 推导。
    /// undo = 项目副本先快照进 .trash/project-deploys/ 再移除（链接则仅摘）；redo 不支持。
    InstallToProject,
    /// v0.4 动作2：更新项目副本（覆盖前旧副本已快照）。
    /// source_path = 快照位置；undo = restore_snapshot 到 target_*；redo 不支持。
    UpdateProjectCopy,
    /// v0.4 动作4：并入并转链（单一变体自带完整 undo，评审 P1-1）。
    /// undo = 删库副本 + 从 source_path 快照恢复项目副本 + 摘链；redo 不支持。
    ImportProjectLinked,
    /// 兼容容错（评审 P2-7）：旧版本应用读到新版本动作名时不再整体解析失败，
    /// 落为 Unknown；undo/redo 遇 Unknown 报友好错误。
    Unknown,
}

/// 手写 Deserialize（等价于 derive + `#[serde(other)]` 容错）：
/// 本枚举以「变体名字符串」形式序列化（externally tagged unit variants），
/// serde derive 对未知字符串直接报错——那会让旧版本应用加载新历史文件整体挂掉。
/// 未知值统一映射到 `HistoryAction::Unknown`。
impl<'de> Deserialize<'de> for HistoryAction {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct ActionVisitor;

        impl serde::de::Visitor<'_> for ActionVisitor {
            type Value = HistoryAction;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a history action name")
            }

            fn visit_str<E>(self, value: &str) -> Result<HistoryAction, E>
            where
                E: serde::de::Error,
            {
                Ok(match value {
                    "link" => HistoryAction::Link,
                    "unlink" => HistoryAction::Unlink,
                    "detach_keep_local_copy" => HistoryAction::DetachKeepLocalCopy,
                    "install" => HistoryAction::Install,
                    "delete" => HistoryAction::Delete,
                    "batch_link" => HistoryAction::BatchLink,
                    "batch_unlink" => HistoryAction::BatchUnlink,
                    "remove_agent_copy" => HistoryAction::RemoveAgentCopy,
                    "delete_project_source" => HistoryAction::DeleteProjectSource,
                    "update" => HistoryAction::Update,
                    "install_to_project" => HistoryAction::InstallToProject,
                    "update_project_copy" => HistoryAction::UpdateProjectCopy,
                    "import_project_linked" => HistoryAction::ImportProjectLinked,
                    _ => HistoryAction::Unknown,
                })
            }
        }

        deserializer.deserialize_string(ActionVisitor)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryStore {
    pub version: u32,
    pub entries: Vec<HistoryEntry>,
}

impl Default for HistoryStore {
    fn default() -> Self {
        Self {
            version: 1,
            entries: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_action_string_deserializes_to_unknown() {
        // 旧版本应用读新历史文件不能整体挂掉（评审 P2-7）
        let json = r#"{"id":"x","timestamp":"t","action":"brand_new_action","skill_id":"s","agent_id":null,"mode":null,"undone":false}"#;
        let entry: HistoryEntry = serde_json::from_str(json).unwrap();
        assert_eq!(entry.action, HistoryAction::Unknown);
        // 结构化字段缺失时 serde(default) 兜底
        assert_eq!(entry.target_root, None);
        assert_eq!(entry.target_subdir, None);
    }

    #[test]
    fn project_fields_roundtrip() {
        let entry = HistoryEntry {
            id: "x".into(),
            timestamp: "t".into(),
            action: HistoryAction::InstallToProject,
            skill_id: "s".into(),
            skill_ids: vec![],
            agent_id: None,
            source_path: None,
            mode: Some("copy".into()),
            target_root: Some("/tmp/proj".into()),
            target_subdir: Some(".claude/skills".into()),
            undone: false,
        };
        let json = serde_json::to_string(&entry).unwrap();
        let back: HistoryEntry = serde_json::from_str(&json).unwrap();
        assert_eq!(back.action, HistoryAction::InstallToProject);
        assert_eq!(back.target_root.as_deref(), Some("/tmp/proj"));
        assert_eq!(back.target_subdir.as_deref(), Some(".claude/skills"));
    }

    #[test]
    fn legacy_entries_still_parse() {
        let json = r#"{"id":"x","timestamp":"t","action":"detach_keep_local_copy","skill_id":"s","agent_id":"claude-code","source_path":"/home/u/.claude/skills/s","mode":"copy","undone":true}"#;
        let entry: HistoryEntry = serde_json::from_str(json).unwrap();
        assert_eq!(entry.action, HistoryAction::DetachKeepLocalCopy);
        assert_eq!(entry.source_path.as_deref(), Some("/home/u/.claude/skills/s"));
    }
}
