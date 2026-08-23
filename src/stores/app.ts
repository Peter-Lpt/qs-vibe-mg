import { defineStore } from "pinia";
import { ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { AppConfig, ProjectRootSuggestion, SmartViewId, ViewId } from "../types";

export type ThemeMode = "system" | "light" | "dark";
export type Locale = "zh" | "en" | "zh-TW";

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

  function setActiveView(view: ViewId) {
    activeView.value = view;
    if (view !== "history" && view !== "settings") {
      lastSkillsView.value = view as SmartViewId;
      persist("vibe-last-skills-view", view);
    }
    persist("vibe-active-view", view);
  }

  function applyTheme(mode: ThemeMode) {
    const root = document.documentElement;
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
  }

  async function fetchProjectRootSuggestions() {
    projectRootSuggestions.value = await invoke<ProjectRootSuggestion[]>("suggest_project_roots");
  }

  async function updateProjectRoots(projectRoots: string[]) {
    config.value = await invoke<AppConfig>("update_config", {
      projectRoots,
    });
    await fetchProjectRootSuggestions();
  }

  async function updateUiConfig(patch: { autoCheckUpdates?: boolean }) {
    config.value = await invoke<AppConfig>("update_config", {
      autoCheckUpdates: patch.autoCheckUpdates,
    });
  }

  return {
    theme,
    locale,
    resolvedTheme,
    config,
    projectRootSuggestions,
    activeView,
    lastSkillsView,
    setActiveView,
    setTheme,
    setLocale,
    init,
    fetchConfig,
    fetchProjectRootSuggestions,
    updateProjectRoots,
    updateUiConfig,
  };
});
