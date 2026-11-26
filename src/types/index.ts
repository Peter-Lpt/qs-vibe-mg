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

/** 市场克隆（官方 CLI 维护的 git 副本）同步结果，一个市场 × 一个厂商一条 */
export interface PluginMarketplaceSync {
  marketplace: string;
  vendor: string;
  path?: string;
  updated: boolean;
  /**
   * 同步结果状态（新后端提供）。
   * 老后端无该字段时前端按 `status ?? (updated ? "updated" : "up_to_date")` 兜底；
   * 只有 "failed" 算失败，"skipped"（本地来源市场 / 无克隆）与 "up_to_date" 都不算。
   */
  status?: "updated" | "up_to_date" | "skipped" | "failed";
  before_commit?: string;
  after_commit?: string;
  message: string;
}

/** 市场一键更新：单个步骤（拉取克隆 / 官方 CLI 升级插件等）的执行结果 */
export interface MarketplaceUpgradeStep {
  /** 厂商（claude / codex） */
  vendor: string;
  /** 动作对象（插件名或市场名） */
  target: string;
  ok: boolean;
  message: string;
}

/** 市场一键更新报告（`upgrade_marketplace_plugins` 返回） */
export interface MarketplaceUpgradeReport {
  marketplace: string;
  steps: MarketplaceUpgradeStep[];
  /** 成功升级的插件，形如 `plugin@marketplace` */
  upgraded_plugins: string[];
  /** 未找到官方 CLI 的厂商（如 ["claude"] / ["codex"]），后端会回退到市场克隆 */
  cli_missing: string[];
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
  /** v0.4：已分发到的项目位置清单（结构化元素，见 ProjectDeployment；root 为配置原样字符串，可能含 ~） */
  project_deployments?: ProjectDeployment[];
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
  /** v0.4：项目类动作涉及的项目根（配置原样字符串，可能含 ~）；非项目动作为 null/缺省 */
  target_root?: string | null;
  /** v0.4：项目类动作涉及的技能子目录（如 .claude/skills）；非项目动作为 null/缺省 */
  target_subdir?: string | null;
}

export interface AppConfig {
  version: number;
  agents: AgentConfig[];
  project_roots: string[];
  /** v0.4：库→项目分发的默认方式（"copy" | "symlink"，默认 copy） */
  project_deploy_mode_default?: string;
  /** v0.4：各项目根的默认技能子目录（key 为 root 配置原样字符串 → value 为 subdir） */
  project_subdir_defaults?: Record<string, string>;
  ui: {
    theme: string;
    locale: string;
    close_behavior: "ask" | "minimize_to_tray" | "close";
    auto_check_updates?: boolean;
  };
  history: {
    max_entries: number;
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

// ==================== v0.4 项目级 Skill 管理 ====================

/**
 * 项目部署目标：某个项目根下的一个技能子目录位置。
 * 后端 `list_project_targets` 返回该结构。
 * v0.4 重构：候选子目录不再是固定枚举清单——由「启用的 agent」派生 + 通用裸 `skills`
 * （`.github/skills` 已不再是目标/扫描项）；前端动态候选一律取自本结构的 `subdir`。
 */
export interface ProjectTarget {
  /** 配置中的项目根，原样字符串（可能含 `~`，未展开） */
  root: string;
  /** 技能子目录（派生动态值，如 '.claude/skills' / 'skills'；无前端硬编码白名单） */
  subdir: string;
  /** 解析后的绝对路径（root + subdir） */
  path: string;
  /** 该目录当前是否真实存在于磁盘上 */
  exists: boolean;
  /** 该目录下已扫描到的技能数量（exists=false 时为 0） */
  skill_count: number;
}

/**
 * 项目部署事实（输出）：`Skill.project_deployments` 的元素。
 * v0.4 重构：原为字符串 `${root}/${subdir}`——root 含 `/`（几乎所有绝对路径）时
 * 只能靠「已知 subdir 白名单后缀」反解，前后端各维护一份镜像清单；
 * 改结构化后不再依赖任何后缀解析，root/subdir 边界由后端直接给出。
 */
export interface ProjectDeployment {
  /** 配置原样项目根（normalize 后，可能含 `~`） */
  root: string;
  /** 技能子目录（后端派生候选，如 ".claude/skills" / "skills"） */
  subdir: string;
}

/**
 * 描述一个目标项目位置的入参（sync/adopt/detach/batch 命令的参数体）。
 * root 为配置原样字符串（与 ProjectTarget.root 一致，可能含 `~`）。
 * 与 ProjectDeployment 形状相同但语义不同：本接口是「动作输入」（用户/调用方选定的目标），
 * ProjectDeployment 是「部署事实输出」（后端扫描得出），故保留两者不合并。
 */
export interface ProjectDeploymentTarget {
  root: string;
  subdir: string;
}

/**
 * 单个项目操作的执行报告（`sync_library_to_project` 返回）。
 */
export interface OpReport {
  /** 实际使用的方式："copy" | "symlink"（Windows 上 symlink 可能以 junction 实现，仍报 "symlink"） */
  mode: string;
  /** 非致命提示文案（如 symlink 权限不足回退 copy）；无则 null */
  warning: string | null;
  /** 是否为幂等命中（内容已一致、未做实际写入） */
  idempotent: boolean;
}

/**
 * 安装/认领的目标位置联合（v0.4 仅使用 project 分支；agent 分支为既有能力预留）。
 * 后端 `SyncTarget` 序列化为 `{ kind, root, subdir }`（project）或 `{ kind, agent_id }`（agent）。
 */
export type SyncTarget =
  | { kind: "project"; root: string; subdir: string }
  | { kind: "agent"; agent_id: string };

/**
 * 六态模型的状态枚举。
 * `unknown` 表示库与该项目位置都没有该技能来源，调用方应过滤掉不渲染。
 */
export type ProjectState =
  | "unknown"
  | "not-deployed"
  | "match"
  | "drifted"
  | "project-only"
  | "linked"
  | "broken-link";

/**
 * (skill, target) 组合算出的状态项。
 * `labelKey` / `tooltipKey` 为可直接交给 `t()` 的 i18n key（见 useSkillProjectStatus）。
 */
export interface ProjectStatus {
  /** 所属项目目标 */
  target: ProjectTarget;
  /** 计算出的状态 */
  state: ProjectState;
  /** 该状态下的可用动作（顺序即 UI 展示优先级） */
  actions: ProjectAction[];
  /** 命中该目标的项目来源（not-deployed 时为 null） */
  source: SkillSource | null;
  /** 状态标签 i18n key，如 `projects.stateDrifted` */
  labelKey: string;
  /** 状态 tooltip i18n key，如 `projects.stateTooltipDrifted` */
  tooltipKey: string;
}

/** 项目位置上的可用动作 */
export type ProjectAction =
  | "deploy"
  | "update-copy"
  | "overwrite-library"
  | "import"
  | "detach"
  | "remove-copy";
