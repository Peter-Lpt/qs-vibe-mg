<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { Agent, SmartViewId, ViewId } from "../../types";
import { SMART_VIEWS, type SmartViewDef } from "../../composables/useSmartViews";
import { useAppStore } from "../../stores/app";
import { useProjectsStore } from "../../stores/projects";
import type {
  FacetCounts,
  IssueFilter,
  LibraryScope,
  useManageFilters,
} from "../../components/manage/manageFilters";

type ManageFilterModel = ReturnType<typeof useManageFilters>;

const ISSUES: IssueFilter[] = ["conflict", "dangling", "duplicate"];
const LIBRARY_SCOPES: LibraryScope[] = ["missing_library", "library_only", "project"];

const SIDEBAR_MIN = 180;
const SIDEBAR_MAX = 360;

const props = defineProps<{
  activeView: ViewId;
  counts: Record<SmartViewId, number>;
  filterModel: ManageFilterModel;
  agents: Agent[];
  facetCounts: FacetCounts;
  agentCounts: Record<string, number>;
}>();

const emit = defineEmits<{
  (e: "select", view: ViewId): void;
}>();

const { t } = useI18n();
const appWindow = getCurrentWindow();
// v0.4（D5/D9）：侧边栏「项目」分组 = 上下文切换器（全局置顶 + 每项目根一个入口）。
// 无项目根时整个分组不渲染——侧边栏零变化。
const appStore = useAppStore();
const projectsStore = useProjectsStore();

const projectRoots = computed(() => appStore.config?.project_roots ?? []);
const showProjectGroup = computed(() => projectRoots.value.length > 0);

function rootDisplayName(root: string): string {
  const parts = root.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] || root;
}

/** 该根下的技能数（项目来源去重后的技能数，口径=项目工作区列表） */
const projectSkillCounts = computed(() => {
  const map = new Map<string, number>();
  for (const group of projectsStore.listTargets) {
    map.set(group.root, group.targets.reduce((sum, target) => sum + target.skill_count, 0));
  }
  return map;
});

function selectGlobalScope() {
  appStore.setScopeContext("global");
  emit("select", "all");
}

function selectProjectScope(root: string) {
  appStore.setScopeContext({ root });
  emit("select", "all");
}

// --- sidebar resize ---
const sidebarWidth = ref(208);
const resizing = ref(false);

function onResizeStart(e: MouseEvent) {
  e.preventDefault();
  resizing.value = true;
  document.addEventListener("mousemove", onResizeMove);
  document.addEventListener("mouseup", onResizeEnd);
  document.body.style.cursor = "col-resize";
  document.body.style.userSelect = "none";
}

function onResizeMove(e: MouseEvent) {
  const clamped = Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, e.clientX));
  sidebarWidth.value = clamped;
}

function onResizeEnd() {
  resizing.value = false;
  document.removeEventListener("mousemove", onResizeMove);
  document.removeEventListener("mouseup", onResizeEnd);
  document.body.style.cursor = "";
  document.body.style.userSelect = "";
}

onUnmounted(() => {
  document.removeEventListener("mousemove", onResizeMove);
  document.removeEventListener("mouseup", onResizeEnd);
});

// --- navigation ---
// Plugin view 现在是独立的，从 SMART_VIEWS 中单独提取
const libraryViews = computed(() => SMART_VIEWS.filter((v) => v.id !== "plugins"));
const pluginView = computed(() => SMART_VIEWS.find((v) => v.id === "plugins"));

function isActive(view: SmartViewDef): boolean {
  return props.activeView === view.id;
}

function onLibraryViewSelect(view: SmartViewDef) {
  // 智能视图是用户作用域语义；处于项目上下文时点击即回到全局
  if (appStore.isProjectScope && view.id !== "plugins") {
    appStore.setScopeContext("global");
  }
  emit("select", view.id);
}

// 品牌区兼作窗口拖拽区（双击最大化）
async function handleBrandMouseDown(event: MouseEvent) {
  if (event.button !== 0) return;
  event.preventDefault();
  if (event.detail === 2) {
    await appWindow.toggleMaximize();
    return;
  }
  await appWindow.startDragging();
}

// --- filter section ---
// 默认展开，新用户可见 issues/agent 筛选入口；有激活条件时强制展开
const filterExpanded = ref(true);
const activeFilterCount = computed(() =>
  props.filterModel.issues.value.size +
  props.filterModel.libraryScope.value.size +
  props.filterModel.agentIds.value.size
);
watch(activeFilterCount, (count) => {
  if (count > 0) filterExpanded.value = true;
});

// ── 筛选区键盘导航：←/→ 在 chips 间移动焦点，Enter/Space 原生激活，Esc 收拢 ──
const filterAreaRef = ref<HTMLElement | null>(null);
const filterToggleRef = ref<HTMLElement | null>(null);

function getFilterButtons(): HTMLButtonElement[] {
  const root = filterAreaRef.value;
  if (!root) return [];
  return Array.from(root.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
}

function handleFilterKeydown(e: KeyboardEvent) {
  if (!filterExpanded.value) return;
  if (e.key === "Escape") {
    e.preventDefault();
    filterExpanded.value = false;
    filterToggleRef.value?.focus();
    return;
  }
  if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
  e.preventDefault();
  const buttons = getFilterButtons();
  if (buttons.length === 0) return;
  const idx = buttons.indexOf(document.activeElement as HTMLButtonElement);
  const next =
    e.key === "ArrowRight"
      ? (idx + 1) % buttons.length
      : (idx - 1 + buttons.length) % buttons.length;
  buttons[next]?.focus();
}
</script>

<style scoped>
.nav-item {
  position: relative;
  border-radius: var(--radius-md);
  color: var(--c-text-secondary);
  transition:
    background-color var(--dur-fast) var(--ease-out),
    color var(--dur-fast) var(--ease-out);
}

/* 激活态左侧短竖条：用伪元素做圆角胶囊，切换时从缩放/淡入过渡（原为内联 boxShadow 硬切） */
.nav-item::before {
  content: "";
  position: absolute;
  left: 0;
  top: 18%;
  bottom: 18%;
  width: 3px;
  border-radius: 0 3px 3px 0;
  background: var(--nav-accent, var(--c-primary));
  opacity: 0;
  transform: scaleY(0.35);
  transition:
    opacity var(--dur-fast) var(--ease-out),
    transform var(--dur-base) var(--ease-out);
}

.nav-item:hover:not(.is-active) {
  background: var(--c-surface-hover);
  color: var(--c-text);
}

.nav-item.is-active {
  background: var(--nav-active-bg, var(--c-primary-light));
  color: var(--nav-accent, var(--c-primary));
  font-weight: 600;
}

.nav-item.is-active::before {
  opacity: 1;
  transform: scaleY(1);
}

.nav-item--plugin {
  --nav-accent: var(--c-plugin, #8b5cf6);
  --nav-active-bg: var(--c-plugin-light, rgba(139, 92, 246, 0.15));
}

.nav-count {
  color: var(--c-text-tertiary);
  font-variant-numeric: tabular-nums;
  transition: color var(--dur-fast) var(--ease-out);
}

.nav-item.is-active .nav-count {
  color: inherit;
  opacity: 0.75;
}

.nav-badge {
  background: var(--c-warning);
  color: #fff;
  font-variant-numeric: tabular-nums;
}

.sidebar-section-label {
  padding: 0 8px 6px;
  font-size: 10px;
  font-weight: 600;
  letter-spacing: 0.09em;
  text-transform: uppercase;
  color: var(--c-text-tertiary);
}

.sidebar-chip {
  display: inline-flex;
  align-items: center;
  gap: 3px;
  padding: 1px 6px;
  border-radius: 4px;
  font-size: 11px;
  line-height: 18px;
  cursor: pointer;
  transition:
    background-color var(--dur-fast) var(--ease-out),
    color var(--dur-fast) var(--ease-out),
    box-shadow var(--dur-fast) var(--ease-out);
  background: var(--c-surface-hover);
  color: var(--c-text-secondary);
  border: none;
}

.sidebar-chip:hover:not(:disabled) {
  background: var(--c-border);
}

.sidebar-chip:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}

.sidebar-chip--active {
  background: var(--c-primary);
  color: #fff;
}

.sidebar-chip--active:hover:not(:disabled) {
  background: var(--c-primary);
  opacity: 0.85;
}

.sidebar-chip--agent .sidebar-chip__dot {
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: var(--c-success);
  flex-shrink: 0;
}

.sidebar-chip--active .sidebar-chip__dot {
  background: rgba(255, 255, 255, 0.7);
}

.sidebar-chip__label {
  white-space: nowrap;
}

.sidebar-chip__count {
  font-size: 10px;
  opacity: 0.6;
}

.sidebar-chip--active .sidebar-chip__count {
  opacity: 0.8;
}
</style>

<template>
  <div
    class="relative flex h-full shrink-0 flex-col"
    :style="{ width: sidebarWidth + 'px' }"
  >
    <!-- 品牌区（兼窗口拖拽区），高度与内容区 header 对齐（56px） -->
    <div
      class="sidebar-brand flex h-[56px] shrink-0 select-none items-center gap-2.5 border-b px-4"
      style="background: var(--c-surface); border-color: var(--c-border);"
      @mousedown="handleBrandMouseDown"
    >
      <div class="brand-mark">QS</div>
      <div class="min-w-0">
        <div class="truncate text-sm font-semibold leading-tight" style="color: var(--c-text-strong);">
          {{ t("app.workspace_title") }}
        </div>
        <div class="truncate text-[10px] leading-tight opacity-60" style="color: var(--c-text-secondary);">
          {{ t("app.title") }}
        </div>
      </div>
    </div>

    <nav
      class="flex h-full flex-1 flex-col gap-0.5 overflow-y-auto border-r px-3 pb-4 pt-3"
      style="background: var(--c-surface); border-color: var(--c-border);"
      aria-label="views"
    >
      <div class="sidebar-section-label">
        {{ t("sidebar.skills_library") }}
      </div>

      <button
        v-for="view in libraryViews"
        :key="view.id"
        type="button"
        class="nav-item flex items-center gap-2 px-2.5 py-1.5 text-xs cursor-pointer"
        :class="{ 'is-active': isActive(view) }"
        :aria-current="isActive(view) ? 'page' : undefined"
        @click="onLibraryViewSelect(view)"
      >
        <component :is="view.icon" :size="14" class="shrink-0" />
        <span class="flex-1 truncate text-left">{{ t(view.labelKey) }}</span>
        <span
          v-if="view.showBadge && counts[view.id] > 0"
          class="nav-badge min-w-4.5 rounded-full px-1 text-center text-[10px] leading-3.5"
        >{{ counts[view.id] }}</span>
        <span v-else class="nav-count text-[11px]">{{ counts[view.id] }}</span>
      </button>

      <div class="sidebar-section-label pt-5">
        {{ t("sidebar.section_source") }}
      </div>

      <button
        v-if="pluginView"
        type="button"
        class="nav-item nav-item--plugin flex items-center gap-2 px-2.5 py-1.5 text-xs cursor-pointer"
        :class="{ 'is-active': isActive(pluginView) }"
        :aria-current="isActive(pluginView) ? 'page' : undefined"
        @click="emit('select', pluginView.id)"
      >
        <component :is="pluginView.icon" :size="14" class="shrink-0" />
        <span class="flex-1 truncate text-left">{{ t(pluginView.labelKey) }}</span>
        <span class="nav-count text-[11px]">{{ counts[pluginView.id] }}</span>
      </button>

      <!-- v0.4：项目分组（D5/D9 上下文切换器）；无项目根不渲染 -->
      <template v-if="showProjectGroup">
        <div class="sidebar-section-label pt-5">
          {{ t("projects.group") }}
        </div>
        <button
          type="button"
          class="nav-item flex items-center gap-2 px-2.5 py-1.5 text-xs cursor-pointer"
          :class="{ 'is-active': appStore.scopeContext === 'global' }"
          :title="t('projects.globalHint')"
          @click="selectGlobalScope"
        >
          <Globe :size="14" class="shrink-0" />
          <span class="flex-1 truncate text-left">{{ t("projects.global") }}</span>
        </button>
        <button
          v-for="root in projectRoots"
          :key="root"
          type="button"
          class="nav-item flex items-center gap-2 px-2.5 py-1.5 text-xs cursor-pointer"
          :class="{ 'is-active': appStore.isProjectScope && appStore.scopeRoot === root }"
          :title="root"
          @click="selectProjectScope(root)"
        >
          <Folder :size="14" class="shrink-0" />
          <span class="flex-1 truncate text-left">{{ rootDisplayName(root) }}</span>
          <span class="nav-count text-[11px]">{{ projectSkillCounts.get(root) ?? 0 }}</span>
        </button>
      </template>

      <!-- 筛选区（可折叠） -->
      <div class="my-2 border-t" style="border-color: color-mix(in srgb, var(--c-border-subtle) 55%, transparent);" />

      <button
        ref="filterToggleRef"
        type="button"
        class="flex items-center gap-1.5 px-2 py-1 text-[11px] font-semibold uppercase tracking-wide cursor-pointer transition-colors hover:bg-[var(--c-surface-hover)] rounded-md"
        style="color: var(--c-text-tertiary);"
        :aria-expanded="filterExpanded"
        @click="filterExpanded = !filterExpanded"
      >
        <ChevronRight
          :size="11"
          class="transition-transform"
          :style="{ transform: filterExpanded ? 'rotate(90deg)' : 'rotate(0deg)' }"
        />
        {{ t("sidebar.filters") }}
        <span
          v-if="activeFilterCount > 0"
          class="ml-auto rounded-full px-1.5 text-[10px] leading-3.5"
          style="background: var(--c-primary); color: white;"
        >{{ activeFilterCount }}</span>
      </button>

      <template v-if="filterExpanded">
        <div
          ref="filterAreaRef"
          class="px-2 pt-1 pb-1.5 space-y-1.5"
          role="group"
          aria-label="filters"
          @keydown="handleFilterKeydown"
        >
          <!-- 状态筛选（异常+范围） -->
          <div class="flex flex-wrap gap-1">
            <button
              v-for="issue in ISSUES"
              :key="issue"
              type="button"
              class="sidebar-chip"
              :class="{ 'sidebar-chip--active': filterModel.issues.value.has(issue) }"
              :disabled="facetCounts.issues[issue] === 0 && !filterModel.issues.value.has(issue)"
              @click="filterModel.toggleIssue(issue)"
            >
              <span class="sidebar-chip__label">{{ t(`manage.status_${issue}`) }}</span>
              <span class="sidebar-chip__count">{{ facetCounts.issues[issue] }}</span>
            </button>
            <button
              v-for="scope in LIBRARY_SCOPES"
              :key="scope"
              type="button"
              class="sidebar-chip"
              :class="{ 'sidebar-chip--active': filterModel.libraryScope.value.has(scope) }"
              :disabled="facetCounts.library[scope] === 0 && !filterModel.libraryScope.value.has(scope)"
              @click="filterModel.toggleLibraryScope(scope)"
            >
              <span class="sidebar-chip__label">{{ t(scope === 'missing_library' ? 'manage.quick_filter_missing_lib' : scope === 'project' ? 'manage.quick_filter_project' : 'manage.quick_filter_only_lib') }}</span>
              <span class="sidebar-chip__count">{{ facetCounts.library[scope] }}</span>
            </button>
          </div>

          <!-- Agent 筛选 -->
          <div class="flex flex-wrap gap-1">
            <button
              v-for="agent in agents"
              :key="agent.id"
              type="button"
              class="sidebar-chip sidebar-chip--agent"
              :class="{ 'sidebar-chip--active': filterModel.agentIds.value.has(agent.id) }"
              @click="filterModel.toggleAgent(agent.id)"
            >
              <span class="sidebar-chip__dot" />
              <span class="sidebar-chip__label">{{ agent.name }}</span>
              <span class="sidebar-chip__count">{{ agentCounts[agent.id] ?? 0 }}</span>
            </button>
            <span v-if="agents.length === 0" class="text-[11px] px-1" style="color: var(--c-text-tertiary);">
              {{ t("manage.no_agent_filter") }}
            </span>
          </div>
        </div>
      </template>

      <div class="flex-1" />

      <div class="my-2 border-t" style="border-color: color-mix(in srgb, var(--c-border-subtle) 55%, transparent);" />

      <button
        type="button"
        class="flex items-center gap-2 rounded-md px-2.5 py-1.5 text-xs cursor-pointer transition-colors hover:bg-[var(--c-surface-hover)]"
        :style="
          activeView === 'history'
            ? { background: 'var(--c-primary-light)', color: 'var(--c-primary)', boxShadow: 'inset 3px 0 0 var(--c-primary)' }
            : { color: 'var(--c-text-secondary)' }
        "
        :aria-current="activeView === 'history' ? 'page' : undefined"
        @click="emit('select', 'history')"
      >
        <History :size="14" class="shrink-0" />
        <span class="flex-1 truncate text-left">{{ t("tabs.history") }}</span>
      </button>

      <button
        type="button"
        class="flex items-center gap-2 rounded-md px-2.5 py-1.5 text-xs cursor-pointer transition-colors hover:bg-[var(--c-surface-hover)]"
        :style="
          activeView === 'settings'
            ? { background: 'var(--c-primary-light)', color: 'var(--c-primary)', boxShadow: 'inset 3px 0 0 var(--c-primary)' }
            : { color: 'var(--c-text-secondary)' }
        "
        :aria-current="activeView === 'settings' ? 'page' : undefined"
        @click="emit('select', 'settings')"
      >
        <Settings :size="14" class="shrink-0" />
        <span class="flex-1 truncate text-left">{{ t("app.settings") }}</span>
      </button>
    </nav>

    <!-- 拖拽手柄 -->
    <div
      class="absolute top-0 right-0 h-full w-1.5 cursor-col-resize z-10 group"
      :class="{ 'bg-[var(--c-primary)] opacity-30': resizing }"
      @mousedown="onResizeStart"
    >
      <div
        class="absolute inset-y-0 right-0 w-px transition-colors group-hover:bg-[var(--c-primary)] group-hover:opacity-40"
      />
    </div>
  </div>
</template>
