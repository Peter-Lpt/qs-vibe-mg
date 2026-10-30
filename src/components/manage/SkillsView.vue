<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useSkillsStore } from "../../stores/skills";
import { useAgentsStore } from "../../stores/agents";
import { useAppStore } from "../../stores/app";
import { useToast } from "../../composables/useToast";
import { SMART_VIEWS, viewToFilterPreset } from "../../composables/useSmartViews";
import { useBatchActions, type BatchIntent } from "../../composables/useBatchActions";
import SkillRow from "./SkillRow.vue";
import IssueRepairPanel, { type RepairGroupId } from "./IssueRepairPanel.vue";
import BatchResultPanel from "./BatchResultPanel.vue";
import SkeletonCard from "../common/SkeletonCard.vue";

import {
  hasUntrackedLibrarySource,
  useManageFilters,
  useManageSelection,
  type LibraryScope,
} from "./manageFilters";
import type { SmartViewId } from "../../types";

type ManageFilterModel = ReturnType<typeof useManageFilters>;

const props = defineProps<{
  view: SmartViewId;
  filterModel: ManageFilterModel;
}>();

const { t } = useI18n();
const skillsStore = useSkillsStore();
const agentsStore = useAgentsStore();
const appStore = useAppStore();
const toast = useToast();

// L8：action → 现有 locale key 映射（manage.btn_sync_to_vibe 等动态 key 不存在，
// 注册表实际使用 btn_sync / btn_clean）
const ACTION_LABEL_KEYS: Record<string, string> = {
  link: "manage.btn_link",
  unlink: "manage.btn_unlink",
  sync_to_vibe: "manage.btn_sync",
  replace_with_library: "manage.btn_replace",
  relink: "manage.btn_relink",
  remove_dangling: "manage.btn_clean",
  sync_from_plugin: "manage.btn_sync_from_plugin",
};
function actionLabel(action: string): string {
  return t(ACTION_LABEL_KEYS[action] ?? `manage.btn_${action}`);
}

const filterModel = props.filterModel;
const selectionModel = useManageSelection(filterModel.filteredSkills);

// L2：搜索占位符按平台显示 Cmd/Ctrl（handler 实际两者都支持）
const isMac = navigator.platform.toLowerCase().includes("mac");
const searchPlaceholder = computed(() => `${t("skills.search")} (${isMac ? "Cmd" : "Ctrl"}+K)`);

// ── 视图与预设 ──────────────────────────────────────
const viewDef = computed(() => SMART_VIEWS.find((v) => v.id === props.view));
const viewTitle = computed(() => (viewDef.value ? t(viewDef.value.labelKey) : props.view));
const presetScopes = computed<Set<LibraryScope>>(
  () => viewToFilterPreset(props.view).libraryScope ?? new Set()
);

function applyViewPreset(view: SmartViewId) {
  const preset = viewToFilterPreset(view);
  filterModel.statusPreset.value = preset.statusPreset ?? "all";
  filterModel.libraryScope.value = preset.libraryScope ? new Set(preset.libraryScope) : new Set();
}

// ── 列表数据 ──────────────────────────────────────
const isRefreshing = ref(false);
const checkingUpdates = ref(false);
const availableUpdateCount = computed(
  () => Object.values(skillsStore.updateChecks).filter((r) => r.available).length
);
const detectedAgents = computed(() => agentsStore.agents.filter((a) => a.detected && a.enabled));
const displaySkills = filterModel.filteredSkills;
const totalSkills = computed(() => skillsStore.skills.length);

// ── 统计概览 ──────────────────────────────────
// F3/UI-3：统计卡与侧边栏同源——直接消费 filterModel 的 facetCounts
// （此前用 linked_agents.length 第五处派生，禁用 agent 时与点击后列表口径相反）
const stats = computed(() => {
  const status = filterModel.facetCounts.value.status;
  return {
    total: skillsStore.skills.length,
    linked: status.linked_any,
    unlinked: status.unlinked_all,
    issues: status.needs_attention,
  };
});

// 统计概览条目（可点击跳转对应视图；图标与语义色对齐）
type StatsKind = "all" | "linked" | "unlinked" | "issues";
const statsItems = computed<{ key: StatsKind; label: string; value: number; icon: string; color: string }[]>(() => [
  { key: "all", label: t("sidebar.view_all"), value: stats.value.total, icon: "List", color: "var(--c-text-strong)" },
  { key: "linked", label: t("sidebar.view_linked"), value: stats.value.linked, icon: "Link2", color: "var(--c-primary)" },
  { key: "unlinked", label: t("sidebar.view_unlinked"), value: stats.value.unlinked, icon: "CircleDashed", color: "var(--c-text-tertiary)" },
  { key: "issues", label: t("sidebar.view_attention"), value: stats.value.issues, icon: "TriangleAlert", color: "var(--c-warning)" },
]);

/** 「未标记来源」全局数（库内无溯源条目）：与分面同源，不随其它筛选浮动 */
const untrackedSourceCount = computed(
  () => skillsStore.skills.filter(hasUntrackedLibrarySource).length
);

// 统计卡 → 视图/筛选快捷入口
function goToStats(kind: "all" | "linked" | "unlinked" | "issues") {
  if (kind === "issues") {
    // 待处理口径统一走 attention 视图的 needs_attention 预设（含缺字段/链接到其他位置），
    // 不再叠加 issues 过滤，避免口径不一。
    appStore.setActiveView("attention");
  } else {
    appStore.setActiveView(kind);
  }
}

const selectedSkills = selectionModel.selectedIds;
const allDisplayedSelected = selectionModel.allVisibleSelected;
const someDisplayedSelected = selectionModel.partiallyVisibleSelected;

// ── 批量操作（意图驱动） ──────────────────────────────────────
const selectedSkillsList = computed(() =>
  skillsStore.skills.filter((s) => selectedSkills.value.has(s.id))
);
const { allPairs, intents, operating: batchOperating, result: batchResult, execute: executeBatchIntent, clearResult } =
  useBatchActions(selectedSkillsList, detectedAgents, t);

const batchShowConfirm = ref(false);
const batchConfirmIntent = ref<BatchIntent | null>(null);
const batchShowResult = ref(false);
const batchExpandDetails = ref(false);

function onIntentClick(intent: BatchIntent) {
  if (intent.needsConfirm) {
    batchConfirmIntent.value = intent;
    batchShowConfirm.value = true;
  } else {
    // 安全操作直接执行
    runIntent(intent);
  }
}

async function runIntent(intent: BatchIntent) {
  await executeBatchIntent(intent);
  batchShowResult.value = true;
  batchExpandDetails.value = false;
  selectionModel.pruneMissing(skillsStore.skills);
}

function onBatchConfirm() {
  const intent = batchConfirmIntent.value;
  if (!intent) return;
  batchShowConfirm.value = false;
  batchConfirmIntent.value = null;
  runIntent(intent);
}

function closeBatchResult() {
  batchShowResult.value = false;
  clearResult();
}

// ── 工具栏：排序 / 搜索 ──────────────────────
const sortMenuOpen = ref(false);
const sortMenuRef = ref<HTMLElement | null>(null);
const searchInput = ref<HTMLInputElement | null>(null);

const sortOptions = computed(() =>
  [
    { value: "status", label: t("manage.sort_by_status_priority") },
    { value: "updated", label: t("manage.sort_by_updated") },
    { value: "name", label: t("manage.sort_by_name") },
    { value: "linked_agents", label: t("manage.sort_by_linked_agents") },
  ].filter((option) => option.value !== "linked_agents" || detectedAgents.value.length > 1)
);
const currentSortLabel = computed(
  () => sortOptions.value.find((o) => o.value === filterModel.sort.value)?.label || t("manage.sort_label")
);
function chooseSort(value: "status" | "updated" | "name" | "linked_agents") {
  filterModel.sort.value = value;
  sortMenuOpen.value = false;
}

// ── 用户条件与 Token ──────────────────────────────────
const userScopes = computed(() =>
  [...filterModel.libraryScope.value].filter((s) => !presetScopes.value.has(s))
);
const userFilterCount = computed(
  () =>
    Number(props.view !== "all") +
    Number(Boolean(filterModel.query.value.trim())) +
    filterModel.issues.value.size +
    Number(filterModel.untrackedOnly.value) +
    userScopes.value.length +
    Number(filterModel.agentIds.value.size > 0)
);
const hasUserFilters = computed(() => userFilterCount.value > 0);

interface Token {
  key: string;
  label: string;
  onRemove: () => void;
}
const tokens = computed<Token[]>(() => {
  const list: Token[] = [];
  if (props.view !== "all" && props.view !== "plugins") {
    list.push({
      key: "view",
      label: viewTitle.value,
      onRemove: () => appStore.setActiveView("all"),
    });
  }
  if (filterModel.query.value.trim()) {
    list.push({ key: "query", label: filterModel.query.value, onRemove: () => filterModel.clearQuery() });
  }
  for (const issue of filterModel.issues.value) {
    list.push({
      key: `issue-${issue}`,
      label: t(`manage.status_${issue}`),
      onRemove: () => filterModel.removeIssue(issue),
    });
  }
  if (filterModel.untrackedOnly.value) {
    list.push({
      key: "untracked",
      label: t("manage.filter_no_source", { count: untrackedSourceCount.value }),
      onRemove: () => filterModel.toggleUntracked(),
    });
  }
  for (const scope of userScopes.value) {
    list.push({
      key: `scope-${scope}`,
      label: t(scope === "missing_library" ? "manage.quick_filter_missing_lib" : scope === "project" ? "manage.quick_filter_project" : "manage.quick_filter_only_lib"),
      onRemove: () => filterModel.removeLibraryScope(scope),
    });
  }
  for (const agentId of filterModel.agentIds.value) {
    list.push({
      key: `agent-${agentId}`,
      label: agentsStore.agents.find((a) => a.id === agentId)?.name || agentId,
      onRemove: () => filterModel.removeAgent(agentId),
    });
  }
  return list;
});

function clearUserFilters() {
  filterModel.clearFilters();
  applyViewPreset(props.view);
  // 非「全部」视图时连同视图条件一起清除（回到全部视图），保持「清除」语义完整
  if (props.view !== "all") {
    appStore.setActiveView("all");
  }
  selectionModel.clearSelection();
  expandedSkillId.value = null;
}

// ── 修复中心 ──────────────────────────────────
function handleFilterGroup(group: RepairGroupId) {
  // M1：组卡计数是全局口径——保留搜索词会出现「组卡 N、点击后 <N」的矛盾，
  // 点击分组即表达"我要处理这类问题"，清掉关键词保证计数=所见
  filterModel.clearQuery();
  if (group === "conflict") {
    filterModel.issues.value = new Set(["conflict"]);
  } else if (group === "dangling") {
    filterModel.issues.value = new Set(["dangling"]);
  } else if (group === "linked_elsewhere") {
    // M2：不再借道 needs_attention（口径放大混入缺字段等其它异常），
    // 改用专用状态预设，与 IssueRepairPanel 的 hasLinkedElsewhere 谓词同源
    filterModel.statusPreset.value = "linked_elsewhere";
  } else if (group === "project_only") {
    // v0.4：仅项目存在——用 project 作用域筛选承接（并入库走项目工作区/详情分区）
    filterModel.libraryScope.value = new Set(["project"]);
  } else {
    filterModel.libraryScope.value = new Set([...filterModel.libraryScope.value, "missing_library"]);
  }
  // M2：遵守 IssueRepairPanel 的显式契约「不自动全选」——
  // 此前 toggleAllVisible 会把非目标技能一并卷进批量作用域
}

// ── 详情展开 / 选择 ──────────────────────────────────
const expandedSkillId = ref<string | null>(null);

// H2：SkillRow 的「同步到库」按钮此前 emit 无人监听（死按钮）——
// 接到 adopt 流程：把 plugin 副本导入中心库并刷新计数/列表
const syncingPluginIds = ref(new Set<string>());
async function handleSyncPlugin(skillId: string) {
  if (syncingPluginIds.value.has(skillId)) return;
  syncingPluginIds.value.add(skillId);
  try {
    await skillsStore.adoptPluginSkill(skillId);
    toast.show(t("plugins.adopt_success"), "success");
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    syncingPluginIds.value.delete(skillId);
  }
}

function toggleSkillSelect(skillId: string) {
  selectionModel.toggleOne(skillId);
}
function toggleAllDisplayedSkills() {
  selectionModel.toggleAllVisible();
}
function deselectAllSkills() {
  selectionModel.clearSelection();
}

// ── 安装 / 补标来源 ─────────────────────────
// 弹窗宿主在 App.vue（KeepAlive 下各视图各自渲染会叠窗），这里只发起请求
function openInstall() {
  appStore.openInstallDialog();
}

// ── 刷新 / 更新检查 ──────────────────────────────────
async function refreshManageData() {
  if (isRefreshing.value) return;
  isRefreshing.value = true;
  try {
    await Promise.all([
      skillsStore.refreshSkills(),
      agentsStore.fetchAgents(),
      skillsStore.refreshPluginSkillsCount(),
    ]);
    filterModel.normalizeAgents(detectedAgents.value);
    selectionModel.pruneMissing(skillsStore.skills);
    if (expandedSkillId.value && !skillsStore.skills.some((s) => s.id === expandedSkillId.value)) {
      expandedSkillId.value = null;
    }
  } finally {
    isRefreshing.value = false;
  }
}

async function checkAllUpdates() {
  if (checkingUpdates.value) return;
  checkingUpdates.value = true;
  try {
    const results = await skillsStore.checkAllSkillUpdates();
    const available = results.filter((r) => r.available).length;
    toast.show(
      available > 0 ? t("manage.updates_found", { count: available }) : t("manage.no_updates_found"),
      available > 0 ? "info" : "success"
    );
  } catch (error: unknown) {
    toast.show(String(error), "error");
  } finally {
    checkingUpdates.value = false;
  }
}

// ── 筛选更新异常 ──────────────────────────────────
function filterToErrors() {
  // 清除其他筛选条件，只显示更新异常
  filterModel.clearFilters();
  filterModel.issues.value = new Set(["update_error"]);
}

// ── 回到顶部 ──────────────────────────────────
const showScrollToTop = ref(false);
let scrollContainer: HTMLElement | null = null;
let scrollAttachTimer: ReturnType<typeof setTimeout> | null = null;
function getScrollContainer(): HTMLElement | null {
  if (!scrollContainer) scrollContainer = document.querySelector(".app-shell-content");
  return scrollContainer;
}
function scrollToTop() {
  getScrollContainer()?.scrollTo({ top: 0, behavior: "smooth" });
}
function handleScroll() {
  const container = getScrollContainer();
  if (container) showScrollToTop.value = container.scrollTop > 300;
}

// ── 快捷键与全局事件 ──────────────────────────────────
function handleKeydown(event: KeyboardEvent) {
  if ((event.ctrlKey || event.metaKey) && (event.key === "k" || event.key === "f")) {
    const target = event.target as HTMLElement | null;
    if (target?.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target?.tagName || "")) return;
    event.preventDefault();
    searchInput.value?.focus();
  }
  if (event.key === "Escape") {
    // L11：按「最上层先关」排序——确认弹窗 > 排序菜单 > 展开行；
    // M4：批量执行中不允许 Esc 关掉确认框绕过 busy 态
    if (batchShowConfirm.value) {
      if (!batchOperating.value) batchShowConfirm.value = false;
      return;
    }
    if (sortMenuOpen.value) { sortMenuOpen.value = false; return; }
    if (expandedSkillId.value) { expandedSkillId.value = null; return; }
  }
}
function handlePointerDown(event: PointerEvent) {
  const target = event.target as Node;
  if (sortMenuRef.value && !sortMenuRef.value.contains(target)) sortMenuOpen.value = false;
}

// ── 视图切换 ──────────────────────────────────
watch(
  () => props.view,
  (view) => {
    applyViewPreset(view);
    expandedSkillId.value = null;
    batchShowConfirm.value = false;
    batchConfirmIntent.value = null;
  },
  { immediate: true }
);

onMounted(async () => {
  document.addEventListener("keydown", handleKeydown);
  document.addEventListener("pointerdown", handlePointerDown);
  // 延迟挂载滚动监听（等待 .app-shell-content 出现），卸载时清理定时器与监听避免泄漏
  scrollAttachTimer = setTimeout(() => {
    scrollAttachTimer = null;
    getScrollContainer()?.addEventListener("scroll", handleScroll);
  }, 100);
  // 数据由 App 层统一加载（fetchSkills/fetchAgents），此处只消费
  filterModel.normalizeAgents(detectedAgents.value);
});

onUnmounted(() => {
  if (scrollAttachTimer) clearTimeout(scrollAttachTimer);
  document.removeEventListener("keydown", handleKeydown);
  document.removeEventListener("pointerdown", handlePointerDown);
  getScrollContainer()?.removeEventListener("scroll", handleScroll);
});
</script>

<template>
  <div class="space-y-4">
    <!-- 顶部工作台：统计概览 + 工具栏合并为单面板 -->
    <section class="workspace-panel !p-3 space-y-2.5">
      <!-- 行 1：统计（可点击跳转视图/筛选）+ 操作按钮 -->
      <div class="flex flex-wrap items-center gap-3">
        <div class="stats-overview min-w-0 flex-1">
          <button
            v-for="item in statsItems"
            :key="item.key"
            type="button"
            class="stats-overview__item"
            :class="{ 'stats-overview__item--active': props.view === item.key }"
            @click="goToStats(item.key)"
          >
            <span class="stats-overview__value num" :style="{ color: item.color }">{{ item.value }}</span>
            <span class="stats-overview__label">
              <component :is="item.icon" :size="11" class="mr-1 -mt-0.5 align-middle" :style="{ color: item.color }" />
              {{ item.label }}
            </span>
          </button>
        </div>

        <div class="action-toolbar shrink-0">
          <button
            class="action-toolbar-icon disabled:opacity-50 disabled:cursor-not-allowed"
            :title="t('manage.refresh')"
            :disabled="isRefreshing"
            @click="refreshManageData"
          >
            <RefreshCw :size="15" :class="{ 'animate-spin': isRefreshing }" />
          </button>
          <button
            class="action-toolbar-icon relative disabled:opacity-50 disabled:cursor-not-allowed"
            :title="t('manage.check_all_updates')"
            :disabled="checkingUpdates || isRefreshing || totalSkills === 0"
            @click="checkAllUpdates"
          >
            <CloudDownload :size="15" :class="{ 'animate-spin': checkingUpdates }" />
            <span
              v-if="availableUpdateCount > 0"
              class="absolute -right-1 -top-1 min-w-3.5 rounded-full px-1 text-[10px] leading-3.5 num"
              style="background: var(--c-warning); color: white;"
            >{{ availableUpdateCount }}</span>
          </button>
          <!-- 更新异常徽章 -->
          <button
            v-if="skillsStore.updateErrorCount > 0"
            class="action-toolbar-icon relative"
            :title="t('manage.update_errors', { count: skillsStore.updateErrorCount })"
            @click="filterToErrors"
          >
            <TriangleAlert :size="15" style="color: var(--c-danger);" />
            <span
              class="absolute -right-1 -top-1 min-w-3.5 rounded-full px-1 text-[10px] leading-3.5 num"
              style="background: var(--c-danger); color: white;"
            >{{ skillsStore.updateErrorCount }}</span>
          </button>
          <button class="action-toolbar-primary" @click="openInstall()">
            <Plus :size="15" />
            {{ t("skills.install") }}
          </button>
        </div>
      </div>

      <!-- 行 2：标题 + 搜索/排序/清除 -->
      <div class="flex flex-wrap items-center gap-2">
        <div class="flex items-center gap-2 shrink-0">
          <h2 class="text-sm font-semibold" style="color: var(--c-text-strong);">
            {{ viewTitle }}
          </h2>
          <span
            class="num rounded-full px-2 py-0.5 text-xs"
            style="background: var(--c-primary-light); color: var(--c-primary);"
          >
            {{ displaySkills.length }}/{{ totalSkills }}
          </span>
          <span
            class="hidden h-4 w-4 shrink-0 items-center justify-center rounded-full lg:inline-flex"
            style="color: var(--c-text-tertiary); cursor: help;"
            :title="t('manage.workspace_hint')"
            :aria-label="t('manage.workspace_hint')"
          >
            <Info :size="12" />
          </span>
        </div>

        <div class="manage-filter-toolbar min-w-0 flex-1">
          <div class="relative min-w-0 flex-1" style="min-width: 180px;">
            <Search
              :size="14"
              class="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2"
              style="color: var(--c-text-secondary);"
            />
            <input
              ref="searchInput"
              v-model="filterModel.query.value"
              :placeholder="searchPlaceholder"
              class="toolbar-control w-full rounded-md py-2 pl-9 pr-9 text-xs outline-none transition-colors"
            />
            <button
              v-if="filterModel.query.value"
              type="button"
              class="absolute right-2 top-1/2 inline-flex -translate-y-1/2 items-center justify-center rounded-full p-1"
              style="color: var(--c-text-secondary);"
              :aria-label="t('manage.clear_query')"
              @click="filterModel.clearQuery"
            >
              <X :size="13" />
            </button>
          </div>

          <div ref="sortMenuRef" class="relative shrink-0" style="min-width: 118px;">
            <button
              class="toolbar-control inline-flex w-full items-center justify-between gap-2 rounded-md px-3 py-2 text-[11px] outline-none transition-colors"
              :class="{ 'border-[var(--c-primary)]': sortMenuOpen }"
              type="button"
              aria-haspopup="listbox"
              :aria-expanded="sortMenuOpen"
              :aria-label="t('manage.sort_label')"
              @click.stop="sortMenuOpen = !sortMenuOpen"
            >
              <span class="truncate">{{ currentSortLabel }}</span>
              <ChevronDown
                :size="13"
                class="shrink-0 transition-transform"
                :style="{ transform: sortMenuOpen ? 'rotate(180deg)' : 'rotate(0deg)' }"
              />
            </button>
            <div
              v-if="sortMenuOpen"
              class="absolute left-0 top-full z-20 mt-1 w-full min-w-[138px] rounded-lg border p-1 shadow-lg"
              style="background: var(--c-surface-raised); border-color: var(--c-border);"
              role="listbox"
            >
              <button
                v-for="option in sortOptions"
                :key="option.value"
                class="flex w-full items-center justify-between rounded-md px-2.5 py-2 text-left text-[11px] transition-colors hover:bg-[var(--c-surface-hover)]"
                :style="{ color: option.value === filterModel.sort.value ? 'var(--c-primary)' : 'var(--c-text)' }"
                type="button"
                role="option"
                :aria-selected="option.value === filterModel.sort.value"
                @click="chooseSort(option.value as 'status' | 'updated' | 'name' | 'linked_agents')"
              >
                <span>{{ option.label }}</span>
                <Check v-if="option.value === filterModel.sort.value" :size="13" />
              </button>
            </div>
          </div>

          <button
            class="manage-filter-clear"
            :class="{ 'manage-filter-clear-active': hasUserFilters }"
            :disabled="!hasUserFilters"
            type="button"
            @click="clearUserFilters"
          >
            <X :size="13" />
            {{ t("manage.clear_filters") }}
          </button>

          <!-- 「有更新」快速筛选：检测到可用更新时出现，点击切换筛选 -->
          <button
            v-if="availableUpdateCount > 0"
            type="button"
            class="manage-update-filter"
            :class="{ 'manage-update-filter-active': filterModel.issues.value.has('update_available') }"
            :title="t('manage.filter_update_available', { count: availableUpdateCount })"
            @click="filterModel.toggleIssue('update_available')"
          >
            <RefreshCw :size="12" />
            {{ t("manage.filter_update_available", { count: availableUpdateCount }) }}
          </button>
          <!-- 「未标记来源」中性快筛（非问题）：未补标只是未主动标记，不算异常；
               点击只看未补标项，补标入口在技能详情「绑定来源」 -->
          <button
            v-if="untrackedSourceCount > 0"
            type="button"
            class="manage-update-filter manage-neutral-filter"
            :class="{ 'manage-update-filter-active manage-neutral-filter-active': filterModel.untrackedOnly.value }"
            :title="t('manage.filter_no_source_tip')"
            @click="filterModel.toggleUntracked()"
          >
            <Info :size="12" />
            {{ t("manage.filter_no_source", { count: untrackedSourceCount }) }}
          </button>
        </div>
      </div>

      <!-- 已启用条件 Token -->
      <div v-if="tokens.length > 0" class="manage-active-filter-row">
        <span class="manage-active-filter-label">{{ t("manage.filter_active_summary") }}</span>
        <button
          v-for="token in tokens"
          :key="token.key"
          class="manage-filter-token"
          type="button"
          :title="token.key === 'view' ? t('sidebar.view_token_tip') : undefined"
          @click="token.onRemove"
        >
          {{ token.label }} <X :size="11" />
        </button>
      </div>
    </section>

    <!-- 修复分组卡（有异常时自动显示） -->
    <section>
      <IssueRepairPanel
        :skills="skillsStore.skills"
        :agents="detectedAgents"
        @filter-group="handleFilterGroup"
      />
    </section>

    <!-- Loading -->
    <div v-if="skillsStore.loading" class="space-y-3">
      <SkeletonCard v-for="i in 4" :key="i" />
    </div>

    <!-- Error：加载失败必须给出「下一步」——只有一行红字时用户无处可去 -->
    <div v-else-if="skillsStore.error" class="manage-empty-state" role="alert">
      <div class="manage-empty-icon" style="background: var(--c-danger-light); color: var(--c-danger);">
        <CircleAlert :size="28" />
      </div>
      <h3>{{ t("skills.load_failed") }}</h3>
      <p style="word-break: break-all;">{{ skillsStore.error }}</p>
      <p>{{ t("skills.load_failed_hint") }}</p>
      <div class="manage-empty-actions">
        <button
          class="manage-empty-primary inline-flex items-center gap-1.5"
          type="button"
          :disabled="skillsStore.loading"
          @click="skillsStore.fetchSkills()"
        >
          <RefreshCw :size="14" />
          {{ t("common.retry") }}
        </button>
        <button class="manage-empty-secondary" type="button" @click="appStore.setActiveView('settings')">
          {{ t("settings.title") }}
        </button>
      </div>
    </div>

    <!-- Empty -->
    <section v-else-if="displaySkills.length === 0" class="manage-empty-state">
      <div class="manage-empty-icon">
        <SearchX :size="28" />
      </div>
      <template v-if="totalSkills === 0">
        <h3>{{ t("skills.no_skills") }}</h3>
        <p>{{ t("skills.no_skills_hint") }}</p>
        <div class="manage-empty-actions">
          <button class="manage-empty-primary" type="button" @click="openInstall()">
            {{ t("skills.install") }}
          </button>
        </div>
      </template>
      <template v-else>
        <h3>{{ t("manage.no_filter_results") }}</h3>
        <p>{{ t("manage.no_filter_results_hint") }}</p>
        <div class="manage-empty-actions">
          <button
            v-if="hasUserFilters"
            class="manage-empty-secondary"
            type="button"
            @click="clearUserFilters"
          >
            <X :size="14" />
            {{ t("manage.clear_filters") }}
          </button>
          <button class="manage-empty-primary" type="button" @click="openInstall()">
            {{ t("skills.install") }}
          </button>
        </div>
      </template>
    </section>

    <!-- 列表 -->
    <template v-else>
      <div
        class="flex items-center gap-2 rounded-md border px-3 py-2"
        style="background: var(--c-surface); border-color: var(--c-border);"
      >
        <input
          type="checkbox"
          :checked="allDisplayedSelected"
          :indeterminate="someDisplayedSelected"
          class="h-3.5 w-3.5 cursor-pointer rounded"
          style="accent-color: var(--c-primary);"
          :title="t('manage.workbench_select_filtered')"
          :aria-label="t('manage.workbench_select_filtered')"
          @change="toggleAllDisplayedSkills"
        />
        <span class="text-xs" style="color: var(--c-text-secondary);">
          {{ t("manage.workbench_select_filtered") }}
        </span>
        <span class="ml-auto text-[11px]" style="color: var(--c-text-tertiary);">
          {{ selectedSkills.size }}/{{ displaySkills.length }}
        </span>
      </div>

      <!-- 技能列表 -->
      <TransitionGroup name="list" tag="div" class="space-y-2">
        <SkillRow
          v-for="skill in displaySkills"
          :key="skill.id"
          :id="`skill-${skill.id}`"
          :skill="skill"
          :agents="agentsStore.agents"
          :selected="selectedSkills.has(skill.id)"
          :expanded="expandedSkillId === skill.id"
          @toggle:select="toggleSkillSelect"
          @update:expanded="expandedSkillId = $event ? skill.id : null"
          @sync-plugin="handleSyncPlugin"
        />
      </TransitionGroup>

      <!-- 浮动批量操作条（sticky 底部） -->
      <div
        v-if="selectedSkills.size > 0"
        class="sticky bottom-0 z-10 rounded-lg border px-4 py-3"
        style="background: var(--c-surface); border-color: var(--c-border); box-shadow: 0 -4px 12px rgba(0,0,0,0.08);"
      >
        <!-- 摘要 -->
        <div class="flex items-center gap-2 text-[11px] mb-2" style="color: var(--c-text-secondary);">
          <span>{{ t("batch.selected_summary", { skills: selectedSkills.size, pairs: intents.reduce((s, i) => s + i.count, 0) }) }}</span>
          <button
            v-if="intents.length > 0"
            class="ml-auto text-[10px] cursor-pointer hover:underline"
            style="color: var(--c-text-tertiary);"
            type="button"
            @click="batchExpandDetails = !batchExpandDetails"
          >
            {{ batchExpandDetails ? t("batch.hide_details") : t("batch.show_details") }}
          </button>
        </div>

        <!-- 无可执行操作：仅提示 + 取消选择，避免选中后无任何反馈 -->
        <div v-if="intents.length === 0" class="flex items-center gap-2 text-[11px]">
          <span style="color: var(--c-text-secondary);">{{ t("manage.batch_no_actions") }}</span>
          <button
            type="button"
            class="ml-auto inline-flex items-center gap-1 rounded-md px-2.5 py-1.5 text-[11px] cursor-pointer"
            style="color: var(--c-text-secondary);"
            @click="deselectAllSkills"
          >
            {{ t("manage.deselect_all") }}
          </button>
        </div>

        <!-- 意图按钮 -->
        <template v-else>
          <div class="flex flex-wrap gap-2">
            <button
              v-for="intent in intents"
              :key="intent.id"
              type="button"
              class="inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-[11px] font-medium cursor-pointer transition-colors border disabled:opacity-50"
              :style="intent.needsConfirm
                ? {
                    background: 'var(--c-warning-light)',
                    borderColor: 'var(--c-warning)',
                    color: 'var(--c-warning)',
                  }
                : {
                    background: 'var(--c-primary-light)',
                    borderColor: 'var(--c-primary)',
                    color: 'var(--c-primary)',
                  }"
              :disabled="batchOperating"
              @click="onIntentClick(intent)"
            >
              <component :is="intent.icon" :size="13" />
              {{ t(intent.labelKey, { count: intent.count }) }}
            </button>

            <button
              type="button"
              class="inline-flex items-center gap-1 rounded-md px-2.5 py-1.5 text-[11px] cursor-pointer"
              style="color: var(--c-text-secondary);"
              @click="deselectAllSkills"
            >
              {{ t("manage.deselect_all") }}
            </button>
          </div>

          <!-- 展开详情 -->
          <div v-if="batchExpandDetails" class="mt-2 rounded border text-[10px] overflow-hidden" style="border-color: var(--c-border);">
            <div class="max-h-32 overflow-y-auto">
              <div
                v-for="(pair, i) in allPairs.slice(0, 100)"
                :key="i"
                class="flex items-center gap-2 px-2.5 py-1"
                :style="{ background: i % 2 ? 'var(--c-surface)' : 'transparent' }"
              >
                <span class="truncate flex-1" style="color: var(--c-text);">{{ pair.skillName }}</span>
                <span style="color: var(--c-text-tertiary);">→</span>
                <span class="truncate" style="color: var(--c-text-secondary);">{{ pair.agentName }}</span>
                <span class="shrink-0 rounded px-1 text-[9px]" style="background: var(--c-surface-hover); color: var(--c-text-tertiary);">
                  {{ actionLabel(pair.action) }}
                </span>
              </div>
              <div v-if="allPairs.length > 100" class="px-2.5 py-1 text-[10px]" style="color: var(--c-text-tertiary);">
                ... {{ allPairs.length - 100 }} {{ t("manage.batch_detail_more") }}
              </div>
            </div>
          </div>
        </template>
      </div>
    </template>
  </div>

  <!-- 批量确认弹窗 -->
  <Teleport to="body">
    <div
      v-if="batchShowConfirm && batchConfirmIntent"
      class="modal-backdrop fixed inset-0 z-50 flex items-center justify-center p-4"
      role="dialog"
      aria-modal="true"
      :aria-label="t(`batch.confirm_${batchConfirmIntent.id}_title`)"
      @click.self="!batchOperating && (batchShowConfirm = false)"
    >
      <div class="modal-shell flex w-full max-w-lg flex-col" style="max-height: 80vh;">
        <div class="modal-header shrink-0">
          <h3 class="text-sm font-semibold" style="color: var(--c-text);">
            {{ t(`batch.confirm_${batchConfirmIntent.id}_title`) }}
          </h3>
          <button
            class="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md"
            style="color: var(--c-text-secondary);"
            type="button"
            :disabled="batchOperating"
            @click="batchShowConfirm = false"
          >
            &times;
          </button>
        </div>
        <div class="min-h-0 flex-1 overflow-y-auto p-4 space-y-3">
          <p class="text-xs" style="color: var(--c-text-secondary);">
            {{ t(`batch.confirm_${batchConfirmIntent.id}_msg`, { count: batchConfirmIntent.count }) }}
          </p>
          <div class="rounded border text-[11px] overflow-hidden" style="border-color: var(--c-border);">
            <div class="max-h-48 overflow-y-auto">
              <div
                v-for="(pair, i) in batchConfirmIntent.pairs.slice(0, 50)"
                :key="i"
                class="flex items-center gap-2 px-3 py-1.5"
                :style="{ background: i % 2 ? 'var(--c-surface)' : 'transparent' }"
              >
                <span class="truncate flex-1" style="color: var(--c-text);">{{ pair.skillName }}</span>
                <span style="color: var(--c-text-tertiary);">→</span>
                <span class="truncate" style="color: var(--c-text-secondary);">{{ pair.agentName }}</span>
                <span class="shrink-0 rounded px-1 text-[9px]" style="background: var(--c-surface-hover); color: var(--c-text-tertiary);">
                  {{ actionLabel(pair.action) }}
                </span>
              </div>
              <div v-if="batchConfirmIntent.pairs.length > 50" class="px-3 py-1.5 text-[10px]" style="color: var(--c-text-tertiary);">
                ... {{ batchConfirmIntent.pairs.length - 50 }} {{ t("manage.batch_detail_more") }}
              </div>
            </div>
          </div>
        </div>
        <div class="flex shrink-0 items-center justify-end gap-2 border-t px-4 py-2.5" style="border-color: var(--c-border);">
          <button
            class="rounded-md px-3 py-1.5 text-[11px] cursor-pointer"
            style="color: var(--c-text-secondary); border: 1px solid var(--c-border);"
            :disabled="batchOperating"
            @click="batchShowConfirm = false"
          >
            {{ t("common.cancel") }}
          </button>
          <button
            class="inline-flex items-center gap-1.5 rounded-md px-4 py-1.5 text-[11px] font-medium cursor-pointer disabled:opacity-50"
            style="background: var(--c-primary); color: white;"
            :disabled="batchOperating"
            @click="onBatchConfirm"
          >
            <Loader2 v-if="batchOperating" :size="13" class="animate-spin" />
            {{ t("manage.batch_panel_execute") }}
          </button>
        </div>
      </div>
    </div>
  </Teleport>

  <!-- 批量结果弹窗（复用 BatchResultPanel） -->
  <BatchResultPanel
    v-if="batchShowResult"
    :result="batchResult"
    @close="closeBatchResult"
  />

  <!-- 回到顶部 -->
  <Transition
    enter-active-class="transition duration-200 ease-out"
    leave-active-class="transition duration-200 ease-in"
    enter-from-class="opacity-0 scale-90"
    enter-to-class="opacity-100 scale-100"
    leave-from-class="opacity-100 scale-100"
    leave-to-class="opacity-0 scale-90"
  >
    <button
      v-if="showScrollToTop"
      class="scroll-to-top-btn"
      type="button"
      :title="t('manage.scroll_to_top')"
      @click="scrollToTop"
    >
      <ArrowUp :size="18" />
    </button>
  </Transition>
</template>

<style scoped>
.stats-overview {
  display: flex;
  align-items: stretch;
  gap: 8px;
}

.stats-overview__item {
  position: relative;
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 3px;
  min-height: 58px;
  cursor: pointer;
  background: none;
  border: 1px solid transparent;
  padding: 4px 0;
  border-radius: var(--radius-md);
  transition:
    background-color var(--dur-fast) var(--ease-out),
    border-color var(--dur-fast) var(--ease-out),
    box-shadow var(--dur-base) var(--ease-out),
    transform var(--dur-base) var(--ease-out);
}

.stats-overview__item:hover {
  background: var(--c-surface-hover);
  transform: translateY(-1px);
}

/* 激活态：淡主色底 + 柔和描边 + 轻投影。
   此前是「渐变底 + 顶部 inset 2px 主色条」，边框与内条叠成双层描边，看起来发脏。 */
.stats-overview__item--active {
  /* 与主题边框混色：透明混色在深色主题下会变成一圈「更黑的描边」 */
  border-color: color-mix(in srgb, var(--c-primary) 26%, var(--c-border));
  background: color-mix(in srgb, var(--c-primary) 6%, var(--c-surface));
  box-shadow: var(--shadow-sm);
}

.stats-overview__item--active:hover {
  background: color-mix(in srgb, var(--c-primary) 9%, var(--c-surface));
  transform: none;
}

.stats-overview__item--active .stats-overview__label {
  color: color-mix(in srgb, var(--c-primary) 82%, var(--c-text-secondary));
  font-weight: 600;
}


.stats-overview__value {
  font-size: 19px;
  font-weight: 650;
  line-height: 1.15;
  letter-spacing: -0.01em;
  color: var(--c-text-strong);
}

.stats-overview__label {
  display: inline-flex;
  align-items: center;
  font-size: 10.5px;
  letter-spacing: 0.01em;
  color: var(--c-text-tertiary);
  white-space: nowrap;
  transition: color var(--dur-fast) var(--ease-out);
}

.stats-overview__item--active .stats-overview__label {
  color: color-mix(in srgb, var(--c-primary) 62%, var(--c-text-secondary));
}
</style>
