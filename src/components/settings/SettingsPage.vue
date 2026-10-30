<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useAppStore, type Locale, type ProjectDeployMode, type ThemeMode } from "../../stores/app";
import { useAgentsStore } from "../../stores/agents";
import { useProjectsStore } from "../../stores/projects";
import { open } from "@tauri-apps/plugin-dialog";
import { useToast } from "../../composables/useToast";
import { useCloseBehavior, CLOSE_BEHAVIORS } from "../../composables/useCloseBehavior";
import { useEscapeKey } from "../../composables/useEscapeKey";
import ConfirmDialog from "../common/ConfirmDialog.vue";
import AgentCard from "./AgentCard.vue";

const { t } = useI18n();
const appStore = useAppStore();
const agentsStore = useAgentsStore();
const projectsStore = useProjectsStore();
const toast = useToast();

const themes: { value: ThemeMode; labelKey: string }[] = [
  { value: "system", labelKey: "settings.theme_system" },
  { value: "light", labelKey: "settings.theme_light" },
  { value: "dark", labelKey: "settings.theme_dark" },
];

const locales: { value: Locale; label: string }[] = [
  { value: "zh", label: "中文" },
  { value: "en", label: "English" },
  { value: "zh-TW", label: "繁體中文" },
];

// 关闭行为：共享单例状态（见 useCloseBehavior）
const { closeBehavior, setCloseBehavior } = useCloseBehavior();

const showMigrateConfirm = ref(false);
const pendingPath = ref("");
const savingPath = ref(false);
const pathError = ref<string | null>(null);
const savingProjectRoots = ref(false);
const projectRootsText = ref("");
const projectRootsLoaded = ref(false);
const projectRootsList = computed(() => parseProjectRoots(projectRootsText.value));
const showProjectRootsAdvanced = ref(false);

function handleThemeChange(mode: ThemeMode) {
  appStore.setTheme(mode);
}

function handleLocaleChange(loc: Locale) {
  appStore.setLocale(loc);
}

// 应用自身未接入更新源（无 tauri-plugin-updater），原先的「检查更新」按钮点了只弹
// 「暂不支持」= 假入口，已改为静态说明文案，不再提供可点击的假动作。

function parseProjectRoots(text: string) {
  return Array.from(
    new Set(
      text
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean),
    ),
  );
}

async function loadProjectRoots() {
  try {
    await appStore.fetchConfig();
    await appStore.fetchProjectRootSuggestions();
    projectRootsText.value = (appStore.config?.project_roots ?? []).join("\n");
    // 子目录概览数据：App.vue 启动时只在「配置了根」时拉取，这里补齐「先开设置页后配根」的时机
    if (
      (appStore.config?.project_roots?.length ?? 0) > 0 &&
      projectsStore.targets.length === 0 &&
      !projectsStore.loading
    ) {
      void projectsStore.fetchTargets();
    }
  } catch (e: unknown) {
    console.error("Failed to load config:", e);
  } finally {
    projectRootsLoaded.value = true;
  }
}

async function saveProjectRoots() {
  savingProjectRoots.value = true;
  try {
    // 联动（评审遗漏-5）在 store 内：fetchTargets + refreshSkills + 作用域回落校验
    const result = await appStore.updateProjectRoots(projectRootsList.value);
    toast.show(t("settings.project_roots_saved"), "success");
    // 作用域回落是 store 内的静默行为，给一条可见回执
    if (result.scopeFellBack) toast.show(t("settings.project_scope_fallback"), "info");
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    savingProjectRoots.value = false;
  }
}

async function addProjectRoot() {
  try {
    const selected = await open({
      directory: true,
      multiple: false,
      title: t("settings.project_roots_pick"),
    });
    if (!selected) return;
    const next = new Set(projectRootsList.value);
    next.add(String(selected));
    projectRootsText.value = Array.from(next).join("\n");
  } catch (e: unknown) {
    console.error("Failed to open project root picker:", e);
  }
}

async function addSuggestedRoot(root: string) {
  const next = new Set(projectRootsList.value);
  next.add(root);
  projectRootsText.value = Array.from(next).join("\n");
}

function removeProjectRoot(root: string) {
  projectRootsText.value = projectRootsList.value.filter((item) => item !== root).join("\n");
}

function detectCurrentFolder(root: string) {
  const suggestion = appStore.projectRootSuggestions.find((item) => item.path === root);
  return suggestion?.is_current ?? false;
}

// ── v0.4（M3）：项目作用域设置——分发默认方式 + 每根默认子目录 + 子目录概览 ──
// v0.4 重构：子目录候选不再有前端硬编码清单——一律取自 projectsStore.targets
// （后端按「启用的 agent」派生 + 通用裸 skills，含「将创建」候选）。

/** Junction 是 Windows 专属概念：该提示只在 Windows 显示 */
const isWindowsPlatform = /windows|win32|win64/i.test(
  `${navigator.platform} ${navigator.userAgent}`
);

const deployModeOptions: { value: ProjectDeployMode; labelKey: string }[] = [
  { value: "copy", labelKey: "projects.deployModeCopy" },
  { value: "symlink", labelKey: "projects.deployModeSymlink" },
];

// 后端白名单外的脏值（旧配置/手改 JSON）一律按默认 copy 显示
const currentDeployMode = computed<ProjectDeployMode>(() =>
  appStore.config?.project_deploy_mode_default === "symlink" ? "symlink" : "copy"
);
const savingDeployMode = ref(false);

async function handleDeployModeChange(mode: ProjectDeployMode) {
  if (savingDeployMode.value || mode === currentDeployMode.value) return;
  savingDeployMode.value = true;
  try {
    await appStore.updateProjectDeployMode(mode);
    toast.show(t("settings.save") + " ✓", "success");
  } catch (e: unknown) {
    toast.show(String(e), "error");
    // 写失败不假装成功：以实际落盘配置回正选中项
    await appStore.fetchConfig().catch(() => {});
  } finally {
    savingDeployMode.value = false;
  }
}

/** root 归一：与后端 normalize_root_str 同口径（trim + `\` → `/`），并容忍尾分隔符 */
function normalizeRootKey(root: string) {
  return root.trim().replace(/\\/g, "/").replace(/\/+$/, "");
}

/** 某项目根的默认分发子目录（配置键 = 归一后的 root 原样字符串）；'' = 未设置 */
function subdirDefaultFor(root: string) {
  const map = appStore.config?.project_subdir_defaults ?? {};
  for (const key of [root, normalizeRootKey(root)]) {
    const value = map[key];
    if (value) return value;
  }
  return "";
}

const savingSubdirRoot = ref<string | null>(null);

async function handleSubdirDefaultChange(event: Event, root: string) {
  const el = event.target as HTMLSelectElement;
  const value = el.value;
  // Vue 不会在绑定值未变时回写 DOM：失败/并发时手动把下拉恢复到配置真值
  const revert = () => {
    el.value = subdirDefaultFor(root);
  };
  if (savingSubdirRoot.value) {
    revert();
    return;
  }
  savingSubdirRoot.value = root;
  try {
    // 空值 = 「未设置」→ 传 null 清除该根的记忆项（§7.6 回到「选一次并记忆」）
    await appStore.setProjectSubdirDefault(root, value || null);
  } catch (e: unknown) {
    toast.show(String(e), "error");
    revert();
  } finally {
    savingSubdirRoot.value = null;
  }
}

/** 某根下真实存在的技能子目录（数据来自 projectsStore.targets，保存根后联动刷新） */
function existingTargetsFor(root: string) {
  const key = normalizeRootKey(root);
  return projectsStore.targets.filter(
    (tg) => tg.exists && normalizeRootKey(tg.root) === key
  );
}

/**
 * 某项目根的「默认子目录」下拉候选：targets 中该根全部 subdir（含 exists=false 的
 * 「将创建」候选，list_project_targets(includeMissing=true) 派生），按 targets 现有
 * 顺序去重。targets 为空 = fetchTargets 尚未回填 → 下拉退化为禁用态 + title 提示。
 */
function subdirOptionsFor(root: string): string[] {
  const key = normalizeRootKey(root);
  const out: string[] = [];
  const seen = new Set<string>();
  for (const tg of projectsStore.targets) {
    if (normalizeRootKey(tg.root) !== key) continue;
    if (!seen.has(tg.subdir)) {
      seen.add(tg.subdir);
      out.push(tg.subdir);
    }
  }
  return out;
}

/**
 * 遗留值兜底：当前配置值不在候选里（如旧版 .github/skills、已禁用 agent 的目录），
 * 或根尚未出现在 targets——仍渲染一个带「（当前）」后缀的 option，不静默吞值，
 * 用户可经原 setProjectSubdirDefault 流程切走或清除。
 */
function legacySubdirFor(root: string): string {
  const current = subdirDefaultFor(root);
  if (!current || subdirOptionsFor(root).includes(current)) return "";
  return current;
}

/** 下拉是否有可选项（无候选且无遗留值 → 禁用态，等 targets 回填） */
function hasSubdirChoices(root: string): boolean {
  return subdirOptionsFor(root).length > 0 || legacySubdirFor(root) !== "";
}

async function pickVibePath() {
  try {
    const selected = await open({
      directory: true,
      multiple: false,
      title: t("settings.pick_vibe_path"),
    });
    if (selected) {
      pendingPath.value = selected;
      showMigrateConfirm.value = true;
    }
  } catch (e: unknown) {
    console.error("Failed to open directory picker:", e);
  }
}

async function handleMigrate(migrate: boolean) {
  savingPath.value = true;
  pathError.value = null;
  try {
    await agentsStore.setVibeSkillsPath(pendingPath.value, migrate);
    showMigrateConfirm.value = false;
    pendingPath.value = "";
    // 迁移后旧 agent 链接全部失效，提示用户重新链接
    if (migrate) toast.show(t("settings.migrate_relink_hint"), "info");
  } catch (e: unknown) {
    pathError.value = String(e);
  } finally {
    savingPath.value = false;
  }
}

// H5：点"否"只关闭对话框，不执行 set_vibe_skills_path（不迁移也不切路径）
function cancelMigrate() {
  showMigrateConfirm.value = false;
  pendingPath.value = "";
}

const projectRootsCount = computed(() => projectRootsList.value.length);

// ── Agent 管理 ──
const showAddAgent = ref(false);
const addAgentName = ref("");
const addAgentPath = ref("");
const addAgentDetectDir = ref("");
// M13：表单校验失败不再静默 return——显示 inline 错误
const addAgentError = ref<string | null>(null);
const editingAgentId = ref<string | null>(null);

function startAddAgent() {
  showAddAgent.value = true;
  addAgentName.value = "";
  addAgentPath.value = "";
  addAgentDetectDir.value = "";
  addAgentError.value = null;
}

function cancelAddAgent() {
  showAddAgent.value = false;
}

// M13：添加 Agent 弹窗此前不接 Esc（与其它弹窗行为不一致）
useEscapeKey(() => {
  if (showAddAgent.value) cancelAddAgent();
});

async function confirmAddAgent() {
  if (!addAgentName.value.trim() || !addAgentPath.value.trim()) {
    addAgentError.value = !addAgentName.value.trim()
      ? t("agents.name_required")
      : t("agents.skills_dir_required");
    return;
  }
  try {
    await agentsStore.addCustomAgentWithOptions(
      addAgentName.value.trim(),
      addAgentPath.value.trim(),
      addAgentDetectDir.value.trim() || undefined
    );
    showAddAgent.value = false;
    toast.show(t("settings.save") + " ✓", "success");
  } catch (e: unknown) {
    toast.show(String(e), "error");
  }
}

async function pickAddAgentDir() {
  try {
    const selected = await open({ directory: true, multiple: false, title: t("settings.agent_pick_dir") });
    if (selected) {
      const path = Array.isArray(selected) ? selected[0] : selected;
      addAgentPath.value = String(path).replace(/\\/g, "/");
    }
  } catch (e: unknown) {
    console.error(e);
  }
}

async function pickAddAgentDetectDir() {
  try {
    const selected = await open({ directory: true, multiple: false, title: t("settings.agent_detect_dir") });
    if (selected) {
      const path = Array.isArray(selected) ? selected[0] : selected;
      addAgentDetectDir.value = String(path).replace(/\\/g, "/");
    }
  } catch (e: unknown) {
    console.error(e);
  }
}

function handleEditAgent(agentId: string) {
  editingAgentId.value = agentId;
}

function handleCancelEdit() {
  editingAgentId.value = null;
}

async function handleSaveAgent(
  agentId: string,
  updates: { name: string; skillsDir: string; detectDir: string | null }
) {
  if (!updates.name.trim() || !updates.skillsDir.trim()) return;
  try {
    await agentsStore.updateAgent(agentId, {
      name: updates.name,
      skillsDir: updates.skillsDir,
      detectDir: updates.detectDir,
    });
    editingAgentId.value = null;
  } catch (e: unknown) {
    toast.show(String(e), "error");
  }
}

// H5：删除自定义 agent 是破坏性操作——先记录待删对象，确认后再执行
const pendingRemoveAgent = ref<{ id: string; name: string } | null>(null);

function requestRemoveAgent(agent: { id: string; name: string }) {
  pendingRemoveAgent.value = agent;
}

async function confirmRemoveAgent() {
  const agent = pendingRemoveAgent.value;
  pendingRemoveAgent.value = null;
  if (!agent) return;
  await removeAgent(agent.id);
}

async function removeAgent(agentId: string) {
  try {
    await agentsStore.removeCustomAgent(agentId);
  } catch (e: unknown) {
    toast.show(String(e), "error");
  }
}

async function toggleAgentEnabled(agent: { id: string; enabled: boolean; name: string }) {
  try {
    await agentsStore.updateAgent(agent.id, { enabled: !agent.enabled });
    toast.show(
      agent.enabled
        ? t("settings.agent_disabled_toast", { name: agent.name })
        : t("settings.agent_enabled_toast", { name: agent.name }),
      "success"
    );
  } catch (e: unknown) {
    toast.show(String(e), "error");
  }
}

// 内置 / 自定义分组（组内：已检测优先、启用优先）
function rankAgent(a: { detected: boolean; enabled: boolean }) {
  return (a.detected ? 0 : 1) * 2 + (a.enabled ? 0 : 1);
}
const builtinAgents = computed(() =>
  agentsStore.agents.filter((a) => a.auto_detected).sort((a, b) => rankAgent(a) - rankAgent(b))
);
const customAgents = computed(() =>
  agentsStore.agents.filter((a) => !a.auto_detected).sort((a, b) => rankAgent(a) - rankAgent(b))
);

async function rescanAgents() {
  try {
    await agentsStore.fetchAgents();
    toast.show(t("settings.agent_rescan_done"), "success");
  } catch (e: unknown) {
    toast.show(String(e), "error");
  }
}

// 版本号动态获取（冗余清理：此前显示 i18n 里硬编码的 "v0.3"，与 package.json 0.3.1 漂移）
const appVersion = ref("");
onMounted(async () => {
  void loadProjectRoots();
  try {
    const { getVersion } = await import("@tauri-apps/api/app");
    appVersion.value = `v${await getVersion()}`;
  } catch {
    appVersion.value = "";
  }
});

// 启动时自动检查更新开关（U11）
async function handleAutoCheckUpdatesChange(enabled: boolean) {
  try {
    await appStore.updateUiConfig({ autoCheckUpdates: enabled });
    toast.show(
      enabled ? t("settings.auto_check_enabled") : t("settings.auto_check_disabled"),
      "success"
    );
  } catch (e: unknown) {
    toast.show(String(e), "error");
  }
}
</script>

<template>
  <div>
    <h2 class="text-base font-semibold mb-5" style="color: var(--c-text);">{{ t('settings.title') }}</h2>

    <div class="space-y-5">
      <!-- ── 通用设置 ── -->
      <div class="settings-group">
        <div class="settings-group-title">{{ t('settings.section_general') }}</div>
        <div class="space-y-4">
      <!-- 版本 -->
      <section class="settings-card-row space-y-0">
        <div class="flex items-center justify-between gap-3">
          <div>
            <div class="text-xs font-medium" style="color: var(--c-text);">{{ t('settings.version_info') }}</div>
          </div>
          <span
            class="version-badge num"
            :title="t('settings.update_manual_hint')"
          >v{{ appVersion || '—' }}</span>
        </div>
        <p class="mt-2 text-[11px] leading-4" style="color: var(--c-text-tertiary);">
          {{ t('settings.update_manual_hint') }}
        </p>
        <label class="mt-3 flex items-center gap-2 cursor-pointer select-none">
          <input
            type="checkbox"
            class="accent-[var(--c-primary)]"
            :checked="appStore.config?.ui?.auto_check_updates !== false"
            @change="handleAutoCheckUpdatesChange(($event.target as HTMLInputElement).checked)"
          />
          <span class="text-[11px]" style="color: var(--c-text-secondary);">{{ t('settings.auto_check_updates') }}</span>
        </label>
      </section>

      <!-- 主题 -->
      <div class="settings-card-row">
        <label class="text-xs font-medium block mb-2" style="color: var(--c-text);">{{ t('settings.theme') }}</label>
        <div class="option-group">
          <button
            v-for="th in themes"
            :key="th.value"
            class="option-group__item"
            :class="{ 'is-active': appStore.theme === th.value }"
            @click="handleThemeChange(th.value)"
          >
            {{ t(th.labelKey) }}
          </button>
        </div>
      </div>

      <!-- 语言 -->
      <div class="settings-card-row">
        <label class="text-xs font-medium block mb-2" style="color: var(--c-text);">{{ t('settings.language') }}</label>
        <div class="option-group">
          <button
            v-for="loc in locales"
            :key="loc.value"
            class="option-group__item"
            :class="{ 'is-active': appStore.locale === loc.value }"
            @click="handleLocaleChange(loc.value)"
          >
            {{ loc.label }}
          </button>
        </div>
      </div>

      <!-- 关闭按钮行为 -->
      <div class="settings-card-row">
        <label class="text-xs font-medium block mb-2" style="color: var(--c-text);">{{ t('settings.close_behavior') }}</label>
        <p class="text-[11px] mb-2" style="color: var(--c-text-secondary);">{{ t('settings.close_behavior_hint') }}</p>
        <div class="option-group">
          <button
            v-for="opt in CLOSE_BEHAVIORS"
            :key="opt.value"
            class="option-group__item"
            :class="{ 'is-active': closeBehavior === opt.value }"
            @click="setCloseBehavior(opt.value)"
          >
            {{ t(opt.labelKey) }}
          </button>
        </div>
      </div>
        </div>
      </div>

      <!-- ── 技能库与项目 ── -->
      <div class="settings-group">
        <div class="settings-group-title">{{ t('settings.section_library') }}</div>
        <div class="space-y-4">

      <!-- 技能库路径 -->
      <div class="settings-card-row">
        <label class="text-xs font-medium block mb-2" style="color: var(--c-text);">{{ t('settings.vibe_skills_path') }}</label>
        <button class="path-picker" @click="pickVibePath">
          <FolderOpen :size="14" class="shrink-0" style="color: var(--c-text-secondary);" />
          <span class="min-w-0 flex-1 truncate text-left">{{ t('settings.pick_vibe_path') }}</span>
          <span class="path-picker__hint">{{ t('settings.vibe_skills_path_hint') }}</span>
        </button>
      </div>

      <!-- 项目根目录 -->
      <div class="settings-card-row">
        <div class="flex items-center justify-between mb-2">
          <label class="text-xs font-medium" style="color: var(--c-text);">{{ t('settings.project_roots') }}</label>
          <div class="flex gap-2">
            <button
              class="mini-button"
              @click="addProjectRoot"
            >
              {{ t('settings.project_roots_pick') }}
            </button>
            <button
              class="mini-button"
              @click="showProjectRootsAdvanced = !showProjectRootsAdvanced"
            >
              {{ showProjectRootsAdvanced ? t('settings.project_roots_advanced_hide') : t('settings.project_roots_advanced_show') }}
            </button>
          </div>
        </div>
        <p class="text-[11px] mb-2" style="color: var(--c-text-secondary);">{{ t('settings.project_roots_hint') }}</p>
        <div class="space-y-2">
          <div
            v-if="appStore.projectRootSuggestions.length > 0"
            class="rounded-md border p-2.5 space-y-2"
            style="border-color: var(--c-border); background: var(--c-surface-muted);"
          >
            <div class="text-[11px] font-medium" style="color: var(--c-text-secondary);">{{ t('settings.project_roots_suggestions') }}</div>
            <div
              v-for="suggestion in appStore.projectRootSuggestions"
              :key="suggestion.path"
              class="flex items-center gap-2 justify-between text-[11px]"
            >
              <div class="min-w-0 flex-1">
                <div class="truncate" style="color: var(--c-text);">{{ suggestion.is_current ? t('settings.project_roots_current') : suggestion.path }}</div>
                <div class="truncate" style="color: var(--c-text-tertiary);">
                  <span v-if="suggestion.matched_dirs.length > 0">{{ suggestion.matched_dirs.join(', ') }}</span>
                  <span v-else>{{ t('settings.project_roots_suggestion_hint') }}</span>
                </div>
              </div>
              <button
                class="mini-button shrink-0"
                @click="addSuggestedRoot(suggestion.path)"
              >
                {{ t('settings.project_roots_add') }}
              </button>
            </div>
          </div>
          <div v-if="projectRootsList.length > 0" class="space-y-1.5">
            <div
              v-for="root in projectRootsList"
              :key="root"
              class="rounded-md border px-3 py-2 text-[11px]"
              style="border-color: var(--c-border); background: var(--c-surface-muted); color: var(--c-text-secondary);"
            >
              <div class="flex items-start justify-between gap-3">
                <div class="min-w-0 flex-1">
                  <div class="truncate" style="color: var(--c-text);">{{ root }}</div>
                  <div class="truncate" style="color: var(--c-text-tertiary);">{{ detectCurrentFolder(root) ? t('settings.project_roots_current') : t('settings.project_roots_added') }}</div>
                  <!-- v0.4（M3）：技能子目录概览——只列真实存在的目录及其技能数 -->
                  <div v-if="existingTargetsFor(root).length > 0" class="mt-1.5 flex flex-wrap items-center gap-1.5">
                    <span class="text-[10px]" style="color: var(--c-text-tertiary);">{{ t('projects.subdirLabel') }}:</span>
                    <span
                      v-for="tg in existingTargetsFor(root)"
                      :key="tg.subdir"
                      class="rounded-full px-1.5 py-0.5 text-[10px]"
                      style="background: var(--c-surface-hover); color: var(--c-text-secondary);"
                      :title="t('projects.skillCount', { count: tg.skill_count })"
                    >
                      {{ tg.subdir }} <span style="color: var(--c-text-tertiary);">({{ tg.skill_count }})</span>
                    </span>
                  </div>
                </div>
                <div class="shrink-0 flex flex-col items-end gap-1">
                  <span class="text-[10px]" style="color: var(--c-text-tertiary);">{{ t('projects.subdirDefault') }}</span>
                  <select
                    :value="subdirDefaultFor(root)"
                    :disabled="savingSubdirRoot === root || !hasSubdirChoices(root)"
                    class="max-w-[180px] rounded-md border px-2 py-1 text-[11px]"
                    :class="hasSubdirChoices(root) ? 'cursor-pointer' : 'cursor-not-allowed opacity-60'"
                    style="background: var(--c-bg); border-color: var(--c-border); color: var(--c-text);"
                    :title="hasSubdirChoices(root) ? t('projects.subdirDefaultHint') : t('settings.project_subdir_loading')"
                    @change="handleSubdirDefaultChange($event, root)"
                  >
                    <option value="">{{ t('settings.project_subdir_unset') }}</option>
                    <option v-for="sub in subdirOptionsFor(root)" :key="sub" :value="sub">{{ sub }}</option>
                    <!-- 遗留值（不在派生候选中，如旧 .github/skills / 已禁用 agent 目录）：带「（当前）」后缀兜底渲染 -->
                    <option v-if="legacySubdirFor(root)" :value="legacySubdirFor(root)">
                      {{ t('settings.project_subdir_current_suffix', { sub: legacySubdirFor(root) }) }}
                    </option>
                  </select>
                  <button class="cursor-pointer hover:opacity-80 transition-colors" style="color: var(--c-danger);" :title="t('settings.project_roots_remove')" @click="removeProjectRoot(root)">&times;</button>
                </div>
              </div>
              <!-- 未设置：分发时先让用户选一次子目录并记住（§7.6） -->
              <p v-if="!subdirDefaultFor(root)" class="mt-1 text-[10px]" style="color: var(--c-text-tertiary);">{{ t('settings.project_subdir_unset_hint') }}</p>
            </div>
          </div>
          <p v-else class="text-[11px]" style="color: var(--c-text-tertiary);">{{ t('settings.project_roots_empty') }}</p>
        </div>
        <details v-if="showProjectRootsAdvanced" class="mt-3">
          <summary class="text-[11px] cursor-pointer" style="color: var(--c-text-secondary);">{{ t('settings.project_roots_advanced_title') }}</summary>
          <textarea
            v-model="projectRootsText"
            rows="4"
            class="w-full mt-2 px-3 py-2 text-xs rounded-md border outline-none resize-none transition-colors"
            style="background: var(--c-surface); border-color: var(--c-border); color: var(--c-text);"
            :placeholder="t('settings.project_roots_placeholder')"
          />
        </details>
        <div class="flex items-center justify-between mt-2">
          <span class="text-[11px]" style="color: var(--c-text-tertiary);">{{ t('settings.project_roots_count', { count: projectRootsCount }) }}</span>
          <button
            class="px-3 py-1.5 text-[11px] rounded-md border cursor-pointer hover:opacity-80 transition-colors"
            style="border-color: var(--c-border); color: var(--c-text); background: var(--c-surface);"
            :disabled="savingProjectRoots"
            @click="saveProjectRoots"
          >
            {{ savingProjectRoots ? t('app.loading') : t('settings.save_project_roots') }}
          </button>
        </div>
        <p v-if="!projectRootsLoaded" class="text-[11px] mt-1" style="color: var(--c-text-tertiary);">{{ t('settings.project_roots_loading') }}</p>
      </div>

      <!-- v0.4（D1/§7.5）：库→项目分发的默认方式（copy 默认 / symlink 高级） -->
      <div>
        <label class="text-xs font-medium block mb-2" style="color: var(--c-text);">{{ t('settings.project_deploy_mode_default') }}</label>
        <div class="flex gap-2">
          <button
            v-for="opt in deployModeOptions"
            :key="opt.value"
            type="button"
            class="px-3 py-1.5 text-xs rounded-md border cursor-pointer transition-colors disabled:opacity-60"
            :style="{
              background: currentDeployMode === opt.value ? 'var(--c-primary)' : 'var(--c-surface)',
              color: currentDeployMode === opt.value ? 'white' : 'var(--c-text)',
              borderColor: currentDeployMode === opt.value ? 'var(--c-primary)' : 'var(--c-border)',
            }"
            :aria-pressed="currentDeployMode === opt.value"
            :disabled="savingDeployMode"
            @click="handleDeployModeChange(opt.value)"
          >
            {{ t(opt.labelKey) }}
            <span v-if="opt.value === 'symlink'" class="opacity-70">· {{ t('projects.sectionAdvanced') }}</span>
          </button>
        </div>
        <p class="text-[11px] mt-2" style="color: var(--c-text-secondary);">{{ t('projects.deployModeSymlinkGitNote') }}</p>
        <p v-if="isWindowsPlatform" class="text-[11px] mt-1" style="color: var(--c-text-tertiary);">{{ t('settings.project_deploy_mode_no_junction') }}</p>
      </div>
        </div>
      </div>

      <!-- ── Agent 管理 ── -->
      <div class="settings-group">
        <div class="settings-group-title">{{ t('settings.section_agents') }}</div>

      <!-- Agents -->
      <div>
        <div class="flex items-center justify-between gap-2 mb-2">
          <div>
            <label class="text-xs font-medium" style="color: var(--c-text);">{{ t('settings.agents') }}</label>
            <p class="text-[11px] mt-0.5" style="color: var(--c-text-secondary);">{{ t('settings.agents_hint') }}</p>
          </div>
          <div class="flex gap-2 shrink-0">
            <button
              class="mini-button"
              @click="rescanAgents"
            >
              <RefreshCw :size="11" class="inline mr-1" />
              {{ t('settings.agent_rescan') }}
            </button>
            <button
              class="px-2.5 py-1 text-[11px] rounded-md cursor-pointer font-medium transition-colors"
              style="background: var(--c-primary); color: white;"
              @click="startAddAgent"
            >
              + {{ t('agents.add') }}
            </button>
          </div>
        </div>

        <template v-if="agentsStore.agents.length > 0">
          <!-- 内置 Agent -->
          <div v-if="builtinAgents.length > 0" class="mb-3">
            <div class="agent-group-title">{{ t('settings.group_builtin') }} · {{ builtinAgents.length }}</div>
            <div class="agent-table">
              <div class="agent-table-grid agent-table__head px-3 py-1.5">
                <span>{{ t('settings.agent_col_agent') }}</span>
                <span>{{ t('settings.agent_col_status') }}</span>
                <span>{{ t('settings.agent_skills_dir') }}</span>
                <span class="text-right">{{ t('settings.agent_col_actions') }}</span>
              </div>
              <AgentCard
                v-for="agent in builtinAgents"
                :key="agent.id"
                :agent="agent"
                :editing="editingAgentId === agent.id"
                @edit="handleEditAgent(agent.id)"
                @cancel-edit="handleCancelEdit"
                @save="(updates) => handleSaveAgent(agent.id, updates)"
                @toggle-enabled="toggleAgentEnabled(agent)"
                @remove="removeAgent(agent.id)"
              />
            </div>
          </div>

          <!-- 自定义 Agent -->
          <div v-if="customAgents.length > 0">
            <div class="agent-group-title">{{ t('settings.group_custom') }} · {{ customAgents.length }}</div>
            <div class="agent-table">
              <div class="agent-table-grid agent-table__head px-3 py-1.5">
                <span>{{ t('settings.agent_col_agent') }}</span>
                <span>{{ t('settings.agent_col_status') }}</span>
                <span>{{ t('settings.agent_skills_dir') }}</span>
                <span class="text-right">{{ t('settings.agent_col_actions') }}</span>
              </div>
              <AgentCard
                v-for="agent in customAgents"
                :key="agent.id"
                :agent="agent"
                :editing="editingAgentId === agent.id"
                @edit="handleEditAgent(agent.id)"
                @cancel-edit="handleCancelEdit"
                @save="(updates) => handleSaveAgent(agent.id, updates)"
                @toggle-enabled="toggleAgentEnabled(agent)"
                @remove="requestRemoveAgent(agent)"
              />
            </div>
          </div>
        </template>
        <p v-else class="text-[11px]" style="color: var(--c-text-tertiary);">{{ t('agents.no_agents') }}</p>
      </div>
      </div>
    </div>

    <!-- 添加 Agent 弹窗 -->
    <Teleport to="body">
      <div
        v-if="showAddAgent"
        class="modal-backdrop fixed inset-0 z-50 flex items-center justify-center p-4"
        @click.self="cancelAddAgent"
      >
        <div class="modal-shell flex w-full max-w-md flex-col">
          <div class="modal-header shrink-0">
            <h3 class="text-sm font-semibold" style="color: var(--c-text);">{{ t('settings.agent_add_title') }}</h3>
            <button
              class="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md"
              style="color: var(--c-text-secondary);"
              type="button"
              @click="cancelAddAgent"
            >&times;</button>
          </div>
          <div class="min-h-0 flex-1 overflow-y-auto p-4 space-y-2">
            <p v-if="addAgentError" class="text-[11px]" style="color: var(--c-danger);" role="alert">{{ addAgentError }}</p>
            <input
              v-model="addAgentName"
              class="w-full px-2.5 py-2 text-xs rounded-md border outline-none transition-colors"
              style="background: var(--c-bg); border-color: var(--c-border); color: var(--c-text);"
              :placeholder="t('settings.agent_name_placeholder')"
              autofocus
              @keydown.enter="confirmAddAgent"
            />
            <div class="flex gap-1.5">
              <input
                v-model="addAgentPath"
                class="flex-1 px-2.5 py-2 text-xs rounded-md border outline-none transition-colors"
                style="background: var(--c-bg); border-color: var(--c-border); color: var(--c-text);"
                :placeholder="t('settings.agent_path_placeholder')"
                @keydown.enter="confirmAddAgent"
              />
              <button
                class="px-2.5 py-1.5 text-[11px] rounded-md border cursor-pointer shrink-0 hover:opacity-80 transition-colors"
                style="border-color: var(--c-border); color: var(--c-text); background: var(--c-surface);"
                @click="pickAddAgentDir"
              >{{ t('settings.agent_pick_dir') }}</button>
            </div>
            <div class="flex gap-1.5">
              <input
                v-model="addAgentDetectDir"
                class="flex-1 px-2.5 py-2 text-xs rounded-md border outline-none transition-colors"
                style="background: var(--c-bg); border-color: var(--c-border); color: var(--c-text);"
                :placeholder="t('settings.agent_detect_dir_placeholder')"
                @keydown.enter="confirmAddAgent"
              />
              <button
                class="px-2.5 py-1.5 text-[11px] rounded-md border cursor-pointer shrink-0 hover:opacity-80 transition-colors"
                style="border-color: var(--c-border); color: var(--c-text); background: var(--c-surface);"
                @click="pickAddAgentDetectDir"
              >{{ t('settings.agent_pick_dir') }}</button>
            </div>
          </div>
          <div class="flex shrink-0 items-center justify-end gap-2 border-t px-4 py-2.5" style="border-color: var(--c-border);">
            <button
              class="rounded-md px-3 py-1.5 text-[11px] cursor-pointer"
              style="color: var(--c-text-secondary); border: 1px solid var(--c-border);"
              @click="cancelAddAgent"
            >{{ t('settings.agent_add_cancel') }}</button>
            <button
              class="rounded-md px-4 py-1.5 text-[11px] font-medium cursor-pointer"
              style="background: var(--c-primary); color: white;"
              @click="confirmAddAgent"
            >{{ t('settings.agent_add_confirm') }}</button>
          </div>
        </div>
      </div>
    </Teleport>

    <ConfirmDialog
      v-if="showMigrateConfirm"
      :title="t('settings.migrate_title')"
      :message="t('settings.migrate_confirm')"
      :confirm-text="savingPath ? t('app.loading') : t('settings.migrate_yes')"
      :cancel-text="t('settings.migrate_no')"
      :error="pathError"
      :disabled="savingPath"
      @confirm="handleMigrate(true)"
      @cancel="cancelMigrate"
    />

    <!-- H5：删除自定义 agent 确认 -->
    <ConfirmDialog
      v-if="pendingRemoveAgent"
      :title="t('agents.remove')"
      :message="t('agents.remove_confirm', { name: pendingRemoveAgent.name })"
      :confirm-text="t('agents.remove')"
      :danger="true"
      @confirm="confirmRemoveAgent"
      @cancel="pendingRemoveAgent = null"
    />
  </div>
</template>

<style scoped>
.settings-card-row {
  padding: 12px 14px;
  border-radius: var(--radius-lg);
  border: 1px solid var(--c-border);
  background: var(--c-surface);
  box-shadow: var(--shadow-sm);
}

.mini-button {
  padding: 4px 10px;
  border-radius: var(--radius-md);
  border: 1px solid var(--c-border);
  background: var(--c-surface);
  color: var(--c-text);
  font-size: 11px;
  cursor: pointer;
  transition:
    background-color var(--dur-fast) var(--ease-out),
    border-color var(--dur-fast) var(--ease-out),
    box-shadow var(--dur-fast) var(--ease-out),
    transform var(--dur-fast) var(--ease-out);
}

.mini-button:hover {
  border-color: color-mix(in srgb, var(--c-primary) 30%, var(--c-border));
  background: var(--c-surface-hover);
}

.mini-button:active {
  transform: scale(0.98);
}

.settings-group-title {
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.06em;
  color: var(--c-text-secondary);
  padding-bottom: 6px;
  border-bottom: 1px solid var(--c-border-subtle);
  margin-bottom: 10px;
}

.version-badge {
  display: inline-flex;
  align-items: center;
  padding: 2px 8px;
  border-radius: 999px;
  font-size: 11px;
  font-weight: 600;
  color: var(--c-primary);
  background: var(--c-primary-light);
  border: 1px solid color-mix(in srgb, var(--c-primary) 20%, transparent);
}

/* 分段控件：主题/语言/关闭行为共用，替代三组各自为政的描边按钮 */
.option-group {
  display: inline-flex;
  gap: 2px;
  padding: 3px;
  border-radius: 10px;
  background: var(--c-surface-muted);
  border: 1px solid var(--c-border-subtle);
}

.option-group__item {
  padding: 5px 12px;
  border-radius: 8px;
  font-size: 12px;
  line-height: 1.35;
  cursor: pointer;
  border: 1px solid transparent;
  color: var(--c-text-secondary);
  background: transparent;
  transition:
    background-color var(--dur-fast) var(--ease-out),
    color var(--dur-fast) var(--ease-out),
    border-color var(--dur-fast) var(--ease-out),
    box-shadow var(--dur-fast) var(--ease-out);
}

.option-group__item:hover:not(.is-active) {
  background: var(--c-surface-hover);
  color: var(--c-text);
}

.option-group__item:active:not(.is-active) {
  transform: scale(0.98);
}

.option-group__item.is-active {
  background: var(--c-surface);
  color: var(--c-primary);
  font-weight: 600;
  border-color: color-mix(in srgb, var(--c-primary) 24%, var(--c-border));
  box-shadow: var(--shadow-sm);
}

/* 数据目录：看起来像可点击的动作行，而不是空格子输入框 */
.path-picker {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  padding: 8px 12px;
  border-radius: var(--radius-md);
  border: 1px solid var(--c-border);
  background: var(--c-surface);
  color: var(--c-text);
  font-size: 12px;
  cursor: pointer;
  transition:
    border-color var(--dur-fast) var(--ease-out),
    background-color var(--dur-fast) var(--ease-out),
    box-shadow var(--dur-fast) var(--ease-out);
}

.path-picker:hover {
  border-color: color-mix(in srgb, var(--c-primary) 34%, var(--c-border));
  background: var(--c-surface-hover);
  box-shadow: var(--shadow-sm);
}

.path-picker .path-picker__hint {
  font-size: 11px;
  color: var(--c-text-tertiary);
  white-space: nowrap;
}

.agent-group-title {
  font-size: 10px;
  font-weight: 500;
  text-transform: uppercase;
  letter-spacing: 0.04em;
  color: var(--c-text-tertiary);
  margin-bottom: 6px;
}
</style>
