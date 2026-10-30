import { defineStore } from "pinia";
import { computed, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { AppConfig, ProjectRootSuggestion, SmartViewId, ViewId } from "../types";

export type ThemeMode = "system" | "light" | "dark";
export type Locale = "zh" | "en" | "zh-TW";

/** v0.4（§6.3/D1）：库→项目分发的默认方式，白名单与后端 update_config 一致 */
export type ProjectDeployMode = "copy" | "symlink";

/** updateProjectRoots 的回执：作用域是否因根被移除而回落全局 */
export interface ProjectRootsUpdateResult {
  scopeFellBack: boolean;
}

/**
 * v0.4（D5/D9）：作用域上下文。「全局」= 现状默认体验（完全不变）；
 * 项目上下文 = 列表只显示该项目技能、所有动作隐式指向当前项目。
 * 纯前端上下文层——后端零改动（进入项目上下文 = 强制过滤 + 隐式目标）。
 */
export type ScopeContext = "global" | { root: string };

const SCOPE_STORAGE_KEY = "vibe-scope-context";

/** 读取持久化的作用域；root 是否有效由 config.project_roots 校验后决定回落 */
function readStoredScope(): ScopeContext {
  let raw: string | null = null;
  try {
    raw = localStorage.getItem(SCOPE_STORAGE_KEY);
  } catch {
    return "global";
  }
  if (!raw) return "global";
  if (raw === "global") return "global";
  try {
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed.root === "string" && parsed.root.trim()) {
      return { root: parsed.root };
    }
  } catch {
    /* fall through */
  }
  return "global";
}

export const useAppStore = defineStore("app", () => {
  // 3.2：theme/locale 白名单校验——脏值（手改/旧版残留）会让 applyTheme
  // 加上未知 class 导致全部 CSS 变量失效、页面样式裸奔
  const THEMES: readonly ThemeMode[] = ["system", "light", "dark"];
  const LOCALES: readonly Locale[] = ["zh", "en", "zh-TW"];

  function readStoredTheme(): ThemeMode {
    const stored = localStorage.getItem("vibe-theme");
    return stored && (THEMES as readonly string[]).includes(stored)
      ? (stored as ThemeMode)
      : "system";
  }
  function readStoredLocale(): Locale {
    const stored = localStorage.getItem("vibe-locale");
    return stored && (LOCALES as readonly string[]).includes(stored)
      ? (stored as Locale)
      : "zh";
  }

  const theme = ref<ThemeMode>(readStoredTheme());
  const locale = ref<Locale>(readStoredLocale());

  /**
   * 安装/补标来源弹窗的请求位（宿主统一在 App.vue 渲染，避免三个 KeepAlive 视图各自挂一份）。
   * skillId 非空 = 绑定入口：后端 overwrite=true + expected_skill_id=skillId。
   */
  const installRequest = ref<{ skillId: string | null } | null>(null);
  function openInstallDialog(skillId?: string) {
    installRequest.value = { skillId: skillId ?? null };
  }
  function closeInstallDialog() {
    installRequest.value = null;
  }
  const scopeContext = ref<ScopeContext>(readStoredScope());
  const resolvedTheme = ref<"light" | "dark">("light");
  const config = ref<AppConfig | null>(null);
  const projectRootSuggestions = ref<ProjectRootSuggestion[]>([]);

  // ── 视图状态（v0.3：activeTab → activeView，统一 setter + 持久化） ──
  const VIEW_IDS: readonly ViewId[] = [
    "all",
    "attention",
    "linked",
    "unlinked",
    "plugins",
    "history",
    "settings",
  ];
  function isValidViewId(value: string | null): value is ViewId {
    return value !== null && (VIEW_IDS as readonly string[]).includes(value);
  }
  function isValidSmartViewId(value: string | null): value is SmartViewId {
    return isValidViewId(value) && value !== "history";
  }

  // 旧 key "vibe-active-tab" 一次性迁移：manage（含 legacy overview/symlink/skills/agents/dashboard）→ "all"；history → "history"
  const storedView = localStorage.getItem("vibe-active-view");
  const legacyTab = localStorage.getItem("vibe-active-tab");
  const initialView: ViewId = isValidViewId(storedView)
    ? storedView
    : legacyTab === "history"
      ? "history"
      : "all";
  // 5.2：迁移完成后删除旧键——否则「一次性迁移」名不副实，
  // 用户清掉新键后 legacy 状态会意外复活
  if (legacyTab !== null) {
    localStorage.removeItem("vibe-active-tab");
  }

  const storedLastSkillsView = localStorage.getItem("vibe-last-skills-view");
  const activeView = ref<ViewId>(initialView);
  const lastSkillsView = ref<SmartViewId>(
    isValidSmartViewId(storedLastSkillsView) ? storedLastSkillsView : "all"
  );

  /** localStorage 写入安全包装：WebView 存储被禁时 setItem 会抛异常打断调用链 */
  function persist(key: string, value: string) {
    try {
      localStorage.setItem(key, value);
    } catch {
      // 存储不可用时静默降级（会话内状态仍然生效）
    }
  }

  function writeScopeStorage(value: string) {
    persist(SCOPE_STORAGE_KEY, value);
  }

  function setScopeContext(ctx: ScopeContext) {
    scopeContext.value = ctx;
    if (ctx === "global") writeScopeStorage("global");
    else writeScopeStorage(JSON.stringify({ root: ctx.root }));
  }

  const isProjectScope = computed(
    () => typeof scopeContext.value === "object" && scopeContext.value !== null
  );
  const scopeRoot = computed(() =>
    isProjectScope.value ? (scopeContext.value as { root: string }).root : null
  );

  /**
   * 项目根被移除时自动回落全局（D5/D9 验收口径）。
   * 在 fetchConfig / updateProjectRoots 之后调用；配置未加载时不误伤。
   */
  function validateScopeContext() {
    const root = scopeRoot.value;
    if (!root) return;
    const roots = config.value?.project_roots ?? [];
    const norm = (p: string) => p.trim().replace(/\\+/g, "/").replace(/\/+$/, "");
    const hit = roots.some((r) => norm(r) === norm(root));
    if (!hit) setScopeContext("global");
  }

  function setActiveView(view: ViewId) {
    activeView.value = view;
    if (view !== "history" && view !== "settings") {
      lastSkillsView.value = view as SmartViewId;
      persist("vibe-last-skills-view", view);
    }
    persist("vibe-active-view", view);
  }

  let themeSwitchTimer: number | undefined;

  function applyTheme(mode: ThemeMode) {
    const root = document.documentElement;
    // 主题切换过渡：只在切换瞬间给根节点挂 class，避免给全站常驻 transition
    root.classList.add("theme-switching");
    window.clearTimeout(themeSwitchTimer);
    themeSwitchTimer = window.setTimeout(() => {
      root.classList.remove("theme-switching");
    }, 280);
    root.classList.remove("light", "dark");

    if (mode === "system") {
      const prefersDark = window.matchMedia(
        "(prefers-color-scheme: dark)"
      ).matches;
      const resolved = prefersDark ? "dark" : "light";
      root.classList.add(resolved);
      resolvedTheme.value = resolved;
    } else {
      root.classList.add(mode);
      resolvedTheme.value = mode;
    }
  }

  function setTheme(mode: ThemeMode) {
    theme.value = mode;
    persist("vibe-theme", mode);
    applyTheme(mode);
  }

  function setLocale(loc: Locale) {
    locale.value = loc;
    persist("vibe-locale", loc);
  }


  function init() {
    applyTheme(theme.value);

    window
      .matchMedia("(prefers-color-scheme: dark)")
      .addEventListener("change", () => {
        if (theme.value === "system") {
          applyTheme("system");
        }
      });
  }

  async function fetchConfig() {
    config.value = await invoke<AppConfig>("get_config");
    // v0.4：项目根被移除时作用域自动回落全局（启动与设置保存共用此入口）
    validateScopeContext();
  }

  async function fetchProjectRootSuggestions() {
    projectRootSuggestions.value = await invoke<ProjectRootSuggestion[]>("suggest_project_roots");
  }

  /**
   * 评审遗漏-5：项目根配置变更后的联动刷新。
   * 组件不 invoke，联动全部经 store；projects / skills 用动态 import 规避
   * app ← projects → skills ← agents 之间可能的模块循环（store 间调用在函数内发生，Pinia 允许）。
   */
  async function refreshAfterProjectRootsChange(): Promise<ProjectRootsUpdateResult> {
    const scopeBefore = scopeRoot.value;
    try {
      // ① 配置根变了 → 派生的项目目标列表必须重取（旧列表仍含已移除的根）
      const { useProjectsStore } = await import("./projects");
      await useProjectsStore().fetchTargets();
      // ② 技能列表含 project 来源，根变了结果就变；不阻塞设置页的保存回执
      const { useSkillsStore } = await import("./skills");
      void useSkillsStore()
        .refreshSkills()
        .catch((e: unknown) => console.error("refreshSkills after roots change failed:", e));
    } catch (e: unknown) {
      console.error("Failed to refresh after project roots change:", e);
    }
    // ③ config.value 被 update_config 直接替换，这里补一次 fetchConfig 里的同款回落校验：
    //    当前作用域 root 不在新 roots 里 → 自动回落全局
    validateScopeContext();
    return { scopeFellBack: scopeBefore !== null && scopeRoot.value === null };
  }

  async function updateProjectRoots(projectRoots: string[]): Promise<ProjectRootsUpdateResult> {
    config.value = await invoke<AppConfig>("update_config", {
      projectRoots,
    });
    await fetchProjectRootSuggestions();
    return await refreshAfterProjectRootsChange();
  }

  /** v0.4（D1/§7.5）：设置库→项目分发的默认方式（copy 默认 / symlink 高级） */
  async function updateProjectDeployMode(mode: ProjectDeployMode) {
    config.value = await invoke<AppConfig>("update_config", {
      projectDeployModeDefault: mode,
    });
  }

  /**
   * v0.4（§7.6）：设置某个项目根的默认分发子目录；subdir=null 清除该项（回到「选一次并记忆」）。
   * 键为配置里的 root 原样字符串，后端自行归一（trim + `\` → `/`）。
   */
  async function setProjectSubdirDefault(root: string, subdir: string | null) {
    config.value = await invoke<AppConfig>("set_project_subdir_default", {
      root,
      subdir,
    });
  }

  async function updateUiConfig(patch: { autoCheckUpdates?: boolean }) {
    config.value = await invoke<AppConfig>("update_config", {
      autoCheckUpdates: patch.autoCheckUpdates,
    });
  }

  return {
    theme,
    locale,
    installRequest,
    openInstallDialog,
    closeInstallDialog,
    resolvedTheme,
    config,
    projectRootSuggestions,
    scopeContext,
    isProjectScope,
    scopeRoot,
    setScopeContext,
    validateScopeContext,
    activeView,
    lastSkillsView,
    setActiveView,
    setTheme,
    setLocale,
    init,
    fetchConfig,
    fetchProjectRootSuggestions,
    updateProjectRoots,
    updateProjectDeployMode,
    setProjectSubdirDefault,
    updateUiConfig,
  };
});
