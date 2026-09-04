import type {
  ProjectAction,
  ProjectState,
  ProjectStatus,
  ProjectTarget,
  Skill,
  SkillSource,
} from "../types";

// v0.4 项目级六态计算（docs/v0.4 设计 §5.2）。
// 本文件全部为纯函数、不依赖任何 store：目标列表（ProjectTarget[]）由调用方传入，
// 与 useSkillAgentStatus.getAgentStatuses 的纯函数风格对齐，便于单测复用。

/** 路径归一：Windows 来源可能出现 `\`，统一转正斜杠（仅换分隔符，不改大小写） */
export function normalizeProjectPath(p: string): string {
  return p.replace(/\\/g, "/");
}

/** 归一 + 去尾部斜杠（比较用内部函数） */
function norm(p: string): string {
  return normalizeProjectPath(p).replace(/\/+$/, "");
}

/**
 * 比较用键：统一转小写。
 * macOS 路径区分大小写、Windows 不区分——这里按「不区分」比较是跨平台折中：
 * Windows 上 `F:\Workspace` 与 `f:/workspace` 必须判等；macOS 上误判只发生在
 * 同机存在大小写不同的同路径（极少见），两害相权取其轻。
 */
function key(p: string): string {
  return norm(p).toLocaleLowerCase();
}

/** child 是否与 parent 相同或位于 parent 之下（按路径段判断，不误伤前缀同名） */
function isWithin(child: string, parent: string): boolean {
  const c = key(child);
  const p = key(parent);
  return c === p || c.startsWith(p + "/");
}

/** 取父目录段（已归一小写；无父段时返回空串） */
function parentKey(pathKey: string): string {
  const i = pathKey.lastIndexOf("/");
  return i <= 0 ? "" : pathKey.slice(0, i);
}

/** 库来源（vibe-lib） */
export function librarySourceFor(skill: Skill): SkillSource | undefined {
  return skill.sources.find((s) => s.from === "vibe-lib");
}

/**
 * 找 skill 位于指定项目目标下的来源。
 * 主判定：source_kind === 'project' 且来源 path 位于 target.path 之下
 * （项目来源 path 为绝对路径，形如 `${target.path}/{skill文件夹}`，即父目录段匹配）。
 * 兼容判定：from === `project:${target.root}`（root 是配置原样字符串、不含 subdir）
 * 且 path 的父目录段恰为 target.path——应对 path 归一后不在其下的边角情况。
 */
export function projectSourceFor(
  skill: Skill,
  target: ProjectTarget
): SkillSource | undefined {
  const dir = key(target.path);
  return skill.sources.find((s) => {
    if (s.source_kind !== "project") return false;
    if (isWithin(s.path, target.path)) return true;
    const p = key(s.path);
    return s.from === `project:${target.root}` && parentKey(p) === dir;
  });
}

/** 悬空链接：项目位置是 symlink 且后端扫描时 content_hash 为空（目标不存在） */
function isBrokenLink(source: SkillSource): boolean {
  return source.is_symlink && source.content_hash === "";
}

/**
 * 链接是否指向库：symlink_target 非空（非空即认为目标存在）且与
 * 库来源 path 或 skill.path 归一相等（`\`/`/` 统一 + 大小写不敏感，见 key()）。
 */
function linkPointsToLibrary(
  projectSource: SkillSource,
  librarySource: SkillSource | undefined,
  skill: Skill
): boolean {
  const t = projectSource.symlink_target;
  if (!t) return false;
  const tk = key(t);
  if (librarySource && tk === key(librarySource.path)) return true;
  return !!skill.path && tk === key(skill.path);
}

/** 内容一致：两侧 content_hash 都非空且相等（任一为空视为不一致，保守报漂移） */
function hashesMatch(a: SkillSource, b: SkillSource): boolean {
  return a.content_hash !== "" && b.content_hash !== "" && a.content_hash === b.content_hash;
}

/** 各状态的可用动作（顺序即 UI 按钮优先级，与 §5.2 表一致） */
const STATE_ACTIONS: Record<ProjectState, ProjectAction[]> = {
  unknown: [],
  "not-deployed": ["deploy"],
  match: ["remove-copy"],
  drifted: ["update-copy", "overwrite-library", "remove-copy"],
  "project-only": ["import", "remove-copy"],
  linked: ["detach", "remove-copy"],
  "broken-link": ["remove-copy"],
};

const STATE_LABEL_KEYS: Record<ProjectState, string> = {
  // unknown 正常不外露（projectStatusFor 返回 null）；兜底借用历史页「未知操作」文案
  unknown: "history.action_unknown",
  "not-deployed": "projects.stateNotDeployed",
  match: "projects.stateMatch",
  drifted: "projects.stateDrifted",
  "project-only": "projects.stateProjectOnly",
  linked: "projects.stateLinked",
  "broken-link": "projects.stateBrokenLink",
};

const STATE_TOOLTIP_KEYS: Record<ProjectState, string> = {
  unknown: "projects.sectionHint",
  "not-deployed": "projects.stateTooltipNotDeployed",
  match: "projects.stateTooltipMatch",
  drifted: "projects.stateTooltipDrifted",
  "project-only": "projects.stateTooltipProjectOnly",
  linked: "projects.stateTooltipLinked",
  "broken-link": "projects.stateTooltipBrokenLink",
};

const ACTION_LABEL_KEYS: Record<ProjectAction, string> = {
  deploy: "projects.actionDeploy",
  "update-copy": "projects.actionUpdateCopy",
  import: "projects.actionImport",
  "overwrite-library": "projects.actionOverwriteLibrary",
  detach: "projects.actionDetach",
  "remove-copy": "projects.actionRemoveCopy",
};

/** 状态 → 可用动作列表（副本，调用方改动不污染表） */
export function actionsFor(state: ProjectState): ProjectAction[] {
  return [...(STATE_ACTIONS[state] ?? [])];
}

/** 状态标签的 i18n key（交给 t() 渲染） */
export function stateLabelKey(state: ProjectState): string {
  return STATE_LABEL_KEYS[state];
}

/** 状态 tooltip 的 i18n key */
export function stateTooltipKey(state: ProjectState): string {
  return STATE_TOOLTIP_KEYS[state];
}

/** 动作按钮的 i18n key */
export function actionLabelKey(action: ProjectAction): string {
  return ACTION_LABEL_KEYS[action];
}

/**
 * 计算 (skill, target) 的六态。
 * 返回 null 的情形：
 *  - 库与项目该位置都无来源（'unknown'，调用方过滤不渲染）；
 *  - 目录不存在且项目侧无内容（如 not-deployed 的缺失目录——分发对话框另行列出，
 *    技能详情的状态行不渲染，避免每个候选子目录都冒出一行噪音）。
 * 「symlink 指向库外他处」不进 linked，按普通副本走哈希比对（match/drifted）。
 */
export function projectStatusFor(
  skill: Skill,
  target: ProjectTarget
): ProjectStatus | null {
  const library = librarySourceFor(skill);
  const project = projectSourceFor(skill, target);

  let state: ProjectState;
  if (!library && !project) {
    state = "unknown";
  } else if (library && !project) {
    state = "not-deployed";
  } else if (!library && project) {
    state = "project-only";
  } else if (project) {
    // 两边都有：先看链接形态，再比内容
    if (project.is_symlink) {
      if (isBrokenLink(project)) {
        state = "broken-link";
      } else if (library && linkPointsToLibrary(project, library, skill)) {
        state = "linked";
      } else {
        state = library && hashesMatch(project, library) ? "match" : "drifted";
      }
    } else {
      state = library && hashesMatch(project, library) ? "match" : "drifted";
    }
  } else {
    state = "unknown";
  }

  if (state === "unknown") return null;
  if (!target.exists && !project) return null;

  return {
    target,
    state,
    actions: actionsFor(state),
    source: project ?? null,
    labelKey: stateLabelKey(state),
    tooltipKey: stateTooltipKey(state),
  };
}

/**
 * skill 对一组项目目标的状态列表：
 * 过滤 unknown 与「不存在且无内容」的目标（见 projectStatusFor）。
 */
export function getProjectStatuses(
  skill: Skill,
  targets: ProjectTarget[]
): ProjectStatus[] {
  const statuses: ProjectStatus[] = [];
  for (const target of targets) {
    const status = projectStatusFor(skill, target);
    if (status) statuses.push(status);
  }
  return statuses;
}

/** 库里没有、但任一项目位置有来源（「仅项目」技能的粗筛，用于筛选面板/徽标） */
export function isProjectOnly(skill: Skill): boolean {
  if (librarySourceFor(skill)) return false;
  return skill.sources.some((s) => s.source_kind === "project");
}

/**
 * skill 的项目来源列表；传 root（配置原样字符串）时只保留该 root 下的来源。
 * root 匹配双通道：from === `project:{root}` 或 path 位于 root 之下（root 可能含 ~，
 * 此时以 from 精确匹配为主、path 前缀匹配兜底）。
 */
export function pathsOfProject(skill: Skill, root?: string): SkillSource[] {
  const projectSources = skill.sources.filter((s) => s.source_kind === "project");
  if (root === undefined) return projectSources;
  return projectSources.filter(
    (s) => s.from === `project:${root}` || isWithin(s.path, root)
  );
}
