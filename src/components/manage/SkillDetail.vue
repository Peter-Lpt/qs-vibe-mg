<script setup lang="ts">
import { ref, computed, onMounted, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useSkillsStore } from "../../stores/skills";
import { useToast } from "../../composables/useToast";
import { useSkillActions } from "../../composables/useSkillActions";
import { renderMarkdown } from "../../utils/markdown";
import {
  useSkillAgentStatus,
  actionStyle,
  cellBtnLabel as registryCellBtnLabel,
  type AgentStatus,
} from "../../composables/useSkillAgentStatus";
import { buildIntents, type BatchIntent, type BatchPair } from "../../composables/useBatchActions";
import { hasUntrackedLibrarySource } from "./manageFilters";
import { useProjectsStore } from "../../stores/projects";
import { useAppStore } from "../../stores/app";
import {
  getProjectStatuses,
  actionLabelKey,
} from "../../composables/useSkillProjectStatus";
import type { Skill, Agent, SkillSource, ProjectStatus, ProjectAction } from "../../types";
import ConfirmDialog from "../common/ConfirmDialog.vue";
import AppDialog from "../common/AppDialog.vue";

const props = defineProps<{
  skill: Skill;
  agents: Agent[];
  embedded?: boolean;
}>();

const { t } = useI18n();
const skillsStore = useSkillsStore();
const projectsStore = useProjectsStore();
const appStore = useAppStore();
const toast = useToast();
const actions = useSkillActions((k, p) => t(k, p as Record<string, unknown>));

function displayPath(path: string | undefined): string {
  return (path || "").replace(/[\\/]+/g, "/");
}

function resolveRevealPath(source: SkillSource, _agent?: Agent | null): string {
  return source.path;
}

const agentsRef = computed(() => props.agents);
const skillRef = computed(() => props.skill);
const { allAgentStatuses, groupedStatuses, vibeSource } =
  useSkillAgentStatus(skillRef, agentsRef, (k, p) => t(k, p as Record<string, unknown>));

// per-skill 批量选择
const selectedAgents = ref<Set<string>>(new Set());
const showBatchMenu = ref(false);
const batchOperating = ref(false);
const pendingSkillIntent = ref<BatchIntent | null>(null);
const showIntentConfirm = ref(false);
const resolvingConflict = ref<string | null>(null);
const pendingOverwrite = ref<AgentStatus | null>(null);
const pendingPlanOverwrite = ref(false);
const selectedConflictPath = ref<string>("");
const resolvingPlan = ref(false);
const cleaningDanglingPath = ref<string | null>(null);
const pendingAgentDelete = ref<SkillSource | null>(null);
const deletingAgentPath = ref<string | null>(null);
const detachingPath = ref<string | null>(null);
const updatingSkill = ref(false);
const showMarkdownPreview = ref(false);
const markdownPreviewContent = ref("");
const markdownPreviewLoading = ref(false);
const markdownPreviewError = ref("");
const checkingUpdate = ref(false);
const updateCheck = ref<{ available: boolean; error?: string; checked_at: string } | null>(null);

interface ConflictItem {
  source: SkillSource;
  content: string;
  loading: boolean;
}
const conflictItems = ref<ConflictItem[]>([]);

// M8：竞态守卫——skill 快速切换时丢弃过期响应
let conflictRequestSeq = 0;
let updateRequestSeq = 0;

async function loadConflictSources() {
  const seq = ++conflictRequestSeq;
  if (!props.skill.has_conflict) {
    conflictItems.value = [];
    return;
  }
  conflictItems.value = props.skill.sources.map((s) => ({
    source: s,
    content: "",
    loading: true,
  }));
  selectedConflictPath.value =
    props.skill.sources.find((s) => s.from === "vibe-lib")?.path ||
    props.skill.sources[0]?.path ||
    "";
  await Promise.all(
    conflictItems.value.map(async (it) => {
      try {
        const html = renderMarkdown(await skillsStore.previewSkillAtPath(it.source.path));
        if (seq !== conflictRequestSeq) return;
        it.content = html;
      } catch {
        if (seq !== conflictRequestSeq) return;
        it.content = "";
      } finally {
        if (seq === conflictRequestSeq) it.loading = false;
      }
    })
  );
}

async function checkForUpdate(force = false) {
  const source = props.skill.sources.find((item) => item.from === "vibe-lib");
  if (!source?.origin) {
    updateCheck.value = null;
    return;
  }
  // 支持 git、npx、npm、marketplace 来源的「远程」更新检测。
  // 注意与下方 canUpdateSource 的方法集刻意不同：local-folder 无法远程检测
  // （后端对它返回无错误的 unknown），但仍可通过 update_command 执行更新。
  const method = source.origin.method;
  const supportedMethods = ["git", "npx", "npm", "marketplace"];
  if (!supportedMethods.includes(method)) {
    updateCheck.value = null;
    return;
  }
  const seq = ++updateRequestSeq;
  checkingUpdate.value = true;
  try {
    // force=true：手动点击“重新检测”时绕过 60 分钟 TTL 缓存，
    // 避免解决异常后重检仍命中旧错误结果
    const result = await skillsStore.checkSkillUpdate(props.skill.id, force);
    if (seq !== updateRequestSeq) return;
    updateCheck.value = result;
  } catch (error: unknown) {
    if (seq !== updateRequestSeq) return;
    updateCheck.value = { available: false, error: String(error), checked_at: new Date().toISOString() };
  } finally {
    if (seq === updateRequestSeq) checkingUpdate.value = false;
  }
}

onMounted(() => {
  loadConflictSources();
  checkForUpdate();
});
watch(
  () => props.skill.has_conflict,
  () => loadConflictSources()
);
// M3：refreshSkills 整体替换 skill 对象但 id 不变——只 watch has_conflict/id 会让
// 冲突预览哈希、来源列表保持旧值。改为对 skill 对象引用本身做浅 watch。
watch(
  () => props.skill,
  (next, prev) => {
    if (next === prev) return;
    if (props.skill.has_conflict) {
      loadConflictSources();
    } else if (conflictItems.value.length > 0) {
      conflictItems.value = [];
      selectedConflictPath.value = "";
    }
  }
);
watch(() => props.skill.id, () => {
  showMarkdownPreview.value = false;
  markdownPreviewContent.value = "";
  markdownPreviewError.value = "";
  // 抽屉内组件实例常驻：切换技能时重置依赖技能的状态，避免残留
  loadConflictSources();
  selectedAgents.value.clear();
  showBatchMenu.value = false;
  checkForUpdate();
});

const selectedConflictSource = computed(() =>
  props.skill.sources.find((s) => s.path === selectedConflictPath.value)
);

const selectedConflictAgent = computed(() => {
  const source = selectedConflictSource.value;
  if (!source || source.from === "vibe-lib") return null;
  return props.agents.find((a) => a.id === source.from) ?? null;
});

const sameContentSources = computed(() => {
  const selected = selectedConflictSource.value;
  if (!selected) return [];
  return props.skill.sources.filter(
    (s) =>
      s.from !== "vibe-lib" &&
      s.path !== selected.path &&
      s.content_hash !== "" &&
      s.content_hash === selected.content_hash
  );
});

const differentContentSources = computed(() => {
  const selected = selectedConflictSource.value;
  if (!selected) return [];
  return props.skill.sources.filter(
    (s) =>
      s.path !== selected.path &&
      s.content_hash !== "" &&
      s.content_hash !== selected.content_hash
  );
});

const differentAgentSources = computed(() =>
  // v0.4（§7.4-2）：项目来源不参与冲突面板的「替换不同副本」口径——
  // 项目漂移走项目分区收敛，这里对 project 来源剔除，避免断头路
  differentContentSources.value.filter((s) => s.from !== "vibe-lib" && !isProjectSource(s))
);

const agentConflictSources = computed(() =>
  props.skill.sources.filter((s) => s.from !== "vibe-lib" && !s.from.startsWith("project:"))
);

const isSingleAgentPathConflict = computed(() => {
  if (vibeSource.value || agentConflictSources.value.length < 2) return false;
  return new Set(agentConflictSources.value.map((s) => s.from)).size === 1;
});

const internalConflictRemovalSources = computed(() => {
  const selected = selectedConflictSource.value;
  if (!selected || !isSingleAgentPathConflict.value || selected.from === "vibe-lib") return [];
  return agentConflictSources.value.filter((s) => s.path !== selected.path);
});

const planWillOverwriteLibrary = computed(() => {
  const selected = selectedConflictSource.value;
  const library = vibeSource.value;
  return !!selected && selected.from !== "vibe-lib" && !!library && selected.content_hash !== library.content_hash;
});

const planWillReplaceDifferentCopies = computed(() => differentAgentSources.value.length > 0);

// 所选 agent 的 (skill, agent, action) 对 → 意图分组（与列表级批量同一套语义）
const skillBatchPairs = computed<BatchPair[]>(() => {
  const pairs: BatchPair[] = [];
  for (const st of allAgentStatuses.value) {
    if (!selectedAgents.value.has(st.agent.id) || st.action === "none") continue;
    pairs.push({
      skillId: props.skill.id,
      skillName: props.skill.name || props.skill.id,
      agentId: st.agent.id,
      agentName: st.agent.name,
      action: st.action,
      statusType: st.status,
    });
  }
  return pairs;
});

const skillIntents = computed(() => buildIntents(skillBatchPairs.value));

const comparableSources = computed(() =>
  props.skill.sources.filter((source) => source.content_hash)
);

const latestSourcePath = computed(() => {
  let latestPath = "";
  let latestTime = 0;
  for (const source of props.skill.sources) {
    const time = source.modified_at ? Date.parse(source.modified_at) : 0;
    if (!Number.isNaN(time) && time > latestTime) {
      latestTime = time;
      latestPath = source.path;
    }
  }
  return latestPath;
});

function sameContentCount(source: SkillSource): number {
  if (!source.content_hash) return 0;
  return comparableSources.value.filter((s) => s.content_hash === source.content_hash).length;
}

function contentRelation(source: SkillSource): "unknown" | "same" | "different" {
  if (!source.content_hash || comparableSources.value.length < 2) return "unknown";
  return sameContentCount(source) === comparableSources.value.length ? "same" : "different";
}

function formatSourceTime(source: SkillSource): string {
  if (!source.modified_at) return "";
  try {
    return new Date(source.modified_at).toLocaleString();
  } catch {
    return source.modified_at;
  }
}

/** 库内条目无溯源（不是本软件装的）：更新检测永远返回 unknown，给出补标入口 */
const libraryUntracked = computed(() => hasUntrackedLibrarySource(props.skill));

function updateStatusLabel(status?: string): string {
  if (status === "auto_update") return t("manage.source_update_auto");
  if (status === "best_effort") return t("manage.source_update_best_effort");
  return t("manage.source_update_unknown");
}

function canUpdateSource(source: SkillSource): boolean {
  if (source.from !== "vibe-lib" || !source.origin) return false;
  const method = source.origin.method;
  // git 来源：始终支持更新
  if (method === "git") return true;
  // marketplace 来源：支持更新
  if (method === "marketplace") return true;
  // npx/npm 来源：有 update_command 时支持
  if ((method === "npx" || method === "npm") && source.origin.update_command?.trim()) return true;
  // local-folder 来源：有 update_command 时支持
  if (method === "local-folder" && source.origin.update_command?.trim()) return true;
  return false;
}

function sourceMethodLabel(method?: string): string {
  if (!method) return t("manage.source_method_unknown");
  if (method === "local-folder") return t("manage.source_method_local_folder");
  if (method === "git") return t("manage.source_method_git");
  if (method === "npm") return t("manage.source_method_npm");
  if (method === "npx") return t("manage.source_method_npx");
  if (method === "marketplace") return t("manage.source_method_marketplace");
  return t("manage.source_method_unknown");
}

const sourceRows = computed(() =>
  props.skill.sources.map((source) => {
    const agent = props.agents.find((a) => a.id === source.from) ?? null;
    const metadataUrl = props.skill.metadata?.repository || props.skill.metadata?.source || props.skill.metadata?.homepage;
    const inferredProvider = /github/i.test(`${metadataUrl || ""} ${source.path}`)
      ? "GitHub"
      : /gitee/i.test(`${metadataUrl || ""} ${source.path}`)
        ? "Gitee"
        : /gitlab/i.test(`${metadataUrl || ""} ${source.path}`)
          ? "GitLab"
          : "";
    const confidence = source.origin
      ? t("manage.source_confidence_recorded")
      : inferredProvider
        ? t("manage.source_confidence_inferred", { provider: inferredProvider })
        : t("manage.source_confidence_unknown");
    const originTitle = source.origin
      ? [
          source.origin.method ? `method: ${source.origin.method}` : "",
          source.origin.provider ? `provider: ${source.origin.provider}` : "",
          source.origin.source_path ? `path: ${source.origin.source_path}` : "",
          source.origin.branch ? `branch: ${source.origin.branch}` : "",
          source.origin.command ? `command: ${source.origin.command}` : "",
          source.origin.update_command ? `update: ${source.origin.update_command}` : "",
          source.origin.commit ? `commit: ${source.origin.commit}` : "",
          source.origin.installed_at ? `installed_at: ${source.origin.installed_at}` : "",
          source.origin.trust_level ? `trust: ${source.origin.trust_level}` : "",
        ].filter(Boolean).join("\n")
      : "";
    return {
      source,
      agent,
      label: sourceLabel(source),
      kind: source.source_kind || (source.from === "vibe-lib" ? "library" : source.from.startsWith("project:") ? "project" : "agent"),
      methodLabel: sourceMethodLabel(source.origin?.method),
      confidence,
      originTitle,
      updateLabel: updateStatusLabel(source.update_status),
      hasKnownMethod: !!source.origin?.method && source.origin.method !== "unknown",
      hasKnownConfidence: !!source.origin || !!inferredProvider,
      hasKnownUpdate: source.update_status === "auto_update" || source.update_status === "best_effort",
      canUpdate: canUpdateSource(source),
      dangling: source.is_symlink && (!source.symlink_target || source.content_hash === ""),
      canDetachKeepLocalCopy: canDetachSource(source),
      isLatest: source.path === latestSourcePath.value,
      sameCount: sameContentCount(source),
      relation: contentRelation(source),
      modifiedAtLabel: formatSourceTime(source),
    };
  })
);

function cellBtnLabel(action: string, agentName: string): string {
  return registryCellBtnLabel((k, p) => t(k, p as Record<string, unknown>), action as AgentStatus["action"], agentName);
}

function toggleAgentSelect(agentId: string) {
  if (selectedAgents.value.has(agentId)) {
    selectedAgents.value.delete(agentId);
  } else {
    selectedAgents.value.add(agentId);
  }
}

// 可批量操作的 agent（action ≠ none）；全选/计数均以此为准，
// 避免勾选 origin/synced 等无操作项导致「应用到选中 (N)」与意图计数对不上
const actionableAgentIds = computed(() =>
  allAgentStatuses.value.filter((s) => s.action !== "none").map((s) => s.agent.id)
);
const allActionableSelected = computed(() =>
  actionableAgentIds.value.length > 0 &&
  actionableAgentIds.value.every((id) => selectedAgents.value.has(id))
);
const partiallyActionableSelected = computed(() =>
  actionableAgentIds.value.some((id) => selectedAgents.value.has(id)) &&
  !allActionableSelected.value
);
const actionableSelectedCount = computed(() =>
  actionableAgentIds.value.filter((id) => selectedAgents.value.has(id)).length
);

function toggleSelectAllAgents() {
  if (allActionableSelected.value) {
    actionableAgentIds.value.forEach((id) => selectedAgents.value.delete(id));
  } else {
    actionableAgentIds.value.forEach((id) => selectedAgents.value.add(id));
  }
}

async function handleAction(status: ReturnType<typeof useSkillAgentStatus>["allAgentStatuses"]["value"][number]) {
  if (status.action === "none") return;

  if (
    status.action === "sync_to_vibe" &&
    !!vibeSource.value &&
    !!status.source &&
    status.source.content_hash !== vibeSource.value.content_hash
  ) {
    pendingOverwrite.value = status;
    return;
  }

  await runAction(status);
}

async function runAction(status: AgentStatus) {
  try {
    if (status.action === "sync_to_vibe") resolvingConflict.value = status.agent.id;
    await actions.runAgentAction(props.skill, status);
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    resolvingConflict.value = null;
  }
}

async function confirmOverwrite() {
  const status = pendingOverwrite.value;
  pendingOverwrite.value = null;
  pendingPlanOverwrite.value = false;
  if (status) await runAction(status);
}

const markdownPreviewSource = computed(() =>
  props.skill.sources.find((source) => source.from === "vibe-lib") ??
  props.skill.sources.find((source) => source.content_hash !== "") ??
  props.skill.sources[0]
);

async function toggleMarkdownPreview() {
  showMarkdownPreview.value = !showMarkdownPreview.value;
  if (!showMarkdownPreview.value || markdownPreviewContent.value || markdownPreviewLoading.value) return;
  markdownPreviewLoading.value = true;
  markdownPreviewError.value = "";
  try {
    const source = markdownPreviewSource.value;
    const markdown = source
      ? await skillsStore.previewSkillAtPath(source.path)
      : await skillsStore.previewSkill(props.skill.id);
    markdownPreviewContent.value = renderMarkdown(markdown);
  } catch (error: unknown) {
    markdownPreviewContent.value = "";
    markdownPreviewError.value = String(error);
  } finally {
    markdownPreviewLoading.value = false;
  }
}

function sourceLabel(source: SkillSource): string {
  if (source.from === "vibe-lib") return t("manage.library");
  if (source.source_kind === "marketplace") return t("manage.source_kind_marketplace");
  if (source.from.startsWith("claude-plugin:")) return source.from.replace(/^claude-plugin:/, "");
  if (source.from.startsWith("codex-plugin:")) return source.from.replace(/^codex-plugin:/, "");
  if (source.from.startsWith("project:")) {
    const raw = source.from.replace(/^project:/, "");
    const parts = raw.split(/[\\/]/).filter(Boolean);
    return `Project · ${parts[parts.length - 1] || "Project"}`;
  }
  if (source.from.startsWith("external:")) {
    const raw = source.from.replace(/^external:[^:]+:/, "");
    const parts = raw.split(/[\\/]/).filter(Boolean);
    return `External · ${parts[parts.length - 1] || "External"}`;
  }
  return props.agents.find((a) => a.id === source.from)?.name ?? source.from;
}

function shortHash(source: SkillSource): string {
  return source.content_hash ? source.content_hash.slice(0, 8) : "—";
}

function sourceIconStyle(row: { dangling: boolean; kind: string; source: SkillSource }): Record<string, string> {
  if (row.dangling) return { background: "var(--c-danger-light)", color: "var(--c-danger)" };
  if (row.source.is_symlink) return { background: "var(--c-primary-light)", color: "var(--c-primary)" };
  if (row.kind === "project") return { background: "var(--c-info-light)", color: "var(--c-info)" };
  return { background: "var(--c-surface-hover)", color: "var(--c-text-secondary)" };
}

function sourceKindLabel(kind: string): string {
  if (kind === "library") return t("manage.source_kind_library");
  if (kind === "marketplace") return t("manage.source_kind_marketplace");
  if (kind === "project") return t("manage.source_kind_project");
  if (kind === "external") return t("manage.source_kind_external");
  return t("manage.source_kind_agent");
}

function isProjectSource(source: SkillSource): boolean {
  return source.source_kind === "project" || source.from.startsWith("project:");
}

function canDeleteAgentSource(source: SkillSource): boolean {
  return source.from !== "vibe-lib" && !isProjectSource(source) && props.agents.some((agent) => agent.id === source.from);
}

function canDetachSource(source: SkillSource): boolean {
  return source.from !== "vibe-lib" && !isProjectSource(source) && source.is_symlink && !!source.symlink_target && !!source.content_hash;
}

function requestDeleteAgentSource(source: SkillSource) {
  if (canDeleteAgentSource(source)) pendingAgentDelete.value = source;
}

async function confirmDeleteAgentSource() {
  const source = pendingAgentDelete.value;
  if (!source || deletingAgentPath.value) return;
  deletingAgentPath.value = source.path;
  try {
    await skillsStore.removeAgentSkillCopy(props.skill.id, source.from, source.path);
    toast.show(t("skills.source_deleted", { skill: sourceLabel(source) }), "success");
    pendingAgentDelete.value = null;
  } catch (error: unknown) {
    toast.show(String(error), "error");
  } finally {
    deletingAgentPath.value = null;
  }
}
async function cleanDanglingSource(source: SkillSource) {
  if (source.from === "vibe-lib" || isProjectSource(source) || cleaningDanglingPath.value) return;
  cleaningDanglingPath.value = source.path;
  try {
    await skillsStore.removeLink(props.skill.id, source.from, source.path);
    toast.show(t("manage.dangling_removed", { agent: sourceLabel(source) }), "success");
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    cleaningDanglingPath.value = null;
  }
}

async function detachKeepLocalCopy(source: SkillSource) {
  if (source.from === "vibe-lib" || isProjectSource(source) || detachingPath.value) return;
  detachingPath.value = source.path;
  try {
    await skillsStore.detachKeepLocalCopy(props.skill.id, source.from, source.path);
    toast.show(t("manage.detached_keep_local_copy_success", { agent: sourceLabel(source) }), "success");
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    detachingPath.value = null;
  }
}

async function handleUpdateSkill() {
  if (updatingSkill.value) return;
  updatingSkill.value = true;
  try {
    await skillsStore.updateSkill(props.skill.id);
    toast.show(t("manage.skill_updated", { skill: props.skill.name || props.skill.id }), "success");
  } catch (e: unknown) {
    toast.show(t("manage.skill_update_failed", { skill: props.skill.name || props.skill.id, error: String(e) }), "error");
  } finally {
    updatingSkill.value = false;
  }
}

// 一键"全部以库为准"：选中库版本并走既有冲突解决流程（含覆盖确认）
function alignAllToLibrary() {
  const library = vibeSource.value;
  if (!library || resolvingPlan.value) return;
  selectedConflictPath.value = library.path;
  executeConflictResolution();
}

async function executeConflictResolution() {
  const selected = selectedConflictSource.value;
  if (!selected || resolvingPlan.value) return;
  // 评审 P1-2：project 来源在冲突面板是断头路（Agent not found）——
  // 拦截并指向项目分区
  if (isProjectSource(selected)) {
    toast.show(t("projects.conflictProjectHint"), "info");
    return;
  }  if ((planWillOverwriteLibrary.value || planWillReplaceDifferentCopies.value) && selected.from !== "vibe-lib") {
    const agent = selectedConflictAgent.value;
    if (agent) {
      pendingOverwrite.value = {
        agent,
        source: selected,
        status: "independent",
        action: "sync_to_vibe",
        statusLabel: t("manage.status_independent_conflict"),
        statusColor: "var(--c-warning)",
        statusIcon: "⚠",
      };
      pendingPlanOverwrite.value = true;
      return;
    }
  }

  if (planWillReplaceDifferentCopies.value && selected.from === "vibe-lib") {
    pendingOverwrite.value = {
      agent: {
        id: "vibe-lib",
        name: t("manage.library"),
        skills_dir: selected.path,
        kind: "external",
        detect_dir: undefined,
        tool_detected: true,
        detected: true,
        enabled: true,
        auto_detected: false,
        linked_skills: [],
      },
      source: selected,
      status: "origin",
      action: "sync_to_vibe",
      statusLabel: t("manage.status_origin"),
      statusColor: "var(--c-warning)",
      statusIcon: "⚠",
    };
    pendingPlanOverwrite.value = true;
    return;
  }

  await runConflictResolution(selected);
}

async function runConflictResolution(selected: SkillSource) {
  resolvingPlan.value = true;
  try {
    if (selected.from !== "vibe-lib") {
      const agent = props.agents.find((a) => a.id === selected.from);
      if (!agent) throw new Error(`Agent not found: ${selected.from}`);
      await skillsStore.syncToVibe(props.skill.id, agent.id, true, selected.path);
    }

    const sourcesToAlign = props.skill.sources.filter(
      (source) =>
        source.from !== "vibe-lib" &&
        source.path !== selected.path &&
        (!source.is_symlink || source.content_hash !== selected.content_hash)
    );

    for (const source of sourcesToAlign) {
      const agent = props.agents.find((a) => a.id === source.from);
      if (!agent) continue;
      await skillsStore.replaceWithLibrary(props.skill.id, agent.id, source.path);
    }

    toast.show(t("manage.conflict_resolve_success", { skill: props.skill.name || props.skill.id }), "success");
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    resolvingPlan.value = false;
  }
}

// M11：一键删除多个副本的保护力度不应低于单个删除——N>1 时先弹确认
const showMultiRemoveConfirm = ref(false);

function requestKeepSelectedAgentCopy() {
  if (!selectedConflictSource.value || selectedConflictSource.value.from === "vibe-lib") return;
  if (internalConflictRemovalSources.value.length > 1) {
    showMultiRemoveConfirm.value = true;
  } else {
    void keepSelectedAgentCopy();
  }
}

async function keepSelectedAgentCopy() {
  const selected = selectedConflictSource.value;
  if (!selected || selected.from === "vibe-lib" || resolvingPlan.value) return;

  resolvingPlan.value = true;
  try {
    for (const source of internalConflictRemovalSources.value) {
      await skillsStore.removeAgentSkillCopy(props.skill.id, source.from, source.path);
    }
    toast.show(t("manage.internal_conflict_resolve_success", { skill: props.skill.name || props.skill.id }), "success");
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    resolvingPlan.value = false;
  }
}

async function confirmConflictResolutionOverwrite() {
  const selected = selectedConflictSource.value;
  pendingOverwrite.value = null;
  pendingPlanOverwrite.value = false;
  if (selected) await runConflictResolution(selected);
}

async function confirmPendingOverwrite() {
  if (pendingPlanOverwrite.value) {
    await confirmConflictResolutionOverwrite();
    return;
  }
  await confirmOverwrite();
}

function cancelPendingOverwrite() {
  pendingOverwrite.value = null;
  pendingPlanOverwrite.value = false;
}

function onSkillIntentClick(intent: BatchIntent) {
  if (intent.needsConfirm) {
    pendingSkillIntent.value = intent;
    showIntentConfirm.value = true;
  } else {
    runSkillIntent(intent);
  }
}

function onSkillIntentConfirm() {
  const intent = pendingSkillIntent.value;
  pendingSkillIntent.value = null;
  showIntentConfirm.value = false;
  if (intent) runSkillIntent(intent);
}

async function runSkillIntent(intent: BatchIntent) {
  batchOperating.value = true;
  try {
    const byAction = new Map<string, string[]>();
    for (const pair of intent.pairs) {
      const ids = byAction.get(pair.action) ?? [];
      ids.push(pair.agentId);
      byAction.set(pair.action, ids);
    }
    let success = 0;
    let errors = 0;
    let warnings = 0;
    for (const [action, agentIds] of byAction) {
      const result = await skillsStore.batchSkillAction(props.skill.id, agentIds, action);
      success += result.synced_count;
      errors += result.errors.length;
      warnings += result.warnings.length;
    }

    if (errors > 0) {
      toast.show(t("manage.batch_result", { success, error: errors }), "info");
    } else if (warnings > 0) {
      toast.show(t("manage.batch_panel_result_warning", { success, warning: warnings }), "warning");
    } else {
      toast.show(t("manage.batch_success", { count: success }), "success");
    }
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    batchOperating.value = false;
    selectedAgents.value.clear();
    showBatchMenu.value = false;
  }
}

// ── v0.4 项目副本分区（§5.2 六态 + §7.2 落点）───────────────────────────────
const showProjectSection = computed(
  () =>
    (appStore.config?.project_roots?.length ?? 0) > 0 ||
    props.skill.sources.some((s) => s.source_kind === "project")
);
// 直达详情（未经 App 预取路径）时兜底拉一次目标列表
watch(
  showProjectSection,
  (visible) => {
    if (visible && projectsStore.targets.length === 0 && !projectsStore.loading) {
      void projectsStore.fetchTargets();
    }
  },
  { immediate: true }
);

const projectStatuses = computed<ProjectStatus[]>(() =>
  getProjectStatuses(props.skill, projectsStore.targets)
);

interface ProjectGroup {
  root: string;
  items: ProjectStatus[];
}
const projectGroups = computed<ProjectGroup[]>(() => {
  const groups: ProjectGroup[] = [];
  for (const st of projectStatuses.value) {
    let g = groups.find((x) => x.root === st.target.root);
    if (!g) {
      g = { root: st.target.root, items: [] };
      groups.push(g);
    }
    g.items.push(st);
  }
  return groups;
});

function rootDisplayName(root: string): string {
  const parts = root.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] || root;
}
function targetDisplayName(t1: { root: string; subdir: string }): string {
  return `${rootDisplayName(t1.root)} · ${t1.subdir}`;
}

const projectBusy = ref("");
const pendingProjectAction = ref<{ status: ProjectStatus; action: ProjectAction } | null>(null);
const importLinkMode = ref(false);

function needsProjectConfirm(action: ProjectAction): boolean {
  return action === "update-copy" || action === "overwrite-library" || action === "remove-copy" || action === "import";
}

function projectConfirmTitle(action: ProjectAction): string {
  return t(actionLabelKey(action));
}

function projectConfirmMessage(status: ProjectStatus, action: ProjectAction): string {
  const name = props.skill.name || props.skill.id;
  const path = status.source?.path || status.target.path;
  const display = targetDisplayName(status.target);
  switch (action) {
    case "update-copy":
      return t("projects.confirmUpdateCopy", { skill: name, name: display });
    case "overwrite-library":
      return `${t("projects.confirmOverwriteLibrary", { skill: name, path })}
${t("projects.confirmOverwriteLibraryForceHint")}`;
    case "remove-copy":
      return status.source?.is_symlink
        ? t("projects.confirmRemoveCopyLink", { skill: name, path })
        : t("projects.confirmRemoveCopy", { skill: name, path });
    case "import":
      return `${t("projects.importKeepFilesHint")}
${t("projects.copyAutoUpdateHint")}`;
    default:
      return "";
  }
}

async function runProjectAction(status: ProjectStatus, action: ProjectAction) {
  const target = { root: status.target.root, subdir: status.target.subdir };
  const display = targetDisplayName(target);
  const skillName = props.skill.name || props.skill.id;
  projectBusy.value = `${status.target.path}#${action}`;
  try {
    if (action === "deploy") {
      const report = await projectsStore.syncLibraryToProject(props.skill.id, target);
      toast.show(
        report.idempotent
          ? t("projects.deployIdempotent", { name: display })
          : t("projects.deploySuccess", { name: display }),
        report.idempotent ? "info" : "success"
      );
      // symlink 降级/失败信息按实际模式提示（评审遗漏-7：项目行常驻徽章在状态分区）
      if (report.warning) toast.show(t("projects.deployWarning", { warning: report.warning }), "warning");
    } else if (action === "update-copy") {
      const report = await projectsStore.syncLibraryToProject(props.skill.id, target, { force: true });
      toast.show(
        report.idempotent
          ? t("projects.deployIdempotent", { name: display })
          : t("projects.updateCopySuccess", { name: display }),
        report.idempotent ? "info" : "success"
      );
      if (report.warning) toast.show(t("projects.deployWarning", { warning: report.warning }), "warning");
    } else if (action === "import") {
      const linkMode = importLinkMode.value;
      await projectsStore.adoptProjectToLibrary(props.skill.id, target, { linkMode });
      toast.show(
        linkMode
          ? t("projects.importLinkedSuccess", { name: skillName })
          : t("projects.importSuccess", { name: skillName }),
        "success"
      );
    } else if (action === "overwrite-library") {
      await projectsStore.adoptProjectToLibrary(props.skill.id, target, { force: true });
      toast.show(t("projects.overwriteLibrarySuccess", { name: skillName }), "success");
    } else if (action === "detach") {
      await projectsStore.detachProjectLink(props.skill.id, target);
      toast.show(t("projects.detachSuccess", { name: display }), "success");
    } else if (action === "remove-copy") {
      await projectsStore.batchProjectAction(props.skill.id, [target], "remove");
      toast.show(t("projects.removeCopySuccess", { name: display }), "success");
    }
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    projectBusy.value = "";
    pendingProjectAction.value = null;
    importLinkMode.value = false;
  }
}

function onProjectActionClick(status: ProjectStatus, action: ProjectAction) {
  if (projectBusy.value) return;
  if (needsProjectConfirm(action)) {
    pendingProjectAction.value = { status, action };
    importLinkMode.value = false;
  } else {
    void runProjectAction(status, action);
  }
}

function projectStatusStyle(state: ProjectStatus["state"]): Record<string, string> {
  switch (state) {
    case "match":
      return { background: "var(--c-success-light)", color: "var(--c-success)" };
    case "drifted":
      return { background: "var(--c-warning-light)", color: "var(--c-warning)" };
    case "broken-link":
      return { background: "var(--c-danger-light)", color: "var(--c-danger)" };
    case "linked":
      return { background: "var(--c-primary-light)", color: "var(--c-primary)" };
    default:
      return { background: "var(--c-info-light)", color: "var(--c-info)" };
  }
}

function projectActionStyle(action: ProjectAction): Record<string, string> {
  if (action === "remove-copy") return { background: "var(--c-surface)", color: "var(--c-danger)", border: "1px solid var(--c-border)" };
  if (action === "overwrite-library") return { background: "var(--c-warning-light)", color: "var(--c-warning)" };
  if (action === "detach") return { background: "var(--c-surface)", color: "var(--c-text-secondary)", border: "1px solid var(--c-border)" };
  return { background: "var(--c-primary)", color: "white" };
}

function projectActionBusy(status: ProjectStatus, action: ProjectAction): boolean {
  return projectBusy.value === `${status.target.path}#${action}`;
}

// ── 跨项目分发（§7.3 高级入口）：root × subdir 复选、默认全不选（评审 P0-1） ──
const showDeployDialog = ref(false);
const deployTargets = ref<Set<string>>(new Set());
function targetKey(rootStr: string, sub: string): string {
  return rootStr + "\u0000" + sub;
}
const allProjectTargets = computed(() => projectsStore.targets);
async function openDeployDialog() {
  deployTargets.value = new Set();
  deployModeChoice.value = null; // null = 跟随配置 project_deploy_mode_default
  showDeployDialog.value = true;
  // 「将创建」项也要可选：includeMissing=true 全量刷新
  await projectsStore.refresh();
}
function toggleDeployTarget(key: string) {
  const next = new Set(deployTargets.value);
  if (next.has(key)) next.delete(key);
  else next.add(key);
  deployTargets.value = next;
}
// 审查 P2-10b：D1「对话框可单次覆盖分发模式」——初始值取配置默认
const deployModeChoice = ref<"copy" | "symlink" | null>(null);
async function executeBatchDeploy() {
  const out = projectsStore.targets
    .filter((t) => deployTargets.value.has(targetKey(t.root, t.subdir)))
    .map((t) => ({ root: t.root, subdir: t.subdir }));
  if (out.length === 0) return;
  projectBusy.value = "batch-deploy";
  try {
    // 带单次模式覆盖时逐项走 sync_library_to_project（各自独立历史，撤销精确）；
    // 未覆盖时保持批量命令单入口
    if (deployModeChoice.value) {
      let done = 0;
      const errors: string[] = [];
      for (const t1 of out) {
        try {
          const report = await projectsStore.syncLibraryToProject(props.skill.id, t1, {
            mode: deployModeChoice.value,
          });
          if (report.warning) errors.push(`${t1.root}/${t1.subdir}: ${report.warning}`);
          done += 1;
        } catch (e: unknown) {
          errors.push(`${t1.root}/${t1.subdir}: ${String(e)}`);
        }
      }
      if (errors.length > 0) {
        toast.show(t("manage.batch_result", { success: done, error: errors.length }) + " | " + errors.join(" | "), "warning");
      } else {
        toast.show(t("projects.batchDone", { count: done }), "success");
        showDeployDialog.value = false;
      }
    } else {
      const result = await projectsStore.batchProjectAction(props.skill.id, out, "deploy");
      if (result.errors.length > 0) {
        toast.show(
          t("manage.batch_result", { success: result.synced_count, error: result.errors.length }) +
            " | " + result.errors.join(" | "),
          "warning"
        );
      } else {
        toast.show(t("projects.batchDone", { count: result.synced_count }), "success");
        showDeployDialog.value = false;
      }
    }
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    projectBusy.value = "";
  }
}

function getAgentNameFromPath(path: string): string {
  // M7：纯字符串映射，不再在渲染路径发日志 IPC
  const lowerPath = path.toLowerCase();
  if (lowerPath.includes(".claude/skills") || lowerPath.includes(".claude\\skills")) return "Claude";
  if (lowerPath.includes(".hermes/skills") || lowerPath.includes(".hermes\\skills")) return "Hermes";
  if (lowerPath.includes(".pi/agent/skills") || lowerPath.includes(".pi\\agent\\skills")) return "Pi";
  if (lowerPath.includes(".config/opencode/skills") || lowerPath.includes(".config\\opencode\\skills")) return "OpenCode";
  if (lowerPath.includes(".codex/skills") || lowerPath.includes(".codex\\skills")) return "Codex";
  if (lowerPath.includes(".config/mimocode/skills") || lowerPath.includes(".config\\mimocode\\skills")) return "MimoCode";
  if (lowerPath.includes(".agents/skills") || lowerPath.includes(".agents\\skills")) return "Agents";
  if (lowerPath.includes(".vibe-skills") || lowerPath.includes(".vibe_skills")) return "VibeLib";
  const match = path.match(/[/\\]\.?([^/\\]+)[/\\]skills/);
  if (match && match[1]) {
    return match[1].charAt(0).toUpperCase() + match[1].slice(1);
  }
  return "";
}

</script>

<template>
  <div class="pb-1">
    <div class="mt-3 mb-3 overflow-hidden rounded-lg border" style="background: var(--c-surface); border-color: var(--c-border);">
      <div class="flex items-center justify-between gap-2 border-b px-3 py-2" style="border-color: color-mix(in srgb, var(--c-border-subtle) 55%, transparent); background: color-mix(in srgb, var(--c-surface) 84%, var(--c-bg));">
        <div class="flex items-center gap-1.5 text-[11px] font-semibold" style="color: var(--c-text);">
          <Box :size="13" />
          {{ t("manage.sources_title") }}
        </div>
        <button
          v-if="props.skill.sources.some((source) => canUpdateSource(source))"
          class="inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11px] normal-case cursor-pointer transition-colors"
          :disabled="checkingUpdate || updatingSkill"
          style="background: var(--c-primary-light); color: var(--c-primary);"
          :title="updateCheck?.error || t('manage.check_skill_update')"
          @click="checkForUpdate(true)"
        >
          <CloudDownload :size="11" :class="{ 'animate-spin': checkingUpdate }" />
          {{ updateCheck?.available ? t('manage.skill_update_available') : t('manage.check_skill_update') }}
        </button>
        <!-- 补标来源：库内无溯源条目的唯一入口（走同一安装链，后端 overwrite + 防错校验） -->
        <button
          v-if="libraryUntracked"
          class="inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11px] normal-case cursor-pointer transition-colors"
          style="background: var(--c-surface-hover); color: var(--c-text-secondary); border: 1px solid var(--c-border);"
          :title="t('manage.bind_source_tip')"
          @click="appStore.openInstallDialog(props.skill.id)"
        >
          <Link2 :size="11" />
          {{ t("manage.bind_source") }}
        </button>
      </div>
      <div>
        <div
          v-for="row in sourceRows"
          :key="row.source.path"
          class="group flex items-center gap-2.5 border-b px-3 py-2 transition-colors last:border-b-0 hover:bg-[var(--c-surface-hover)]"
          style="border-color: color-mix(in srgb, var(--c-border-subtle) 55%, transparent);"
          :title="row.originTitle || undefined"
        >
          <span
            class="flex h-7 w-7 shrink-0 items-center justify-center rounded-md"
            :style="sourceIconStyle(row)"
          >
            <component :is="row.source.is_symlink ? 'Link2' : row.kind === 'project' ? 'FileBox' : 'Folder'" :size="13" />
          </span>
          <span class="min-w-0 flex-1">
            <span class="flex flex-wrap items-center gap-1.5">
              <span class="text-[11px] font-medium" style="color: var(--c-text);">{{ row.label }}</span>
              <span class="text-[10px] px-1.5 py-0.5 rounded shrink-0" style="background: var(--c-surface-hover); color: var(--c-text-secondary);">
                {{ sourceKindLabel(row.kind) }}
              </span>
              <span
                v-if="row.hasKnownMethod"
                class="text-[10px] px-1.5 py-0.5 rounded shrink-0"
                style="background: var(--c-primary-light); color: var(--c-primary);"
              >
                {{ row.methodLabel }}
              </span>
              <span
                v-if="row.relation !== 'unknown'"
                class="text-[10px] px-1.5 py-0.5 rounded shrink-0"
                :style="row.relation === 'same'
                  ? 'background: var(--c-success-light); color: var(--c-success);'
                  : 'background: var(--c-warning-light); color: var(--c-warning);'"
                :title="t('manage.source_same_count', { count: row.sameCount })"
              >
                {{ t(row.relation === "same" ? "manage.source_content_same" : "manage.source_content_different") }}
              </span>
              <span
                v-if="row.isLatest"
                class="text-[10px] px-1.5 py-0.5 rounded shrink-0"
                style="background: var(--c-primary-light); color: var(--c-primary);"
                :title="row.modifiedAtLabel"
              >
                {{ t("manage.source_latest") }}
              </span>
              <span
                v-if="row.source.from === 'vibe-lib' && updateCheck?.available"
                class="text-[10px] px-1.5 py-0.5 rounded shrink-0"
                style="background: var(--c-warning-light); color: var(--c-warning);"
              >
                {{ t('manage.skill_update_available') }}
              </span>
            </span>
            <span class="path-label block truncate" :title="displayPath(row.source.path)">
              {{ displayPath(row.source.path) }}
            </span>
          </span>
          <span class="ml-auto flex shrink-0 items-center gap-0.5 opacity-70 transition-opacity group-hover:opacity-100">
            <button
              v-if="row.canUpdate"
              class="src-action"
              style="color: var(--c-primary);"
              :disabled="updatingSkill"
              :title="updatingSkill ? t('manage.updating_skill') : t('manage.update_skill')"
              @click.stop="handleUpdateSkill"
            >
              <RefreshCw :size="12" :class="{ 'animate-spin': updatingSkill }" />
            </button>
            <button
              v-if="row.dangling && !isProjectSource(row.source)"
              class="src-action"
              style="color: var(--c-danger);"
              :disabled="cleaningDanglingPath === row.source.path"
              :title="t('manage.btn_clean')"
              @click.stop="cleanDanglingSource(row.source)"
            >
              <Link2Off v-if="cleaningDanglingPath !== row.source.path" :size="12" />
              <RefreshCw v-else :size="12" class="animate-spin" />
            </button>
            <button
              v-if="row.canDetachKeepLocalCopy"
              class="src-action"
              style="color: var(--c-primary);"
              :disabled="detachingPath === row.source.path"
              :title="t('manage.detach_keep_local_copy')"
              @click.stop="detachKeepLocalCopy(row.source)"
            >
              <RefreshCw v-if="detachingPath === row.source.path" :size="12" class="animate-spin" />
              <CopyPlus v-else :size="12" />
            </button>
            <button
              class="src-action"
              style="color: var(--c-text-secondary);"
              :title="t('manage.reveal')"
              @click.stop="actions.reveal({ path: resolveRevealPath(row.source, row.agent) })"
            >
              <FolderOpen :size="12" />
            </button>
            <button
              v-if="canDeleteAgentSource(row.source)"
              class="src-action"
              style="color: var(--c-danger);"
              :disabled="deletingAgentPath === row.source.path"
              :title="t('manage.action_delete')"
              @click.stop="requestDeleteAgentSource(row.source)"
            >
              <RefreshCw v-if="deletingAgentPath === row.source.path" :size="12" class="animate-spin" />
              <Trash2 v-else :size="12" />
            </button>
            <!-- v0.4（评审 P1-5）：项目行只读化——删除动作收敛到项目副本分区，
                 消除双重渲染与双删除入口；reveal / copy path 保留 -->
            <button class="src-action" style="color: var(--c-text-secondary);" :title="t('manage.copy_path')" @click.stop="actions.copyPath(row.source)">
              <Copy :size="12" />
            </button>
          </span>
        </div>
      </div>
    </div>

    <!-- v0.4：项目副本分区（§5.2 六态、动作隐式指向该目标位置） -->
    <div
      v-if="showProjectSection"
      class="mt-3 mb-3 overflow-hidden rounded-lg border"
      style="background: var(--c-surface); border-color: var(--c-border);"
    >
      <div
        class="flex items-center justify-between gap-2 border-b px-3 py-2"
        style="border-color: color-mix(in srgb, var(--c-border-subtle) 55%, transparent); background: color-mix(in srgb, var(--c-surface) 84%, var(--c-bg));"
      >
        <div class="flex items-center gap-1.5 text-[11px] font-semibold" style="color: var(--c-text);">
          <FileBox :size="13" />
          {{ t("projects.section") }}
        </div>
        <span class="text-[10px] truncate hidden sm:inline" style="color: var(--c-text-secondary);" :title="t('projects.sectionHint')">
          {{ t("projects.sectionHint") }}
        </span>
        <button
          type="button"
          class="ml-auto shrink-0 inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11px] cursor-pointer disabled:opacity-50"
          style="background: var(--c-surface-hover); color: var(--c-text-secondary);"
          :title="t('projects.deployToProjects')"
          :disabled="Boolean(projectBusy)"
          @click.stop="openDeployDialog"
        >
          <DownloadCloud :size="11" />
          {{ t("projects.deployToProjects") }}
        </button>
      </div>
      <template v-if="projectGroups.length > 0">
        <div v-for="group in projectGroups" :key="group.root">
          <div class="flex items-center gap-1.5 px-3 pt-2 pb-1 text-[10px] font-semibold" style="color: var(--c-text-secondary);">
            <Folder :size="11" />
            <span class="truncate" :title="displayPath(group.root)">{{ rootDisplayName(group.root) }}</span>
          </div>
          <div
            v-for="(st, i) in group.items"
            :key="st.target.path"
            class="group flex items-center gap-2.5 px-3 py-2 transition-colors hover:bg-[var(--c-surface-hover)]"
            :class="i < group.items.length - 1 ? 'border-b' : ''"
            :style="{ borderColor: 'color-mix(in srgb, var(--c-border-subtle) 55%, transparent)' }"
          >
            <span
              class="flex h-7 w-7 shrink-0 items-center justify-center rounded-md"
              :style="projectStatusStyle(st.state)"
            >
              <component :is="st.state === 'linked' || st.state === 'broken-link' ? 'Link2' : 'FileBox'" :size="13" />
            </span>
            <span class="min-w-0 flex-1">
              <span class="flex flex-wrap items-center gap-1.5">
                <span class="text-[11px] font-medium" style="color: var(--c-text);">{{ st.target.subdir }}</span>
                <span
                  class="text-[10px] px-1.5 py-0.5 rounded shrink-0"
                  :style="projectStatusStyle(st.state)"
                  :title="t(st.tooltipKey)"
                >
                  {{ t(st.labelKey) }}
                </span>
                <span
                  v-if="st.state === 'drifted'"
                  class="text-[10px] px-1.5 py-0.5 rounded shrink-0 font-mono"
                  style="background: var(--c-warning-light); color: var(--c-warning);"
                  :title="t('projects.stateTooltipDrifted')"
                >
                  ≠ {{ vibeSource && vibeSource.content_hash ? vibeSource.content_hash.slice(0, 8) : "—" }}
                </span>
              </span>
              <span v-if="st.source" class="path-label block truncate" :title="displayPath(st.source.path)">
                {{ displayPath(st.source.path) }}
              </span>
              <span v-else class="path-label block truncate" :title="displayPath(st.target.path)">
                {{ displayPath(st.target.path) }}
              </span>
            </span>
            <span class="ml-auto flex shrink-0 items-center gap-1 opacity-80 transition-opacity group-hover:opacity-100">
              <button
                v-if="st.source"
                class="src-action"
                style="color: var(--c-text-secondary);"
                :title="t('manage.reveal')"
                @click.stop="actions.reveal({ path: st.source.path })"
              >
                <FolderOpen :size="12" />
              </button>
              <button
                v-for="act in st.actions"
                :key="act"
                class="text-[11px] px-2 py-1 rounded cursor-pointer transition-colors shrink-0 whitespace-nowrap disabled:opacity-50"
                :style="projectActionStyle(act)"
                :disabled="Boolean(projectBusy)"
                @click.stop="onProjectActionClick(st, act)"
              >
                {{ projectActionBusy(st, act) ? "..." : t(actionLabelKey(act)) }}
              </button>
              <span v-if="st.actions.length === 0" class="text-[11px]" style="color: var(--c-text-secondary);">—</span>
            </span>
          </div>
        </div>
      </template>
      <div v-else class="flex items-center gap-2 px-3 py-2 text-[11px]" style="color: var(--c-text-secondary);">
        <span class="flex-1">{{ t("projects.noneForSkill") }}</span>
        <button
          v-if="vibeSource"
          type="button"
          class="shrink-0 inline-flex items-center gap-1 rounded-md px-2 py-1 text-[10px] cursor-pointer"
          style="border: 1px solid var(--c-border); color: var(--c-text-secondary); background: var(--c-bg);"
          @click.stop="openDeployDialog"
        >
          <DownloadCloud :size="10" />
          {{ t("projects.deployToProjects") }}
        </button>
      </div>
    </div>

    <!-- 冲突解决：先选择主版本，再预览影响，最后执行 -->
    <div v-if="!embedded" class="mb-3 rounded-md border" style="background: var(--c-bg); border-color: var(--c-border);">
      <button
        type="button"
        class="flex w-full items-center justify-between gap-2 px-3 py-2 text-left cursor-pointer"
        @click.stop="toggleMarkdownPreview"
      >
        <span class="inline-flex items-center gap-1.5 text-[11px] font-medium" style="color: var(--c-text);">
          <Eye :size="13" />
          {{ showMarkdownPreview ? t("skills.hide_preview") : t("skills.preview") }} SKILL.md
        </span>
        <ChevronRight :size="13" :style="{ transform: showMarkdownPreview ? 'rotate(90deg)' : 'rotate(0deg)', color: 'var(--c-text-secondary)' }" />
      </button>
      <div v-if="showMarkdownPreview" class="border-t p-3" style="border-color: var(--c-border);">
        <div v-if="markdownPreviewLoading" class="text-[11px]" style="color: var(--c-text-secondary);">
          {{ t("app.loading") }}
        </div>
        <div v-else-if="markdownPreviewError" class="text-[11px]" style="color: var(--c-danger);">
          {{ markdownPreviewError }}
        </div>
        <div
          v-else-if="markdownPreviewContent"
          class="markdown-body max-h-[360px] overflow-y-auto text-[12px]"
          v-html="markdownPreviewContent"
        />
        <div v-else class="text-[11px]" style="color: var(--c-text-secondary);">SKILL.md</div>
      </div>
    </div>
    <div v-if="skill.has_conflict" class="mb-3">
      <div class="flex items-center justify-between gap-2 mb-2">
        <div class="text-[11px] font-medium uppercase tracking-wide" style="color: var(--c-warning);">
          {{ t("manage.conflict_resolution") }}
        </div>
        <div class="flex items-center gap-2 shrink-0">
          <button
            v-if="vibeSource"
            class="text-[11px] px-2 py-1 rounded cursor-pointer transition-colors"
            :disabled="resolvingPlan"
            style="background: var(--c-surface); border: 1px solid var(--c-primary); color: var(--c-primary);"
            @click.stop="alignAllToLibrary"
          >
            {{ resolvingPlan ? "..." : t("manage.align_all_to_library") }}
          </button>
          <button
            v-if="!isSingleAgentPathConflict"
            class="text-[11px] px-2 py-1 rounded cursor-pointer transition-colors"
            :disabled="!selectedConflictSource || resolvingPlan"
            style="background: var(--c-primary); color: white;"
            @click.stop="executeConflictResolution"
          >
            {{ resolvingPlan ? "..." : t("manage.conflict_apply_plan") }}
          </button>
        </div>
      </div>
      <div class="grid gap-2" style="grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));">
        <div
          v-for="it in conflictItems"
          :key="it.source.path"
          class="rounded-md border p-2 cursor-pointer transition-colors"
          :style="{
            background: selectedConflictPath === it.source.path ? 'var(--c-primary-light)' : 'var(--c-bg)',
            borderColor: selectedConflictPath === it.source.path ? 'var(--c-primary)' : 'var(--c-border)',
          }"
          @click="selectedConflictPath = it.source.path"
        >
          <div class="flex items-center justify-between gap-2 mb-1.5">
            <div class="flex items-center gap-2 min-w-0">
              <input
                type="radio"
                :checked="selectedConflictPath === it.source.path"
                class="w-3 h-3 shrink-0"
                style="accent-color: var(--c-primary);"
                @click.stop="selectedConflictPath = it.source.path"
              />
              <component :is="it.source.is_symlink ? 'Link2' : 'Folder'" class="shrink-0" :size="12" :style="{ color: it.source.is_symlink ? 'var(--c-primary)' : 'var(--c-text-secondary)' }" />
              <div class="min-w-0">
                <div class="text-[11px] font-medium truncate" style="color: var(--c-text);">
                  {{ sourceLabel(it.source) }}
                  <span v-if="it.source.from === 'vibe-lib'" class="ml-1 text-[10px]" style="color: var(--c-primary);">
                    {{ t("manage.current_library_version") }}
                  </span>
                  <span v-if="it.source.path === latestSourcePath" class="ml-1 text-[10px]" style="color: var(--c-primary);">
                    {{ t("manage.source_latest") }}
                  </span>
                </div>
                <div class="path-label truncate" :title="displayPath(it.source.path)">
                  {{ displayPath(it.source.path) }}
                </div>
              </div>
            </div>
            <span class="text-[11px] shrink-0" style="color: var(--c-text-secondary);">
              {{ shortHash(it.source) }}
            </span>
          </div>
          <div v-if="it.loading" class="text-[11px]" style="color: var(--c-text-secondary);">
            {{ t("app.loading") }}
          </div>
          <div
            v-else-if="it.content"
            class="markdown-body rounded border p-2 max-h-[200px] overflow-y-auto text-[11px]"
            style="background: var(--c-surface); border-color: var(--c-border);"
            v-html="it.content"
          />
          <div v-else class="text-[11px]" style="color: var(--c-text-secondary);">—</div>
        </div>
      </div>

      <div
        v-if="selectedConflictSource"
        class="mt-2 rounded-md border p-2 text-[11px]"
        style="background: var(--c-surface); border-color: var(--c-border);"
      >
        <div class="font-medium mb-1.5" style="color: var(--c-text);">
          {{ t(isSingleAgentPathConflict ? "manage.internal_conflict_plan_title" : "manage.conflict_plan_title") }}
        </div>
        <div class="space-y-1" style="color: var(--c-text-secondary);">
          <template v-if="isSingleAgentPathConflict">
            <div>
              {{ t("manage.internal_conflict_keep_selected", { path: selectedConflictSource.path }) }}
            </div>
            <div>
              {{ t("manage.internal_conflict_remove_others", { count: internalConflictRemovalSources.length }) }}
            </div>
            <div style="color: var(--c-warning);">
              {{ t("manage.internal_conflict_no_library") }}
            </div>
            <div class="flex flex-wrap gap-2 pt-1">
              <button
                class="text-[11px] px-2 py-1 rounded cursor-pointer transition-colors"
                style="background: var(--c-primary); color: white;"
                :disabled="resolvingPlan || internalConflictRemovalSources.length === 0"
                @click.stop="requestKeepSelectedAgentCopy"
              >
                {{ resolvingPlan ? "..." : t("manage.internal_conflict_keep_action") }}
              </button>
              <button
                class="text-[11px] px-2 py-1 rounded cursor-pointer transition-colors"
                style="border: 1px solid var(--c-border); color: var(--c-text-secondary); background: var(--c-bg);"
                :disabled="!selectedConflictSource || resolvingPlan"
                @click.stop="executeConflictResolution"
              >
                {{ t("manage.internal_conflict_import_action") }}
              </button>
            </div>
          </template>
          <template v-else>
            <div v-if="planWillOverwriteLibrary" style="color: var(--c-warning);">
              {{ t("manage.conflict_plan_overwrite_library", { source: sourceLabel(selectedConflictSource) }) }}
            </div>
            <div v-else>
              {{ t("manage.conflict_plan_keep_library") }}
            </div>
            <div v-if="selectedConflictSource.from !== 'vibe-lib'">
              {{ t("manage.conflict_plan_link_selected", { source: sourceLabel(selectedConflictSource) }) }}
            </div>
            <div>
              {{ t("manage.conflict_plan_align_same", { count: sameContentSources.length }) }}
            </div>
            <div>
              {{ t("manage.conflict_plan_replace_different", { count: differentAgentSources.length }) }}
            </div>
          </template>
        </div>
      </div>
    </div>

    <!-- 批量选择栏 -->
    <div
      v-if="allAgentStatuses.length > 0"
      class="flex items-center gap-2 mt-2 mb-3 pb-2 border-b"
      style="border-color: var(--c-border);"
    >
      <input
        type="checkbox"
        :checked="allActionableSelected"
        :indeterminate="partiallyActionableSelected"
        class="w-3.5 h-3.5 rounded cursor-pointer"
        style="accent-color: var(--c-primary);"
        @change="toggleSelectAllAgents"
      />
      <span class="text-[11px]" style="color: var(--c-text-secondary);">
        {{ t("manage.select_agents") }}
      </span>

      <div v-if="actionableSelectedCount > 0" class="relative ml-auto">
        <button
          class="inline-flex items-center gap-1.5 text-[11px] px-2 py-1 rounded cursor-pointer transition-colors"
          style="background: var(--c-primary); color: white;"
          :disabled="batchOperating || skillIntents.length === 0"
          @click.stop="showBatchMenu = !showBatchMenu"
        >
          <Loader2 v-if="batchOperating" :size="12" class="animate-spin" />
          {{ t("manage.batch_apply") }} ({{ actionableSelectedCount }})
        </button>
        <div
          v-if="showBatchMenu"
          class="absolute top-full right-0 mt-1 rounded-md border shadow-lg z-10 py-1 min-w-[170px]"
          style="background: var(--c-surface); border-color: var(--c-border);"
        >
          <button
            v-for="intent in skillIntents"
            :key="intent.id"
            class="flex w-full items-center justify-between gap-2 px-3 py-1.5 text-xs hover:bg-[var(--c-surface-hover)] cursor-pointer disabled:opacity-50"
            style="color: var(--c-text);"
            :disabled="batchOperating"
            @click.stop="onSkillIntentClick(intent)"
          >
            <span class="inline-flex items-center gap-1.5 min-w-0">
              <component :is="intent.icon" :size="12" class="shrink-0" />
              <span class="truncate">{{ t(intent.labelKey, { count: intent.count }) }}</span>
            </span>
            <span v-if="intent.needsConfirm" class="shrink-0 text-[11px]" style="color: var(--c-warning);">
              {{ t("manage.requires_confirm") }}
            </span>
          </button>
          <div v-if="skillIntents.length === 0" class="px-3 py-1.5 text-xs" style="color: var(--c-text-secondary);">
            {{ t("manage.no_batch_actions") }}
          </div>
        </div>
      </div>
    </div>

    <!-- 逐 agent 分组 -->
    <div
      v-if="embedded && vibeSource"
      class="mb-3 flex items-center gap-2 rounded px-2 py-1.5"
      style="background: var(--c-primary-light);"
    >
      <Package :size="13" style="color: var(--c-primary);" />
      <span class="text-xs font-medium" style="color: var(--c-text);">
        {{ t("manage.library") }}
      </span>
      <span class="text-[11px]" style="color: var(--c-primary);">
        {{ t("manage.current_library_version") }}
      </span>
      <button
        class="ml-auto w-6 h-6 inline-flex items-center justify-center rounded cursor-pointer"
        style="color: var(--c-primary);"
        :title="displayPath(vibeSource.path)"
        :aria-label="t('manage.reveal')"
        @click.stop="actions.reveal(vibeSource)"
      >
        <FolderOpen :size="12" />
      </button>
    </div>
    <div
      v-for="group in groupedStatuses"
      :key="group.label"
      class="mb-4 last:mb-0"
    >
      <div class="flex items-center gap-2 px-1 mb-1.5 text-[11px] font-semibold" :style="{ color: group.color }">
        <span class="w-1.5 h-1.5 rounded-full" :style="{ background: group.color }" />
        {{ group.label }}
        <span class="text-[10px] font-medium opacity-70">({{ group.items.length }})</span>
      </div>

      <div class="overflow-hidden rounded-lg border" style="background: var(--c-surface); border-color: var(--c-border);">
        <div
          v-for="(item, i) in group.items"
          :key="item.agent.id"
          class="flex items-center gap-2.5 px-3 py-2 transition-colors"
          :class="i > 0 ? 'border-t' : ''"
          :style="{
            borderColor: 'color-mix(in srgb, var(--c-border-subtle) 55%, transparent)',
            background: selectedAgents.has(item.agent.id) ? 'var(--c-primary-light)' : undefined,
          }"
        >
          <div class="flex items-center gap-2 min-w-0 flex-1">
            <input
              type="checkbox"
              :checked="selectedAgents.has(item.agent.id)"
              class="w-3.5 h-3.5 rounded cursor-pointer shrink-0"
              style="accent-color: var(--c-primary);"
              @click.stop="toggleAgentSelect(item.agent.id)"
            />
            <span class="text-[11px]" :style="{ color: item.statusColor }">
              {{ item.statusIcon }}
            </span>
            <span class="text-xs font-medium truncate" style="color: var(--c-text);">
              {{ item.agent.name }}
            </span>
            <span class="text-[11px] shrink-0" :style="{ color: item.statusColor }">
              {{ item.statusLabel }}
            </span>
            <template v-if="item.status === 'linked_elsewhere' && item.source?.symlink_target">
              <span
                class="text-[11px] truncate flex-1 min-w-0 cursor-help"
                style="color: var(--c-warning);"
                :title="item.source.symlink_target"
              >
                → {{ getAgentNameFromPath(item.source.symlink_target) || item.source.symlink_target.split(/[/\\]/).slice(-2, -1)[0] || t('manage.link_target_unknown') }}
              </span>
              <span class="text-[11px] shrink-0" style="color: var(--c-text-secondary);">|</span>
              <span
                class="text-[11px] shrink-0 cursor-help"
                style="color: var(--c-success);"
                :title="vibeSource?.path || ''"
              >
                → {{ t('manage.link_to_library') }}
              </span>
            </template>
            <span
              v-else-if="item.source?.symlink_target && item.status !== 'unlinked'"
              class="text-[11px] truncate flex-1 min-w-0"
              style="color: var(--c-text-secondary);"
            >
              → {{ item.source.symlink_target.split(/[/\\]/).pop() }}
            </span>
          </div>
          <button
            v-if="item.source"
            class="w-6 h-6 inline-flex items-center justify-center rounded cursor-pointer shrink-0"
            style="color: var(--c-text-secondary);"
            :title="t('manage.reveal')"
            @click.stop="actions.reveal({ path: resolveRevealPath(item.source, item.agent) })"
          >
            <FolderOpen :size="12" />
          </button>
          <button
            v-if="item.source && canDeleteAgentSource(item.source)"
            class="w-6 h-6 inline-flex items-center justify-center rounded cursor-pointer shrink-0"
            style="color: var(--c-danger);"
            :disabled="deletingAgentPath === item.source.path"
            :title="t('manage.action_delete')"
            @click.stop="requestDeleteAgentSource(item.source)"
          >
            <RefreshCw v-if="deletingAgentPath === item.source.path" :size="12" class="animate-spin" />
            <Trash2 v-else :size="12" />
          </button>

          <button
            v-if="item.action !== 'none' && (item.source || item.action === 'link') && !(item.action === 'sync_to_vibe' && skill.has_conflict)"
            class="text-[11px] px-2 py-1 rounded cursor-pointer transition-colors shrink-0 whitespace-nowrap"
            :style="actionStyle(item.action)"
            :disabled="resolvingConflict === item.agent.id"
            :title="item.action === 'sync_to_vibe' ? t('manage.sync_scope_tip', { skill: skill.name || skill.id, agent: item.agent.name }) : undefined"
            @click.stop="handleAction(item)"
          >
            {{ resolvingConflict === item.agent.id ? '...' : cellBtnLabel(item.action, item.agent.name) }}
          </button>
          <span
            v-else
            class="text-[11px] shrink-0"
            style="color: var(--c-text-secondary);"
          >
            —
          </span>
        </div>
      </div>
    </div>

    <ConfirmDialog
      v-if="pendingAgentDelete"
      :title="t('manage.action_delete')"
      :message="t('skills.delete_confirm', { name: `${skill.name || skill.id} (${sourceLabel(pendingAgentDelete)})` })"
      :confirm-text="t('skills.delete')"
      :danger="true"
      @confirm="confirmDeleteAgentSource"
      @cancel="pendingAgentDelete = null"
    />    <ConfirmDialog
      v-if="pendingOverwrite"
      :title="t('manage.overwrite_confirm_title')"
      :message="t('manage.overwrite_confirm_message', {
        skill: skill.name || skill.id,
        agent: pendingOverwrite.agent.name,
      })"
      :confirm-text="t('manage.overwrite_confirm_action')"
      :danger="true"
      @confirm="confirmPendingOverwrite"
      @cancel="cancelPendingOverwrite"
    />
    <ConfirmDialog
      v-if="pendingProjectAction"
      :title="projectConfirmTitle(pendingProjectAction.action)"
      :message="projectConfirmMessage(pendingProjectAction.status, pendingProjectAction.action)"
      :confirm-text="t('common.confirm')"
      :danger="pendingProjectAction.action === 'remove-copy' || pendingProjectAction.action === 'overwrite-library' || pendingProjectAction.action === 'update-copy'"
      :disabled="Boolean(projectBusy)"
      @confirm="runProjectAction(pendingProjectAction.status, pendingProjectAction.action)"
      @cancel="pendingProjectAction = null; importLinkMode = false"
    >
      <template v-if="pendingProjectAction.action === 'import'" #body>
        <label class="mt-2 flex items-start gap-2 text-[12px] cursor-pointer select-none" style="color: var(--c-text);">
          <input v-model="importLinkMode" type="checkbox" class="mt-0.5 w-3.5 h-3.5 rounded shrink-0" style="accent-color: var(--c-primary);" />
          <span>
            {{ t("projects.importLinkModeLabel") }}
            <span class="block text-[11px]" style="color: var(--c-text-secondary);">{{ t("projects.importLinkModeHint") }}</span>
          </span>
        </label>
      </template>
    </ConfirmDialog>
    <!-- 跨项目分发对话框：显式复选目标（默认全不选），确认列绝对路径；
         审查 P2-5：换 AppDialog 接 Esc 栈；P2-10b：分发模式单次覆盖（默认随配置） -->
    <AppDialog
      v-if="showDeployDialog"
      :title="`${t('projects.deployDialogTitle')} · ${skill.name || skill.id}`"
      size="md"
      @close="showDeployDialog = false"
    >
      <div class="space-y-3">
        <p class="text-[11px]" style="color: var(--c-text-secondary);">
          {{ t("projects.deployTargetHint") }} · {{ t("projects.copyAutoUpdateHint") }}
        </p>
        <div class="flex items-center gap-1.5 text-[11px]">
          <span style="color: var(--c-text-secondary);">{{ t("projects.deployMode") }}:</span>
          <select
            v-model="deployModeChoice"
            class="toolbar-control rounded-md px-2 py-1 text-[11px] outline-none"
            style="background: var(--c-bg); color: var(--c-text); border: 1px solid var(--c-border);"
          >
            <option :value="null">{{ t("projects.deployModeDefaultOption") }}</option>
            <option value="copy">{{ t("projects.deployModeCopy") }}</option>
            <option value="symlink">{{ t("projects.deployModeSymlink") }}</option>
          </select>
          <span
            v-if="deployModeChoice === 'symlink'"
            class="text-[10px]"
            style="color: var(--c-warning);"
            :title="t('projects.deployModeSymlinkWarning')"
          >
            {{ t("projects.deployModeSymlinkWarning") }}
          </span>
        </div>
        <div
          v-for="group in projectsStore.listTargets"
          :key="group.root"
          class="rounded-md border"
          style="border-color: var(--c-border);"
        >
          <div class="px-3 py-1.5 text-[11px] font-semibold truncate" style="color: var(--c-text); background: var(--c-surface-hover);" :title="group.root">
            {{ rootDisplayName(group.root) }}
          </div>
          <label
            v-for="t1 in group.targets"
            :key="t1.path"
            class="flex items-center gap-2 px-3 py-1.5 text-[11px] cursor-pointer hover:bg-[var(--c-surface-hover)]"
            style="color: var(--c-text);"
          >
            <input
              type="checkbox"
              class="h-3.5 w-3.5 rounded"
              style="accent-color: var(--c-primary);"
              :checked="deployTargets.has(targetKey(t1.root, t1.subdir))"
              @change="toggleDeployTarget(targetKey(t1.root, t1.subdir))"
            />
            <span class="truncate flex-1" :title="t1.path">{{ t1.subdir }}</span>
            <span v-if="!t1.exists" class="text-[10px] shrink-0" style="color: var(--c-text-tertiary);">{{ t("skills.install_subdir_will_create") }}</span>
          </label>
        </div>
      </div>
      <template #footer>
        <span class="mr-auto text-[11px]" style="color: var(--c-text-tertiary);">{{ deployTargets.size }} / {{ allProjectTargets.length }}</span>
        <button class="rounded-md px-3 py-1.5 text-[11px] cursor-pointer" style="color: var(--c-text-secondary); border: 1px solid var(--c-border);" @click="showDeployDialog = false">{{ t("common.cancel") }}</button>
        <button
          class="inline-flex items-center gap-1.5 rounded-md px-4 py-1.5 text-[11px] font-medium cursor-pointer disabled:opacity-50"
          style="background: var(--c-primary); color: white;"
          :disabled="deployTargets.size === 0 || projectBusy === 'batch-deploy'"
          @click="executeBatchDeploy"
        >
          <Loader2 v-if="projectBusy === 'batch-deploy'" :size="12" class="animate-spin" />
          {{ t("projects.actionDeploy") }} ({{ deployTargets.size }})
        </button>
      </template>
    </AppDialog>
    <ConfirmDialog
      v-if="showMultiRemoveConfirm"
      :title="t('manage.internal_conflict_keep_action')"
      :message="t('manage.internal_conflict_remove_others', { count: internalConflictRemovalSources.length })"
      :confirm-text="t('skills.delete')"
      :danger="true"
      @confirm="showMultiRemoveConfirm = false; void keepSelectedAgentCopy()"
      @cancel="showMultiRemoveConfirm = false"
    />
    <ConfirmDialog
      v-if="showIntentConfirm && pendingSkillIntent"
      :title="t(`batch.confirm_${pendingSkillIntent.id}_title`)"
      :message="t(`batch.confirm_${pendingSkillIntent.id}_msg`, { count: pendingSkillIntent.count })"
      :confirm-text="t('manage.batch_panel_execute')"
      :danger="pendingSkillIntent.id === 'unlink' || pendingSkillIntent.id === 'repair'"
      @confirm="onSkillIntentConfirm"
      @cancel="showIntentConfirm = false; pendingSkillIntent = null"
    />
  </div>
</template>

<style scoped>
/* 来源行操作按钮（统一 24px 图标按钮） */
.src-action {
  width: 24px;
  height: 24px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  border-radius: var(--radius-sm);
  transition: background 0.15s ease, color 0.15s ease;
}

.src-action:hover:not(:disabled) {
  background: var(--c-surface-hover);
}

.src-action:disabled {
  opacity: 0.6;
}
</style>
