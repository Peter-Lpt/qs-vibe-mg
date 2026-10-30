<script setup lang="ts">
import { computed, ref, watch, type Component } from "vue";
import { useI18n } from "vue-i18n";
import { Link2, Unlink, Package, Download, Trash2, Undo2, Redo2, Info, Send, RefreshCw, FolderInput, FolderX, CircleHelp } from "@lucide/vue";
import { useHistoryStore } from "../../stores/history";
import { useSkillsStore } from "../../stores/skills";
import { useAgentsStore } from "../../stores/agents";
import { useToast } from "../../composables/useToast";
import type { HistoryEntry } from "../../types";
import ConfirmDialog from "../common/ConfirmDialog.vue";
import EmptyState from "../common/EmptyState.vue";
import SkeletonCard from "../common/SkeletonCard.vue";

const { t, te } = useI18n();
const historyStore = useHistoryStore();
const skillsStore = useSkillsStore();
const agentsStore = useAgentsStore();
const toast = useToast();

const currentPage = ref(1);
const pageSize = 20;

const actionTypes = [
  { value: "", labelKey: "history.filter_all" },
  { value: "install", labelKey: "history.filter_install" },
  { value: "delete", labelKey: "history.filter_delete" },
  { value: "link", labelKey: "history.filter_link" },
  { value: "unlink", labelKey: "history.filter_unlink" },
  { value: "detach_keep_local_copy", labelKey: "history.filter_detach_keep_local_copy" },
  { value: "batch_link", labelKey: "history.filter_batch_link" },
  { value: "batch_unlink", labelKey: "history.filter_batch_unlink" },
  // v0.4 M3：项目操作变体——复用 action_* 标签键（filter_* 新键缺失会漏原始 key，属事故）
  { value: "delete_project_source", labelKey: "history.action_delete_project_source" },
  { value: "install_to_project", labelKey: "history.action_install_to_project" },
  { value: "update_project_copy", labelKey: "history.action_update_project_copy" },
  { value: "import_project_linked", labelKey: "history.action_import_project_linked" },
  { value: "unknown", labelKey: "history.action_unknown" },
];

const totalPages = computed(() =>
  Math.max(1, Math.ceil(historyStore.filteredEntries.length / pageSize))
);

const pagedEntries = computed(() => {
  const start = (currentPage.value - 1) * pageSize;
  return historyStore.filteredEntries.slice(start, start + pageSize);
});

// 按天分组（展示层）：今天 / 昨天 / 更早 —— 只作用于当前页，分页与筛选逻辑不变
type HistoryGroupKey = "today" | "yesterday" | "earlier";

function getDayKey(ts: string): HistoryGroupKey {
  const now = new Date();
  const todayStart = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const yesterdayStart = new Date(todayStart);
  yesterdayStart.setDate(yesterdayStart.getDate() - 1);

  const date = new Date(ts);
  const dayStart = new Date(date.getFullYear(), date.getMonth(), date.getDate());

  if (dayStart.getTime() === todayStart.getTime()) return "today";
  if (dayStart.getTime() === yesterdayStart.getTime()) return "yesterday";
  return "earlier";
}

const groupedEntries = computed(() => {
  const groups: { key: HistoryGroupKey; entries: HistoryEntry[] }[] = [];
  for (const entry of pagedEntries.value) {
    const key = getDayKey(entry.timestamp);
    const group = groups.find((g) => g.key === key);
    if (group) {
      group.entries.push(entry);
    } else {
      groups.push({ key, entries: [entry] });
    }
  }
  return groups;
});

watch(
  [() => historyStore.searchQuery, () => historyStore.actionFilter],
  () => {
    currentPage.value = 1;
  }
);

// 当条目数减少时，确保当前页不超出范围
watch(
  () => historyStore.filteredEntries.length,
  () => {
    if (currentPage.value > totalPages.value) {
      currentPage.value = totalPages.value;
    }
  }
);

function formatTime(ts: string): string {
  try {
    const date = new Date(ts);
    const dateStr = date.toLocaleDateString();
    const timeStr = date.toLocaleTimeString();
    return `${dateStr} ${timeStr}`;
  } catch {
    return ts;
  }
}

// —— v0.4 M3：项目操作标签与目标展示辅助（缺键以人写串兜底，绝不外泄 i18n 原始 key）——

/** 动作字符串的兜底展示名：下划线转空格（如 delete_project_source → "delete project source"） */
function humanizeAction(action: string): string {
  return action.replace(/_/g, " ");
}

/** 动作标签：优先 history.action_<action>；键缺失时回退人写串（评审 P2-6/P2-7） */
function actionLabel(action: string): string {
  const key = `history.action_${action}`;
  return te(key) ? t(key) : humanizeAction(action);
}

/** 过滤下拉选项标签：labelKey 缺失时以 value 的人写串兜底 */
function filterOptionLabel(at: { value: string; labelKey: string }): string {
  if (te(at.labelKey)) return t(at.labelKey);
  return at.value ? humanizeAction(at.value) : t(at.labelKey);
}

/** target_root 的目录名：按 / 或 \ 拆分取最后一段（兼容 Windows 盘符与尾分隔符） */
function pathBasename(p: string): string {
  const parts = p.split(/[/\\]+/).filter((s) => s.length > 0);
  return parts.length > 0 ? parts[parts.length - 1] : p;
}

/** 条目是否带项目目标（target_root 非空） */
function hasTarget(entry: { target_root?: string | null }): boolean {
  return Boolean(entry.target_root && entry.target_root.trim());
}

/** 友好目标名：{root 目录名}/{subdir}；无 target_root 返回空串 */
function targetDisplayName(entry: {
  target_root?: string | null;
  target_subdir?: string | null;
}): string {
  const root = (entry.target_root || "").trim();
  if (!root) return "";
  const subdir = (entry.target_subdir || "").trim().replace(/^[/\\]+/, "");
  const base = pathBasename(root);
  return subdir ? `${base}/${subdir}` : base;
}

/** 摘要行正文：技能名 + （有项目目标时）→ 友好目标名——纯数据组合，不依赖新 i18n 键 */
function skillFlowText(entry: {
  skill_id: string;
  target_root?: string | null;
  target_subdir?: string | null;
}): string {
  const target = targetDisplayName(entry);
  return target ? `${entry.skill_id} → ${target}` : entry.skill_id;
}

function getActionLabel(entry: HistoryEntry): string {
  const skill = entry.skill_id;
  // agent 名位置：无 agent_id 但有项目目标时以友好目标名兜底，不渲染空白/“null”
  const agent = entry.agent_id || (hasTarget(entry) ? targetDisplayName(entry) : "");
  const mode = entry.mode || "symlink";

  switch (entry.action) {
    case "link":
      if (mode === "replace_with_library") {
        return t("history.replaced_with_library", { skill, agent });
      }
      return t("history.linked", { skill, agent, mode });
    case "unlink":
      return t("history.unlinked", { skill, agent });
    case "detach_keep_local_copy":
      return t("history.detached_keep_local_copy", { skill, agent });
    case "install":
      return t("history.installed", { skill });
    case "delete":
      return t("history.deleted", { skill });
    case "batch_link":
      return t("history.batch_linked", {
        count: skill.split(",").length,
        agent,
      });
    case "batch_unlink":
      return t("history.batch_unlinked", {
        count: skill.split(",").length,
        agent,
      });
    // v0.4 M3：项目操作——agent_id 恒 null，目标由 target_* 承载；摘要为 技能 → 友好目标名
    case "install_to_project":
    case "update_project_copy":
    case "import_project_linked":
    case "delete_project_source":
    case "unknown":
      return skillFlowText(entry);
    default:
      // 未知动作容错：不再裸展示动作串（动作名已由徽标列兜底展示）
      return skillFlowText(entry);
  }
}

function getActionIcon(action: string): Component {
  switch (action) {
    case "link":
    case "batch_link":
      return Link2;
    case "unlink":
    case "batch_unlink":
      return Unlink;
    case "detach_keep_local_copy":
      return Package;
    case "install":
      return Download;
    case "delete":
      return Trash2;
    // v0.4 M3：项目操作图标
    case "install_to_project":
      return Send;
    case "update_project_copy":
      return RefreshCw;
    case "import_project_linked":
      return FolderInput;
    case "delete_project_source":
      return FolderX;
    case "unknown":
      return CircleHelp;
    default:
      return Info;
  }
}

function getActionColor(action: string): string {
  switch (action) {
    case "link":
    case "batch_link":
      return "var(--c-primary)";
    case "unlink":
    case "batch_unlink":
      return "var(--c-warning)";
    case "detach_keep_local_copy":
      return "var(--c-warning)";
    case "install":
      return "var(--c-success)";
    case "delete":
      return "var(--c-danger)";
    // v0.4 M3：项目操作配色（分发/并入 primary，副本更新 warning，删项目来源 danger）
    case "install_to_project":
    case "import_project_linked":
      return "var(--c-primary)";
    case "update_project_copy":
      return "var(--c-warning)";
    case "delete_project_source":
      return "var(--c-danger)";
    case "unknown":
      return "var(--c-text-tertiary)";
    default:
      return "var(--c-text-secondary)";
  }
}

// v0.4 M3：项目部署类动作为 undo-only——后端 redo 直接报中文「不可重做」错误
const UNDO_ONLY_ACTIONS = new Set([
  "install_to_project",
  "update_project_copy",
  "import_project_linked",
]);

function isUndoOnlyAction(action: string): boolean {
  return UNDO_ONLY_ACTIONS.has(action);
}

function canUndoEntry(entry: { id: string; undone: boolean }): boolean {
  return !entry.undone && historyStore.latestUndoableId === entry.id;
}

function canRedoEntry(entry: HistoryEntry): boolean {
  return (
    entry.undone &&
    historyStore.latestRedoableId === entry.id &&
    !isUndoOnlyAction(entry.action)
  );
}

/** undo-only 条目撤销后位于重做堆栈顶：展示禁用态 redo 按钮（外观禁用，点击仍透传后端「不可重做」错误到 toast，不静默） */
function isUndoOnlyRedoTop(entry: HistoryEntry): boolean {
  return (
    entry.undone &&
    historyStore.latestRedoableId === entry.id &&
    isUndoOnlyAction(entry.action)
  );
}

// 行内撤销/重做连点会重复回放同一快照（后端按 id 幂等性有限），忙碌期直接忽略
const entryBusy = ref<string | null>(null);

async function handleEntryUndo(entryId: string) {
  if (entryBusy.value) return;
  entryBusy.value = entryId;
  try {
    await historyStore.undoById(entryId);
    // canUndo/canRedo 已改为 computed，无需手动同步；undo 可能摘除 agent 链接，双刷
    await Promise.all([
      skillsStore.fetchSkills(),
      agentsStore.fetchAgents(),
    ]);
    toast.show(t("history.undo_success"), "success");
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    entryBusy.value = null;
  }
}

async function handleEntryRedo(entryId: string) {
  if (entryBusy.value) return;
  entryBusy.value = entryId;
  try {
    await historyStore.redoById(entryId);
    await Promise.all([
      skillsStore.fetchSkills(),
      agentsStore.fetchAgents(),
    ]);
    toast.show(t("history.redo_success"), "success");
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    entryBusy.value = null;
  }
}

const showClearConfirm = ref(false);

async function handleClearHistory() {
  try {
    await historyStore.clearHistory();
    await skillsStore.fetchSkills();
    showClearConfirm.value = false;
    toast.show(t("history.clear_success"), "success");
  } catch (e: unknown) {
    toast.show(String(e), "error");
  }
}
</script>

<template>
  <div>
    <!-- 标题行 -->
    <div class="flex items-center justify-between mb-5">
      <h2 class="text-base font-semibold" style="color: var(--c-text);">
        {{ t('history.tab_title') }}
      </h2>
      <button
        v-if="historyStore.entries.length > 0"
        class="flex items-center gap-1 px-3 py-1.5 text-xs rounded-md border cursor-pointer transition-colors hover:opacity-80"
        style="border-color: var(--c-border); color: var(--c-text-secondary); background: var(--c-surface);"
        @click="showClearConfirm = true"
      >
        <Trash2 :size="14" class="shrink-0" />
        {{ t('history.clear') }}
      </button>
    </div>

    <!-- 搜索+过滤工具栏 -->
    <div class="flex items-center gap-3 mb-4">
      <input
        v-model="historyStore.searchQuery"
        class="flex-1 px-3 py-1.5 text-xs rounded-md border outline-none transition-colors focus:border-[var(--c-primary)]"
        :placeholder="t('history.search_placeholder')"
        style="border-color: var(--c-border); background: var(--c-surface); color: var(--c-text);"
      />
      <div class="relative shrink-0">
        <select
          v-model="historyStore.actionFilter"
          class="appearance-none px-3 py-1.5 pr-8 text-xs rounded-md border outline-none cursor-pointer transition-colors"
          style="border-color: var(--c-border); background: var(--c-surface); color: var(--c-text); min-width: 110px;"
          @focus="($event.target as HTMLElement).style.borderColor = 'var(--c-primary)'"
          @blur="($event.target as HTMLElement).style.borderColor = 'var(--c-border)'"
        >
          <option
            v-for="at in actionTypes"
            :key="at.value"
            :value="at.value"
          >
            {{ filterOptionLabel(at) }}
          </option>
        </select>
        <svg
          class="absolute right-2 top-1/2 -translate-y-1/2 pointer-events-none"
          width="12"
          height="12"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="2"
          stroke-linecap="round"
          stroke-linejoin="round"
          style="color: var(--c-text-secondary);"
        >
          <polyline points="6 9 12 15 18 9" />
        </svg>
      </div>
    </div>

    <!-- 加载态 -->
    <div v-if="historyStore.loading" class="space-y-3">
      <SkeletonCard v-for="i in 3" :key="i" :lines="1" />
    </div>

    <!-- 空状态 -->
    <EmptyState
      v-else-if="historyStore.filteredEntries.length === 0"
      icon="Clock"
      :title="historyStore.searchQuery || historyStore.actionFilter ? t('history.no_results') : t('history.empty')"
    />

    <!-- 表格 -->
    <div v-else class="overflow-x-auto">
      <table class="w-full text-xs border-collapse">
        <thead>
          <tr
            class="text-left text-xs font-medium"
            style="color: var(--c-text-secondary); border-bottom: 1px solid var(--c-border);"
          >
            <th class="py-2 pr-3 font-medium">{{ t('history.col_time') }}</th>
            <th class="py-2 pr-3 font-medium">{{ t('history.col_action') }}</th>
            <th class="py-2 pr-3 font-medium">{{ t('history.col_detail') }}</th>
            <th class="py-2 pr-3 font-medium">{{ t('history.col_status') }}</th>
            <th class="py-2 font-medium text-right">{{ t('history.col_actions') }}</th>
          </tr>
        </thead>
        <tbody>
          <template v-for="group in groupedEntries" :key="group.key">
          <tr style="background: var(--c-surface-muted);">
            <td
              colspan="5"
              class="px-3 py-1.5 text-[11px] font-medium"
              style="color: var(--c-text-secondary);"
            >
              {{ t(`history.group_${group.key}`) }}
            </td>
          </tr>
          <tr
            v-for="entry in group.entries"
            :key="entry.id"
            class="border-b transition-colors hover:opacity-90"
            :style="{
              borderColor: 'var(--c-border)',
              opacity: entry.undone ? 0.55 : 1,
            }"
          >
            <td class="py-2.5 pr-3 whitespace-nowrap" style="color: var(--c-text-secondary);">
              {{ formatTime(entry.timestamp) }}
            </td>
            <td class="py-2.5 pr-3">
              <span
                class="inline-flex items-center gap-1 px-1.5 py-0.5 rounded text-xs font-medium"
                :style="{ color: getActionColor(entry.action) }"
              >
                <component :is="getActionIcon(entry.action)" :size="14" class="shrink-0" />
                <span>{{ actionLabel(entry.action) }}</span>
              </span>
            </td>
            <td
              class="py-2.5 pr-3"
              style="color: var(--c-text);"
              :title="entry.target_root || undefined"
            >
              {{ getActionLabel(entry) }}
            </td>
            <td class="py-2.5 pr-3">
              <span
                class="inline-flex items-center px-1.5 py-0.5 rounded text-xs"
                :style="{
                  background: entry.undone
                    ? 'var(--c-danger-light)'
                    : 'var(--c-success-light)',
                  color: entry.undone ? 'var(--c-danger)' : 'var(--c-success)',
                }"
              >
                {{ entry.undone ? t('history.status_undone') : t('history.status_normal') }}
              </span>
            </td>
            <td class="py-2.5 text-right">
              <button
                v-if="canUndoEntry(entry)"
                class="px-2 py-1 text-xs rounded border cursor-pointer transition-colors hover:opacity-80 disabled:opacity-45 disabled:cursor-not-allowed inline-flex items-center gap-1"
                style="border-color: var(--c-border); color: var(--c-primary);"
                :title="t('history.undo_entry')"
                :disabled="entryBusy !== null"
                @click="handleEntryUndo(entry.id)"
              >
                <Undo2 :size="14" class="shrink-0" />
                {{ t('history.undo_entry') }}
              </button>
              <button
                v-else-if="canRedoEntry(entry)"
                class="px-2 py-1 text-xs rounded border cursor-pointer transition-colors hover:opacity-80 disabled:opacity-45 disabled:cursor-not-allowed inline-flex items-center gap-1"
                style="border-color: var(--c-border); color: var(--c-primary);"
                :title="t('history.redo_entry')"
                :disabled="entryBusy !== null"
                @click="handleEntryRedo(entry.id)"
              >
                <Redo2 :size="14" class="shrink-0" />
                {{ t('history.redo_entry') }}
              </button>
              <button
                v-else-if="isUndoOnlyRedoTop(entry)"
                class="px-2 py-1 text-xs rounded border cursor-not-allowed transition-colors inline-flex items-center gap-1 opacity-45"
                style="border-color: var(--c-border); color: var(--c-text-secondary);"
                :title="t('history.redo_entry')"
                :disabled="entryBusy !== null"
                @click="handleEntryRedo(entry.id)"
              >
                <Redo2 :size="14" class="shrink-0" />
                {{ t('history.redo_entry') }}
              </button>
              <span
                v-else
                class="text-xs"
                style="color: var(--c-text-secondary);"
              >
                —
              </span>
            </td>
          </tr>
          </template>
        </tbody>
      </table>
    </div>

    <!-- 分页 -->
    <div
      v-if="totalPages > 1"
      class="flex items-center justify-center gap-3 mt-4"
    >
      <button
        class="px-2.5 py-1 text-xs rounded-md border cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed transition-colors hover:opacity-80"
        style="border-color: var(--c-border); color: var(--c-text); background: var(--c-surface);"
        :disabled="currentPage <= 1"
        @click="currentPage = Math.max(1, currentPage - 1)"
      >
        ← {{ t('history.prev_page') }}
      </button>
      <span class="text-xs" style="color: var(--c-text-secondary);">
        {{ t('history.page_info', { current: currentPage, total: totalPages }) }}
      </span>
      <button
        class="px-2.5 py-1 text-xs rounded-md border cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed transition-colors hover:opacity-80"
        style="border-color: var(--c-border); color: var(--c-text); background: var(--c-surface);"
        :disabled="currentPage >= totalPages"
        @click="currentPage = Math.min(totalPages, currentPage + 1)"
      >
        {{ t('history.next_page') }} →
      </button>
    </div>

    <ConfirmDialog
      v-if="showClearConfirm"
      :title="t('history.clear')"
      :message="t('history.clear_confirm')"
      :confirm-text="t('history.clear_confirm_yes')"
      :danger="true"
      @confirm="handleClearHistory"
      @cancel="showClearConfirm = false"
    />
  </div>
</template>
