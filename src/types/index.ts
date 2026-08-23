export interface SkillSource {
  from: string;
  source_kind?: "library" | "agent" | "project" | "external" | "marketplace";
  path: string;
  name: string;
  description: string;
  is_symlink: boolean;
  symlink_target?: string;
  content_hash: string;
  modified_at?: string;
  origin?: SkillOrigin;
  trust_level?: "explicit" | "inferred" | "unknown" | string;
  update_status?: "auto_update" | "best_effort" | "unknown" | string;
  /** 插件厂商（claude / codex）——仅 marketplace 来源有值 */
  plugin_vendor?: string;
  /** 插件所在市场名（如 ruflo / openai-bundled） */
  plugin_marketplace?: string;
  /** 插件名（如 ruflo-core / browser），区别于市场名 */
  plugin_name?: string;
  /** 插件缓存版本目录名（如 0.2.1 / latest） */
  plugin_version?: string;
}

export interface SkillOrigin {
  method: string;
  provider?: string;
  url?: string;
  commit?: string;
  branch?: string;
  installed_at: string;
  installed_by?: string;
  trust_level?: string;
  source_path?: string;
  command?: string;
  update_command?: string;
  last_checked_at?: string;
}

export interface SkillUpdateCheck {
  skill_id: string;
  method: string;
  available: boolean;
  current_commit?: string;
  remote_commit?: string;
  checked_at: string;
  error?: string;
}

export interface Skill {
  id: string;
  name: string;
  description: string;
  path: string;
  linked_agents: string[];
  sources: SkillSource[];
  license?: string;
  compatibility?: string;
  metadata?: Record<string, string>;
  has_scripts: boolean;
  has_references: boolean;
  has_assets: boolean;
  modified_at: string;
  has_conflict: boolean;
  has_dangling: boolean;
  is_duplicate: boolean;
  missing_name: boolean;
  from_plugin: boolean;
  plugin_source?: string;
  /** Plugin 启用状态：true=已启用, false=已禁用, undefined=未配置（默认启用） */
  plugin_enabled?: boolean;
  /** 是否已认领到中心库（仅对 plugin skills 有效） */
  adopted?: boolean;
}

export interface Agent {
  id: string;
  name: string;
  skills_dir: string;
  kind?: "agent" | "common" | "project" | "external";
  detect_dir?: string;
  additional_scan_dirs?: string[];
  tool_detected?: boolean;
  detected: boolean;
  enabled: boolean;
  auto_detected: boolean;
  linked_skills: string[];
}

export interface HistoryEntry {
  id: string;
  timestamp: string;
  action: string;
  skill_id: string;
  agent_id?: string;
  mode?: string;
  undone: boolean;
}

export interface AppConfig {
  version: number;
  sync_mode_default: string;
  agents: AgentConfig[];
  project_roots: string[];
  ui: {
    theme: string;
    locale: string;
    close_behavior: "ask" | "minimize_to_tray" | "close";
    auto_check_updates?: boolean;
  };
  history: {
    max_entries: number;
    snapshot_max_size_mb: number;
  };
}

export interface AgentConfig {
  id: string;
  name: string;
  skills_dir: string;
  kind?: "agent" | "common" | "project" | "external";
  detect_dir?: string;
  additional_scan_dirs?: string[];
  enabled: boolean;
  auto_detected: boolean;
}

export interface ProjectRootSuggestion {
  path: string;
  is_current: boolean;
  matched_dirs: string[];
}

export type SmartViewId =
  | "all"
  | "attention"
  | "linked"
  | "unlinked"
  | "plugins";

export type ViewId = SmartViewId | "history" | "settings";

export type ConflictType = "SameNameDiffContent" | "DanglingLink";

export interface SkillIssue {
  skill_id: string;
  issue_type: ConflictType;
  description: string;
}
