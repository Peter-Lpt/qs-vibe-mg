<script setup lang="ts">
import { computed, onMounted, onUnmounted, watch } from "vue";
import { useI18n } from "vue-i18n";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useAgentsStore } from "./stores/agents";
import { useSkillsStore } from "./stores/skills";
import { useHistoryStore } from "./stores/history";
import { useAppStore } from "./stores/app";
import { useProjectsStore } from "./stores/projects";
import { useToast } from "./composables/useToast";
import { useSmartViews } from "./composables/useSmartViews";
import { useManageFilters } from "./components/manage/manageFilters";
import type { SmartViewId } from "./types";
import AppLayout from "./components/layout/AppLayout.vue";
import AppSidebar from "./components/layout/AppSidebar.vue";
import SkillsView from "./components/manage/SkillsView.vue";
import PluginSkillsView from "./components/manage/PluginSkillsView.vue";
import ProjectWorkspace from "./components/manage/ProjectWorkspace.vue";
import InstallDialog from "./components/skills/InstallDialog.vue";
import HistoryTab from "./components/history/HistoryTab.vue";
import SettingsPage from "./components/settings/SettingsPage.vue";
import ToastContainer from "./components/common/ToastContainer.vue";

const { locale, t } = useI18n();
const agentsStore = useAgentsStore();
const projectsStore = useProjectsStore();
const skillsStore = useSkillsStore();
const historyStore = useHistoryStore();
const appStore = useAppStore();
const toast = useToast();
const appWindow = getCurrentWindow();

// ── 筛选模型与视图计数（App 层持有，侧边栏与 SkillsView 共用同一数据源） ──
const skillList = computed(() => skillsStore.skills);
const detectedAgents = computed(() => agentsStore.agents.filter((a) => a.detected && a.enabled));
const skillsViewId = computed<SmartViewId>(() =>
  appStore.activeView === "history" || appStore.activeView === "settings"
    ? appStore.lastSkillsView
    : appStore.activeView
);
const updateChecks = computed(() => skillsStore.updateChecks);
const filterModel = useManageFilters(skillList, detectedAgents, updateChecks);
// UI-2：视图计数必须与 filterModel 同参传入 updateChecks——
// 否则激活「更新异常」筛选时 matchesIssues 恒 false，四个视图计数同时归 0 而列表有内容
const { viewCounts } = useSmartViews(skillList, detectedAgents, filterModel.state, updateChecks);

// ── Plugin skills 计数（M8：排除已认领项，与 PluginSkillsView 默认展示口径一致；
//     计数移入 store，认领/更新后可刷新） ──
const pluginSkillsCount = computed(() => skillsStore.pluginSkillsCount);

// 合并视图计数（包含 plugin 计数）
const mergedViewCounts = computed(() => ({
  ...viewCounts.value,
  plugins: pluginSkillsCount.value,
}));

watch(
  () => appStore.locale,
  (newLocale) => {
    locale.value = newLocale;
  }
);

// 当技能列表发生变化时，同步刷新历史记录
// M12：浅 watch 数组引用 + length 即可覆盖 fetch/refresh（整体替换）与
// install push（长度变化）；深比较大数组每次变更开销大且无必要
watch(
  () => [skillsStore.skills, skillsStore.skills.length],
  () => {
    historyStore.fetchHistory();
  }
);

function handleGlobalKeydown(e: KeyboardEvent) {
  // L1：与 Ctrl+Z 同样排除可编辑目标——输入框内按 Ctrl+1/2 不应切走视图
  // （KeepAlive 下切换视图会让弹窗悬留在新视图之上）
  if (isEditableTarget(e.target)) return;

  // Ctrl/Cmd+1: 返回技能库（恢复上次子视图）
  if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key === "1") {
    e.preventDefault();
    appStore.setActiveView(appStore.lastSkillsView);
    return;
  }
  // Ctrl/Cmd+2: 历史记录
  if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key === "2") {
    e.preventDefault();
    appStore.setActiveView("history");
    return;
  }

  // Ctrl+Z: undo（仅历史视图且非可编辑目标）
  if (
    (e.ctrlKey || e.metaKey) &&
    !e.shiftKey &&
    e.key === "z" &&
    appStore.activeView === "history" &&
    !isEditableTarget(e.target)
  ) {
    e.preventDefault();
    if (historyStore.canUndo && historyStore.latestUndoableId) {
      // H4：必须 await——否则 fetchSkills 与后端 undo 竞态、失败也弹成功 toast
      handleUndoRedo("undo");
    }
    return;
  }

  // Ctrl+Shift+Z: redo（仅历史视图且非可编辑目标）
  if (
    (e.ctrlKey || e.metaKey) &&
    e.shiftKey &&
    e.key === "Z" &&
    appStore.activeView === "history" &&
    !isEditableTarget(e.target)
  ) {
    e.preventDefault();
    if (historyStore.canRedo && historyStore.latestRedoableId) {
      handleUndoRedo("redo");
    }
    return;
  }
}

/** 统一执行撤销/重做：await 化 + 失败 toast + 列表/agent/历史状态同步 */
async function handleUndoRedo(kind: "undo" | "redo") {
  const id = kind === "undo" ? historyStore.latestUndoableId : historyStore.latestRedoableId;
  if (!id) return;
  try {
    if (kind === "undo") {
      await historyStore.undoById(id);
      toast.show(t("history.undo_success"), "success");
    } else {
      await historyStore.redoById(id);
      toast.show(t("history.redo_success"), "success");
    }
    // 与其余变更路径保持双刷惯例（undo 可能摘除/重建 agent 链接）
    await Promise.all([skillsStore.fetchSkills(), agentsStore.fetchAgents()]);
    if ((appStore.config?.project_roots?.length ?? 0) > 0) void projectsStore.refresh();
    await historyStore.fetchHistory();
  } catch (error: unknown) {
    toast.show(String(error), "error");
  }
}

function isEditableTarget(target: EventTarget | null) {
  const el = target instanceof HTMLElement ? target : null;
  if (!el) return false;
  if (el.isContentEditable) return true;
  return Boolean(el.closest("input, textarea, select, [role='textbox']"));
}

function handleGlobalContextMenu(e: MouseEvent) {
  if (!isEditableTarget(e.target)) {
    e.preventDefault();
  }
}

let unlistenResize: (() => void) | null = null;
let unlistenScaleChange: (() => void) | null = null;
let unlistenTrayFilterErrors: (() => void) | null = null;

// 切换到异常筛选视图
async function switchToErrorFilter() {
  appStore.setActiveView("all");
  filterModel.clearFilters();
  filterModel.issues.value = new Set(["update_error"]);
  // 本会话尚未执行过检查时自动补一次，避免空转出"无结果"且无解释
  if (Object.keys(skillsStore.updateChecks).length === 0) {
    try {
      await skillsStore.checkAllSkillUpdates();
    } catch {
      // 检查失败时保持已筛选的视图，由空态提示兜底
    }
  }
}

onMounted(async () => {
  appStore.init();
  locale.value = appStore.locale;
  await appStore.fetchConfig();
  // v0.4：配置了项目根才拉取项目同步目标（只读派生列表；失败静默，
  // 详情页项目分区自行兜底重取）
  if ((appStore.config?.project_roots?.length ?? 0) > 0) {
    void projectsStore.fetchTargets();
  }
  await skillsStore.loadUpdateChecks();
  // 启动后台静默检查更新（不阻塞 UI；失败静默，托盘/徽章空态由 U12 兜底）
  if (appStore.config?.ui?.auto_check_updates !== false) {
    skillsStore.checkAllSkillUpdates().catch(() => {});
  }
  await agentsStore.fetchAgents();
  await skillsStore.fetchSkills();
  // 冗余清理：fetchIssues 管道已删除——detect_issues 结果无任何组件消费，
  // 问题展示全部走实时派生（has_conflict/has_dangling + manageFilters facet）
  await skillsStore.refreshPluginSkillsCount();
  await historyStore.fetchHistory();
  document.addEventListener("keydown", handleGlobalKeydown);
  document.addEventListener("contextmenu", handleGlobalContextMenu);
  unlistenResize = await appWindow.onResized(() => {
    window.dispatchEvent(new Event("resize"));
  });
  unlistenScaleChange = await appWindow.onScaleChanged(() => {
    window.dispatchEvent(new Event("resize"));
  });
  // 监听系统托盘的「更新异常」菜单点击事件
  unlistenTrayFilterErrors = await appWindow.listen("tray-filter-update-errors", () => {
    switchToErrorFilter();
  });
});

onUnmounted(() => {
  document.removeEventListener("keydown", handleGlobalKeydown);
  document.removeEventListener("contextmenu", handleGlobalContextMenu);
  unlistenResize?.();
  unlistenScaleChange?.();
  unlistenTrayFilterErrors?.();
});
</script>

<template>
  <AppLayout>
    <template #sidebar>
      <AppSidebar
        :active-view="appStore.activeView"
        :counts="mergedViewCounts"
        :filter-model="filterModel"
        :agents="detectedAgents"
        :facet-counts="filterModel.facetCounts.value"
        :agent-counts="filterModel.agentCounts.value"
        @select="appStore.setActiveView"
      />
    </template>

    <!-- v0.4（D8）：项目上下文 = 项目工作区（列表隔离 + 隐式目标）。
         ⚠ 注释不能放进 KeepAlive 直接子级——dev 编译器视为多子节点
         （`<KeepAlive> expects exactly one child component`），build 模式却静默。
         智能视图在侧边栏点击时已回落全局，这里只需判 scope。 -->
    <KeepAlive>
      <ProjectWorkspace
        v-if="appStore.isProjectScope && appStore.activeView !== 'history' && appStore.activeView !== 'settings' && appStore.activeView !== 'plugins'"
        :key="'project-workspace:' + (appStore.scopeRoot || '')"
        @back-to-global="appStore.setScopeContext('global')"
      />
      <PluginSkillsView
        v-else-if="appStore.activeView === 'plugins'"
        :key="'plugin-skills'"
      />
      <SkillsView
        v-else-if="appStore.activeView !== 'history' && appStore.activeView !== 'settings'"
        :key="'skills'"
        :view="skillsViewId"
        :filter-model="filterModel"
      />
      <HistoryTab v-else-if="appStore.activeView === 'history'" :key="'history'" />
      <SettingsPage v-else :key="'settings'" />
    </KeepAlive>

    <!-- 安装/补标来源弹窗：单一宿主（App 层）。三个视图都在 KeepAlive 里，
         若各自渲染弹窗，切视图时 teleported 遮罩会悬留在新视图之上 -->
    <InstallDialog
      v-if="appStore.installRequest"
      :bind-skill-id="appStore.installRequest.skillId ?? undefined"
      @close="appStore.closeInstallDialog()"
    />
  </AppLayout>
  <ToastContainer />
</template>
