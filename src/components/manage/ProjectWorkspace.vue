<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useAppStore } from "../../stores/app";
import { useSkillsStore } from "../../stores/skills";
import { useAgentsStore } from "../../stores/agents";
import { useProjectsStore } from "../../stores/projects";
import { useToast } from "../../composables/useToast";
import {
  getProjectStatuses,
  librarySourceFor,
  projectSourceFor,
  actionLabelKey,
} from "../../composables/useSkillProjectStatus";
import type {
  ProjectAction,
  ProjectDeploymentTarget,
  ProjectStatus,
  Skill,
} from "../../types";
import SkillDetail from "./SkillDetail.vue";
import InstallDialog from "../skills/InstallDialog.vue";
import ConfirmDialog from "../common/ConfirmDialog.vue";
import AppDialog from "../common/AppDialog.vue";

/**
 * v0.4（§7.6，D8/D9）：项目工作区——项目上下文的主界面。
 * 列表隔离（只显示该项目的技能）+ 动作隐式指向当前项目（无目标选择器）。
 * 「可从库分发」分区默认收起；批量：deploy 从分发分区勾选，import/detach/remove
 * 状态驱动；「更新副本」不做批量（D6）。
 */
const emit = defineEmits<{ (e: "back-to-global"): void }>();

const { t } = useI18n();
const appStore = useAppStore();
const skillsStore = useSkillsStore();
const agentsStore = useAgentsStore();
const projectsStore = useProjectsStore();
const toast = useToast();

const root = computed(() => appStore.scopeRoot ?? "");
const rootName = computed(() => {
  const parts = root.value.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] || root.value;
});

/** 当前项目根下的目标位置（store 缓存全量集合：含 exists=false 的「将创建」候选；
 * 解析已存在目录的消费者一律走 existingTargets） */
const rootTargets = computed(() => projectsStore.targets.filter((tg) => tg.root === root.value));
const existingTargets = computed(() => rootTargets.value.filter((tg) => tg.exists));
const primarySubdir = computed(() => {
  const def = appStore.config?.project_subdir_defaults?.[root.value];
  if (def) return def;
  if (existingTargets.value.length === 1) return existingTargets.value[0].subdir;
  return existingTargets.value.length > 0 ? existingTargets.value[0].subdir : null;
});
const deployMode = computed(() => appStore.config?.project_deploy_mode_default || "copy");

watch(
  root,
  (value) => {
    if (value && projectsStore.targets.length === 0) void projectsStore.fetchTargets(true);
  },
  { immediate: true }
);

// ── 搜索 ──
const query = ref("");
function matchesQuery(skill: Skill): boolean {
  const q = query.value.trim().toLowerCase();
  if (!q) return true;
  return (
    skill.id.toLowerCase().includes(q) ||
    skill.name.toLowerCase().includes(q) ||
    skill.description.toLowerCase().includes(q)
  );
}

// ── 项目技能行：仅保留该项目根下真实存在的副本/链接 ──
interface WorkspaceRow {
  skill: Skill;
  statuses: ProjectStatus[]; // 只含该项目根下、非 not-deployed 的状态
}
const projectRows = computed<WorkspaceRow[]>(() => {
  const rows: WorkspaceRow[] = [];
  for (const skill of skillsStore.skills) {
    if (!matchesQuery(skill)) continue;
    const statuses = getProjectStatuses(skill, rootTargets.value).filter(
      (st) => st.state !== "not-deployed"
    );
    if (statuses.length > 0) rows.push({ skill, statuses });
  }
  rows.sort((a, b) => a.skill.name.localeCompare(b.skill.name, "zh"));
  return rows;
});

/** 技能是否在当前项目根有来源（双通道：from 精确 + 目标 path 前缀） */
function hasProjectSourceUnderRoot(skill: Skill): boolean {
  const marker = `project:${root.value}`;
  return skill.sources.some(
    (s) =>
      (s.source_kind === "project" && s.from === marker) ||
      rootTargets.value.some((tg) => projectSourceFor(skill, tg) !== undefined)
  );
}

/** 可从库分发：库有、本项目根任何子目录都没有的技能 */
const deployableSkills = computed<Skill[]>(() =>
  skillsStore.skills
    .filter((skill) => !!librarySourceFor(skill) && !hasProjectSourceUnderRoot(skill))
    .filter(matchesQuery)
    .sort((a, b) => a.name.localeCompare(b.name, "zh"))
);

const deployableOpen = ref(false);
const selectedProject = ref<Set<string>>(new Set());
const selectedDeploy = ref<Set<string>>(new Set());
const busy = ref(false);
const expandedSkillId = ref<string | null>(null);
const showInstall = ref(false);

// ── 子目录解析（§7.6：同名所在目录 > 唯一已存在 > project_subdir_defaults） ──
function resolveTargetFor(skillId: string, _action: "deploy" | "import" | "detach" | "remove"): ProjectDeploymentTarget | null {
  const skill = skillsStore.skills.find((s) => s.id === skillId);
  if (!skill) return null;
  // ① 同名技能已存在于某子目录：动作就在该位置发生
  for (const tg of rootTargets.value) {
    if (tg.exists && projectSourceFor(skill, tg)) return { root: root.value, subdir: tg.subdir };
  }
  // ②③ 分发/导入落点：默认子目录
  if (!primarySubdir.value) return null;
  return { root: root.value, subdir: primarySubdir.value };
}

// 子目录待选弹窗（解析不出时让用户选一次并记忆）
const subdirPickerOpen = ref(false);

const subdirPickerIntent = ref<{ skillIds: string[]; action: "deploy" | "import" | "detach" | "remove" } | null>(null);
/** 记忆默认子目录：经 projects store 的 setSubdirDefault（M3-D 契约）；
 *  action 缺席时静默跳过（本次选择仍生效，不打断操作） */
async function rememberSubdir(subdir: string) {
  const anyStore = projectsStore as unknown as {
    setSubdirDefault?: (r: string, s: string) => Promise<void>;
  };
  if (typeof anyStore.setSubdirDefault === "function") {
    try {
      await anyStore.setSubdirDefault(root.value, subdir);
    } catch {
      // 记忆失败不阻塞操作本身
    }
  }
}

function chooseSubdir(subdir: string) {
  subdirPickerOpen.value = false;
  void rememberSubdir(subdir);
  const intent = subdirPickerIntent.value;
  subdirPickerIntent.value = null;
  if (intent) runBatch(intent.skillIds, intent.action, subdir);
}

// ── 确认弹窗状态 ──
type PendingKind = "update-copy" | "remove-copy" | "overwrite-library" | "import";
const pendingAction = ref<{
  kind: PendingKind;
  skillId: string;
  skillName: string;
  target: ProjectDeploymentTarget;
  path: string;
  isLink: boolean;
} | null>(null);

function statusStyle(st: ProjectStatus): Record<string, string> {
  switch (st.state) {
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

async function runActionOnTarget(
  skillId: string,
  action: ProjectAction,
  target: ProjectDeploymentTarget,
  opts: { force?: boolean; linkMode?: boolean } = {}
): Promise<{ warning?: string; idempotent?: boolean }> {
  const projects = useProjectsStore();
  if (action === "deploy" || action === "update-copy") {
    const report = await projects.syncLibraryToProject(skillId, target, opts);
    return { warning: report.warning ?? undefined, idempotent: report.idempotent };
  }
  if (action === "import" || action === "overwrite-library") {
    await projects.adoptProjectToLibrary(skillId, target, opts);
    return {};
  }
  if (action === "detach") {
    await projects.detachProjectLink(skillId, target);
    return {};
  }
  await projects.batchProjectAction(skillId, [target], "remove");
  return {};
}

function onRowAction(row: WorkspaceRow, st: ProjectStatus, action: ProjectAction) {
  if (busy.value) return;
  const target: ProjectDeploymentTarget = { root: st.target.root, subdir: st.target.subdir };
  const skillName = row.skill.name || row.skill.id;
  const path = st.source?.path ?? st.target.path;
  const isLink = !!st.source?.is_symlink;
  if (action === "update-copy" || action === "remove-copy" || action === "overwrite-library" || action === "import") {
    pendingAction.value = { kind: action, skillId: row.skill.id, skillName, target, path, isLink };
    return;
  }
  // detach 直接执行（目标=该状态所在子目录，不走 primarySubdir 解析）
  busy.value = true;
  void (async () => {
    try {
      await runActionOnTarget(row.skill.id, action, target);
      toast.show(t("projects.detachSuccess", { name: `${rootName.value}/${target.subdir}` }), "success");
    } catch (e: unknown) {
      toast.show(String(e), "error");
    } finally {
      busy.value = false;
    }
  })();
}

async function runBatch(skillIds: string[], action: "deploy" | "import" | "detach" | "remove", subdir?: string) {
  if (busy.value) return;
  // 无显式 subdir 时先解析；解析失败弹选择器
  if (!subdir) {
    if (!primarySubdir.value) {
      // 多技能批量：统一让用户选一次并记忆；单技能：按该技能已存在位置优先
      if (skillIds.length === 1) {
        const t1 = resolveTargetFor(skillIds[0], action);
        if (t1) subdir = t1.subdir;
      }
      if (!subdir) {
        subdirPickerIntent.value = { skillIds, action };
        subdirPickerOpen.value = true;
        return;
      }
    } else {
      subdir = primarySubdir.value;
    }
  }
  busy.value = true;
  let done = 0;
  const errors: string[] = [];
  for (const id of skillIds) {
    // P2-2：remove 意图展开为「技能 × 该根下全部命中位置」（多子目录双副本时
    // 只删首个位置会漏删且计数虚报）；其余动作按解析规则单目标执行
    const targets: ProjectDeploymentTarget[] =
      action === "remove"
        ? (() => {
            const skill = skillsStore.skills.find((s) => s.id === id);
            if (!skill) return [];
            return getProjectStatuses(skill, rootTargets.value)
              .filter((st) => st.state !== "not-deployed")
              .map((st) => ({ root: root.value, subdir: st.target.subdir }));
          })()
        : [
            action === "deploy"
              ? { root: root.value, subdir }
              : resolveTargetFor(id, action) ?? { root: root.value, subdir },
          ];
    for (const target of targets) {
      try {
        const opts = action === "deploy" ? { force: false } : {};
        const out = await runActionOnTarget(id, action as ProjectAction, target, opts);
        if (out.warning) errors.push(`${id}/${target.subdir}: ${out.warning}`);
        done += 1;
      } catch (e: unknown) {
        errors.push(`${id}/${target.subdir}: ${String(e)}`);
      }
    }
  }
  busy.value = false;
  selectedProject.value = new Set();
  selectedDeploy.value = new Set();
  if (errors.length > 0) {
    toast.show(`${t("projects.batchDone", { count: done })} · ${errors.join(" | ")}`, "warning");
  } else {
    toast.show(t("projects.batchDone", { count: done }), "success");
  }
}

async function confirmPending() {
  const p = pendingAction.value;
  if (!p) return;
  pendingAction.value = null;
  busy.value = true;
  try {
    if (p.kind === "update-copy") {
      const out = await runActionOnTarget(p.skillId, "update-copy", p.target, { force: true });
      toast.show(
        out.idempotent
          ? t("projects.deployIdempotent", { name: `${rootName.value}/${p.target.subdir}` })
          : t("projects.updateCopySuccess", { name: `${rootName.value}/${p.target.subdir}` }),
        out.idempotent ? "info" : "success"
      );
      if (out.warning) toast.show(t("projects.deployWarning", { warning: out.warning }), "warning");
    } else if (p.kind === "import") {
      await runActionOnTarget(p.skillId, "import", p.target);
      toast.show(t("projects.importSuccess", { name: p.skillName }), "success");
    } else if (p.kind === "overwrite-library") {
      await runActionOnTarget(p.skillId, "overwrite-library", p.target, { force: true });
      toast.show(t("projects.overwriteLibrarySuccess", { name: p.skillName }), "success");
    } else if (p.kind === "remove-copy") {
      await runActionOnTarget(p.skillId, "remove-copy", p.target);
      toast.show(t("projects.removeCopySuccess", { name: `${rootName.value}/${p.target.subdir}` }), "success");
    }
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    busy.value = false;
  }
}

function pendingMessage(): string {
  const p = pendingAction.value;
  if (!p) return "";
  if (p.kind === "import") {
    return `${t("projects.importKeepFilesHint")}\n${t("projects.copyAutoUpdateHint")}`;
  }
  if (p.kind === "update-copy") {
    return t("projects.confirmUpdateCopy", { skill: p.skillName, name: `${rootName.value}/${p.target.subdir}` });
  }
  if (p.kind === "overwrite-library") {
    return `${t("projects.confirmOverwriteLibrary", { skill: p.skillName, path: p.path })}\n${t("projects.confirmOverwriteLibraryForceHint")}`;
  }
  return p.isLink
    ? t("projects.confirmRemoveCopyLink", { skill: p.skillName, path: p.path })
    : t("projects.confirmRemoveCopy", { skill: p.skillName, path: p.path });
}

// ── 状态驱动批量意图 ──
interface Intent {
  id: "import" | "detach" | "remove";
  count: number;
  labelKey: string;
}
const projectIntents = computed<Intent[]>(() => {
  const importIds = new Set<string>();
  const detachIds = new Set<string>();
  const removeIds = new Set<string>();
  for (const row of projectRows.value) {
    if (!selectedProject.value.has(row.skill.id)) continue;
    for (const st of row.statuses) {
      const acts = st.actions;
      if (st.state === "project-only" && acts.includes("import")) importIds.add(row.skill.id);
      if (st.state === "linked" && acts.includes("detach")) detachIds.add(row.skill.id);
      removeIds.add(row.skill.id);
    }
  }
  const out: Intent[] = [];
  if (importIds.size > 0) out.push({ id: "import", count: importIds.size, labelKey: "projects.actionImport" });
  if (detachIds.size > 0) out.push({ id: "detach", count: detachIds.size, labelKey: "projects.actionDetach" });
  if (removeIds.size > 0) out.push({ id: "remove", count: removeIds.size, labelKey: "projects.actionRemoveCopy" });
  return out;
});
const batchImportIds = computed(() =>
  [...selectedProject.value].filter((id) =>
    projectRows.value.some((r) => r.skill.id === id && r.statuses.some((s) => s.state === "project-only"))
  )
);
const batchDetachIds = computed(() =>
  [...selectedProject.value].filter((id) =>
    projectRows.value.some((r) => r.skill.id === id && r.statuses.some((s) => s.state === "linked"))
  )
);
const pendingBatchRemove = ref(false);

function toggle(set: Set<string>, id: string): Set<string> {
  const next = new Set(set);
  if (next.has(id)) next.delete(id);
  else next.add(id);
  return next;
}

function displayPath(p: string): string {
  return p.replace(/\\/g, "/");
}
</script>

<template>
  <div class="space-y-4">
    <!-- 工作区头部（§7.6）：项目路径 + 子目录概览 + 默认分发设置 + 分发模式 -->
    <section class="workspace-panel !p-3 space-y-2">
      <div class="flex flex-wrap items-center gap-2">
        <button
          type="button"
          class="inline-flex items-center gap-1 rounded-md border px-2 py-1 text-[11px] cursor-pointer"
          style="border-color: var(--c-border); color: var(--c-text-secondary); background: var(--c-surface);"
          @click="emit('back-to-global')"
        >
          <Globe :size="12" />
          {{ t("projects.global") }}
        </button>
        <h2 class="text-sm font-semibold truncate" style="color: var(--c-text-strong);" :title="root">
          {{ t("projects.workspaceTitle", { name: rootName }) }}
        </h2>
        <span class="num rounded-full px-2 py-0.5 text-xs" style="background: var(--c-primary-light); color: var(--c-primary);">
          {{ projectRows.length }}
        </span>
      </div>
      <div class="path-label truncate text-[11px]" :title="root">{{ displayPath(root) }}</div>

      <div class="flex flex-wrap items-center gap-1.5 text-[11px]">
        <span style="color: var(--c-text-tertiary);">{{ t("projects.subdirDefault") }}:</span>
        <button
          v-for="tg in rootTargets"
          :key="tg.subdir"
          type="button"
          class="rounded-full px-2 py-0.5 cursor-pointer transition-colors"
          :style="
            tg.subdir === primarySubdir
              ? { background: 'var(--c-primary)', color: 'white' }
              : { background: 'var(--c-surface-hover)', color: 'var(--c-text-secondary)' }
          "
          :title="tg.exists ? t('projects.skillCount', { count: tg.skill_count }) : t('skills.install_subdir_will_create')"
          @click="rememberSubdir(tg.subdir)"
        >
          {{ tg.subdir }}
          <span v-if="tg.exists" class="opacity-70">({{ tg.skill_count }})</span>
          <span v-else class="opacity-60">·</span>
        </button>
        <span
          class="ml-auto rounded-full px-2 py-0.5"
          style="background: var(--c-surface-hover); color: var(--c-text-secondary);"
          :title="deployMode === 'symlink' ? t('settings.project_deploy_mode_no_junction') : t('projects.copyAutoUpdateHint')"
        >
          {{ t(deployMode === "symlink" ? "projects.deployModeSymlink" : "projects.deployModeCopy") }}
        </span>
        <!-- 审查 P2-4：项目上下文内安装入口（InstallDialog 预选当前项目） -->
        <button
          type="button"
          class="inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-[11px] font-medium cursor-pointer"
          style="background: var(--c-primary); color: white;"
          @click="showInstall = true"
        >
          <Plus :size="12" />
          {{ t("skills.install") }}
        </button>
      </div>
    </section>
    <InstallDialog v-if="showInstall" @close="showInstall = false" />

    <!-- 搜索 -->
    <div class="relative">
      <Search :size="14" class="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2" style="color: var(--c-text-secondary);" />
      <input
        v-model="query"
        :placeholder="t('skills.search')"
        class="toolbar-control w-full rounded-md py-2 pl-9 pr-3 text-xs outline-none"
      />
    </div>

    <!-- 本项目的技能 -->
    <section>
      <div class="flex items-center gap-2 mb-2">
        <h3 class="text-xs font-semibold" style="color: var(--c-text);">{{ t("projects.workspace") }}</h3>
        <span class="text-[11px]" style="color: var(--c-text-tertiary);">({{ projectRows.length }})</span>
        <div v-if="projectIntents.length > 0" class="ml-auto flex items-center gap-2">
          <button
            v-for="intent in projectIntents"
            :key="intent.id"
            type="button"
            class="inline-flex items-center gap-1 rounded-md px-2.5 py-1 text-[11px] font-medium cursor-pointer disabled:opacity-50"
            :style="
              intent.id === 'remove'
                ? { background: 'var(--c-warning-light)', color: 'var(--c-warning)' }
                : { background: 'var(--c-primary-light)', color: 'var(--c-primary)' }
            "
            :disabled="busy"
            @click="intent.id === 'remove' ? (pendingBatchRemove = true) : runBatch(intent.id === 'import' ? batchImportIds : batchDetachIds, intent.id)"
          >
            <component :is="intent.id === 'import' ? 'Package' : intent.id === 'detach' ? 'Link2Off' : 'Trash2'" :size="12" />
            {{ t(intent.labelKey) }} ({{ intent.count }})
          </button>
        </div>
      </div>

      <div v-if="projectRows.length === 0" class="rounded-lg border px-3 py-4 text-[12px]" style="background: var(--c-surface); border-color: var(--c-border); color: var(--c-text-secondary);">
        {{ t("projects.noneForSkill") }}
      </div>

      <div v-else class="space-y-2">
        <div
          v-for="row in projectRows"
          :key="row.skill.id"
          class="overflow-hidden rounded-lg border"
          style="background: var(--c-surface); border-color: var(--c-border);"
        >
          <div class="flex items-center gap-2.5 px-3 py-2">
            <input
              type="checkbox"
              :checked="selectedProject.has(row.skill.id)"
              class="h-3.5 w-3.5 shrink-0 cursor-pointer rounded"
              style="accent-color: var(--c-primary);"
              @click.stop="selectedProject = toggle(selectedProject, row.skill.id)"
            />
            <button type="button" class="min-w-0 flex-1 text-left cursor-pointer" @click="expandedSkillId = expandedSkillId === row.skill.id ? null : row.skill.id">
              <span class="flex flex-wrap items-center gap-1.5">
                <span class="text-xs font-medium truncate" style="color: var(--c-text);">{{ row.skill.name || row.skill.id }}</span>
                <span
                  v-for="st in row.statuses"
                  :key="st.target.path"
                  class="text-[10px] px-1.5 py-0.5 rounded shrink-0"
                  :style="statusStyle(st)"
                  :title="t(st.tooltipKey)"
                >
                  {{ st.target.subdir }} · {{ t(st.labelKey) }}
                </span>
              </span>
              <span class="block truncate text-[11px]" style="color: var(--c-text-secondary);">{{ row.skill.description }}</span>
            </button>
            <span class="ml-auto flex shrink-0 items-center gap-1">
              <template v-for="st in row.statuses" :key="'a-' + st.target.path">
                <!-- remove-copy 仅 match 态露出（其余状态在状态机里有专属动作，避免一行双删除） -->
                <button
                  v-if="st.state === 'match' && st.source && !st.source.is_symlink"
                  type="button"
                  class="src-action"
                  style="color: var(--c-danger);"
                  :title="t('projects.actionRemoveCopy')"
                  :disabled="busy"
                  @click.stop="onRowAction(row, st, 'remove-copy')"
                >
                  <Trash2 :size="12" />
                </button>
                <button
                  v-for="act in st.actions.filter((a) => a !== 'remove-copy')"
                  :key="act"
                  type="button"
                  class="text-[11px] px-2 py-1 rounded cursor-pointer transition-colors shrink-0 whitespace-nowrap disabled:opacity-50"
                  :style="
                    act === 'overwrite-library'
                      ? { background: 'var(--c-warning-light)', color: 'var(--c-warning)' }
                      : { background: 'var(--c-primary)', color: 'white' }
                  "
                  :disabled="busy"
                  @click.stop="onRowAction(row, st, act)"
                >
                  {{ t(actionLabelKey(act)) }}
                </button>
              </template>
              <ChevronRight
                :size="14"
                class="shrink-0 cursor-pointer transition-transform"
                :class="{ 'rotate-90': expandedSkillId === row.skill.id }"
                style="color: var(--c-text-tertiary);"
                @click="expandedSkillId = expandedSkillId === row.skill.id ? null : row.skill.id"
              />
            </span>
          </div>
          <div v-if="expandedSkillId === row.skill.id" class="border-t px-3 pb-2" style="border-color: var(--c-border);">
            <SkillDetail :skill="row.skill" :agents="agentsStore.agents" embedded />
          </div>
        </div>
      </div>
    </section>

    <!-- 可从库分发（可折叠，默认收起；上下文即目标，无选择器） -->
    <section
      v-if="deployableSkills.length > 0"
      class="overflow-hidden rounded-lg border"
      style="background: var(--c-surface); border-color: var(--c-border);"
    >
      <button
        type="button"
        class="flex w-full items-center gap-2 px-3 py-2 text-left cursor-pointer"
        @click="deployableOpen = !deployableOpen"
      >
        <ChevronRight :size="13" class="transition-transform" :style="{ transform: deployableOpen ? 'rotate(90deg)' : 'rotate(0deg)', color: 'var(--c-text-secondary)' }" />
        <DownloadCloud :size="13" style="color: var(--c-primary);" />
        <span class="text-xs font-medium" style="color: var(--c-text);">{{ t("projects.deployTo") }}</span>
        <span class="text-[11px]" style="color: var(--c-text-tertiary);">({{ deployableSkills.length }})</span>
        <span v-if="selectedDeploy.size > 0" class="text-[10px] ml-auto rounded-full px-1.5" style="background: var(--c-primary-light); color: var(--c-primary);">
          {{ t("projects.batchDone", { count: selectedDeploy.size }) }}
        </span>
      </button>
      <div v-if="deployableOpen" class="border-t" style="border-color: var(--c-border);">
        <div class="max-h-72 overflow-y-auto">
          <div
            v-for="skill in deployableSkills"
            :key="skill.id"
            class="flex items-center gap-2.5 px-3 py-1.5 hover:bg-[var(--c-surface-hover)]"
          >
            <input
              type="checkbox"
              :checked="selectedDeploy.has(skill.id)"
              class="h-3.5 w-3.5 shrink-0 cursor-pointer rounded"
              style="accent-color: var(--c-primary);"
              @click.stop="selectedDeploy = toggle(selectedDeploy, skill.id)"
            />
            <span class="text-xs truncate" style="color: var(--c-text);">{{ skill.name || skill.id }}</span>
            <span class="text-[11px] truncate flex-1" style="color: var(--c-text-secondary);">{{ skill.description }}</span>
            <button
              type="button"
              class="text-[11px] px-2 py-0.5 rounded shrink-0 cursor-pointer disabled:opacity-50"
              style="background: var(--c-primary); color: white;"
              :disabled="busy"
              @click.stop="runBatch([skill.id], 'deploy')"
            >
              {{ t("projects.actionDeploy") }}
            </button>
          </div>
        </div>
        <div class="flex items-center gap-2 px-3 py-2 border-t" style="border-color: var(--c-border);">
          <span class="text-[11px]" style="color: var(--c-text-tertiary);">
            {{ t("projects.sectionHint") }}
          </span>
          <button
            type="button"
            class="ml-auto inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-[11px] font-medium cursor-pointer disabled:opacity-50"
            style="background: var(--c-primary); color: white;"
            :disabled="busy || selectedDeploy.size === 0"
            @click="runBatch([...selectedDeploy], 'deploy')"
          >
            <Loader2 v-if="busy" :size="12" class="animate-spin" />
            <DownloadCloud v-else :size="12" />
            {{ t("projects.deployToProjects") }} ({{ selectedDeploy.size }})
          </button>
        </div>
      </div>
    </section>

    <!-- 确认弹窗：更新副本 / 并入库 / 覆盖库 / 移除副本 / 批量移除 -->
    <ConfirmDialog
      v-if="pendingAction"
      :title="t(actionLabelKey(pendingAction.kind))"
      :message="pendingMessage()"
      :confirm-text="t('common.confirm')"
      :danger="pendingAction.kind === 'remove-copy' || pendingAction.kind === 'overwrite-library' || pendingAction.kind === 'update-copy'"
      :disabled="busy"
      @confirm="confirmPending"
      @cancel="pendingAction = null"
    />
    <ConfirmDialog
      v-if="pendingBatchRemove"
      :title="t('projects.actionRemoveCopy')"
      :message="t('projects.batchRemoveConfirm', { count: selectedProject.size, name: rootName })"
      :confirm-text="t('common.confirm')"
      :danger="true"
      :disabled="busy"
      @confirm="pendingBatchRemove = false; runBatch([...selectedProject], 'remove')"
      @cancel="pendingBatchRemove = false"
    />

    <!-- 子目录选择器（解析不出默认落点时让用户选一次并记忆，§7.6；
         审查 P2-5：AppDialog 自带 Esc 栈 + 焦点陷阱，v-if 挂载使栈时序正确） -->
    <AppDialog
      v-if="subdirPickerOpen"
      :title="t('projects.pickSubdirOnce')"
      size="sm"
      @close="subdirPickerOpen = false; subdirPickerIntent = null"
    >
      <div class="space-y-2">
        <button
          v-for="tg in rootTargets"
          :key="tg.subdir"
          type="button"
          class="flex w-full items-center gap-2 rounded-md border px-3 py-2 text-left text-xs cursor-pointer hover:bg-[var(--c-surface-hover)]"
          style="border-color: var(--c-border); color: var(--c-text);"
          @click="chooseSubdir(tg.subdir)"
        >
          <Folder :size="13" style="color: var(--c-text-secondary);" />
          <span class="flex-1">{{ tg.subdir }}</span>
          <span v-if="tg.exists" class="text-[10px]" style="color: var(--c-success);">{{ t("projects.skillCount", { count: tg.skill_count }) }}</span>
          <span v-else class="text-[10px]" style="color: var(--c-text-tertiary);">{{ t("skills.install_subdir_will_create") }}</span>
        </button>
      </div>
    </AppDialog>
  </div>
</template>

<style scoped>
.path-label {
  font-size: 10px;
  color: var(--c-text-tertiary);
  font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
}
.src-action {
  width: 22px;
  height: 22px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  border-radius: var(--radius-sm);
}
</style>
