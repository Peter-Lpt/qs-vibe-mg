<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useSkillsStore } from "../../stores/skills";
import { useToast } from "../../composables/useToast";
import type { Skill, SkillSource } from "../../types";
import SkeletonCard from "../common/SkeletonCard.vue";

const { t } = useI18n();
const skillsStore = useSkillsStore();
const toast = useToast();

const pluginSkills = ref<Skill[]>([]);
const loading = ref(false);
const searchQuery = ref("");
const checkingUpdates = ref(false);
const updateResults = ref<Record<string, { available: boolean; error?: string }>>({});
const updatingMarketplace = ref<string | null>(null);

// 是否显示已认领的技能：默认隐藏。
// 已认领技能同时存在于中心库（主列表）与插件缓存，默认双处展示会造成「重复」观感；
// 插件视图聚焦未认领的可导入项，需要核对时再打开开关。
const SHOW_ADOPTED_STORAGE_KEY = "vibe-plugin-show-adopted";
const showAdopted = ref(loadShowAdopted());

function loadShowAdopted(): boolean {
  try {
    return localStorage.getItem(SHOW_ADOPTED_STORAGE_KEY) === "true";
  } catch {
    return false;
  }
}

function saveShowAdopted() {
  try {
    localStorage.setItem(SHOW_ADOPTED_STORAGE_KEY, String(showAdopted.value));
  } catch {
    // 存储不可用时静默忽略
  }
}

function toggleShowAdopted() {
  showAdopted.value = !showAdopted.value;
  saveShowAdopted();
}

function isAdopted(skill: Skill): boolean {
  return skill.adopted === true;
}

// ── 插件身份解析 ─────────────────────────────────────────────
// 优先使用后端扫描时写入的插件身份字段（厂商/市场/插件名/版本），
// 兼容旧数据：回退到 from 前缀（claude-plugin:{marketplace}）推导。
interface PluginMeta {
  vendor: "claude" | "codex" | "other";
  marketplace: string;
  pluginName: string;
  version?: string;
}

function pluginSourceOf(skill: Skill): SkillSource | undefined {
  return skill.sources.find(
    (s) =>
      s.plugin_vendor === "claude" ||
      s.plugin_vendor === "codex" ||
      s.from.startsWith("claude-plugin:") ||
      s.from.startsWith("codex-plugin:")
  );
}

function getPluginMeta(skill: Skill): PluginMeta {
  const source = pluginSourceOf(skill);
  if (!source) return { vendor: "other", marketplace: skill.plugin_source || "unknown", pluginName: skill.plugin_source || "unknown" };
  const fromMarketplace =
    source.from.startsWith("claude-plugin:")
      ? source.from.slice("claude-plugin:".length)
      : source.from.startsWith("codex-plugin:")
        ? source.from.slice("codex-plugin:".length)
        : "";
  const marketplace = source.plugin_marketplace || fromMarketplace || skill.plugin_source || "unknown";
  const vendor: PluginMeta["vendor"] =
    source.plugin_vendor === "claude" || source.from.startsWith("claude-plugin:")
      ? "claude"
      : source.plugin_vendor === "codex" || source.from.startsWith("codex-plugin:")
        ? "codex"
        : "other";
  return {
    vendor,
    marketplace,
    // 插件名缺失时退回市场名（旧数据行为）
    pluginName: source.plugin_name || marketplace,
    version: source.plugin_version,
  };
}

function getMarketplaceName(skill: Skill): string | null {
  return getPluginMeta(skill).marketplace || null;
}

// ── 分组：厂商（Claude/Codex）→ 插件 → 技能 三级结构 ───────────
interface PluginGroup {
  key: string;
  /** 展示名：插件名（如 browser / ruflo-core），厂商由上级分组承担 */
  label: string;
  /** 市场名（与插件名不同时在组头展示 @marketplace） */
  marketplace: string;
  skills: Skill[];
}

interface VendorSection {
  key: string;
  /** 展示名：Claude / Codex / 其他来源 */
  name: string;
  groups: PluginGroup[];
  total: number;
}

const VENDOR_ORDER: Record<PluginMeta["vendor"], number> = { claude: 0, codex: 1, other: 2 };

function vendorDisplayName(vendor: PluginMeta["vendor"]): string {
  if (vendor === "claude") return "Claude";
  if (vendor === "codex") return "Codex";
  return t("plugins.vendor_other");
}

/** 模板用：厂商统计的展示名（v-for 对象键是 string，避免模板里写类型断言） */
function vendorStatName(vendor: string): string {
  const key = vendor as PluginMeta["vendor"];
  return vendorDisplayName(key);
}

/** 过滤 + 按厂商/插件两级分组 */
const vendorSections = computed<VendorSection[]>(() => {
  const list = filteredSkills.value;
  const byVendor = new Map<PluginMeta["vendor"], Map<string, PluginGroup>>();
  for (const skill of list) {
    const meta = getPluginMeta(skill);
    if (!byVendor.has(meta.vendor)) byVendor.set(meta.vendor, new Map());
    const groups = byVendor.get(meta.vendor)!;
    // 同一插件可能出现在多个市场（罕见）；key 含市场避免错误合并
    const key = `${meta.marketplace}/${meta.pluginName}`;
    if (!groups.has(key)) {
      groups.set(key, { key, label: meta.pluginName, marketplace: meta.marketplace, skills: [] });
    }
    groups.get(key)!.skills.push(skill);
  }
  return [...byVendor.entries()]
    .sort((a, b) => VENDOR_ORDER[a[0]] - VENDOR_ORDER[b[0]])
    .map(([vendor, groups]) => ({
      key: vendor,
      name: vendorDisplayName(vendor),
      groups: [...groups.values()].sort((a, b) => a.label.localeCompare(b.label)),
      total: [...groups.values()].reduce((sum, g) => sum + g.skills.length, 0),
    }));
});

// 头部统计：按厂商拆分的技能数（始终基于全量，不随搜索抖动）
const vendorStats = computed(() =>
  pluginSkills.value.reduce<Record<string, number>>((acc, s) => {
    const vendor = getPluginMeta(s).vendor;
    acc[vendor] = (acc[vendor] ?? 0) + 1;
    return acc;
  }, {})
);

const filteredSkills = computed(() => {
  let list = pluginSkills.value;
  if (!showAdopted.value) {
    list = list.filter((s) => !isAdopted(s));
  }
  const query = searchQuery.value.trim().toLowerCase();
  if (!query) return list;
  return list.filter((s) => {
    const meta = getPluginMeta(s);
    return (
      s.name.toLowerCase().includes(query) ||
      s.id.toLowerCase().includes(query) ||
      s.description.toLowerCase().includes(query) ||
      meta.pluginName.toLowerCase().includes(query) ||
      meta.marketplace.toLowerCase().includes(query)
    );
  });
});

const adoptedHiddenCount = computed(
  () => pluginSkills.value.filter((s) => isAdopted(s)).length
);

// 搜索时强制全展开，让命中项直接可见；清空后恢复记忆的折叠状态
const searching = computed(() => searchQuery.value.trim().length > 0);

// ── 折叠状态持久化（厂商级 + 插件组级各一套） ────────────────
const COLLAPSED_STORAGE_KEY = "vibe-plugin-groups-collapsed";
const VENDOR_COLLAPSED_STORAGE_KEY = "vibe-plugin-vendors-collapsed";

const expandedGroups = ref<Set<string>>(new Set());
const expandedVendors = ref<Set<string>>(new Set());

function loadCollapsedKeys(storageKey: string): string[] | null {
  try {
    const raw = localStorage.getItem(storageKey);
    if (raw === null) return null;
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return null;
    return parsed.filter((k): k is string => typeof k === "string");
  } catch {
    return null;
  }
}

function saveCollapsedKeys(storageKey: string, allKeys: string[], expanded: Set<string>) {
  try {
    const collapsed = allKeys.filter((k) => !expanded.has(k));
    localStorage.setItem(storageKey, JSON.stringify(collapsed));
  } catch {
    // 存储不可用时静默忽略
  }
}

// 应用折叠状态：有持久化状态时按持久化状态展开；否则默认展开全部厂商、
// 仅展开含可用更新的插件组（首次使用的引导策略）
function applyExpansionState() {
  const groupKeys = vendorSections.value.flatMap((s) => s.groups.map((g) => g.key));
  const vendorKeys = vendorSections.value.map((s) => s.key);

  const savedVendors = loadCollapsedKeys(VENDOR_COLLAPSED_STORAGE_KEY);
  expandedVendors.value =
    savedVendors === null
      ? new Set(vendorKeys)
      : new Set(vendorKeys.filter((k) => !savedVendors.includes(k)));

  const savedGroups = loadCollapsedKeys(COLLAPSED_STORAGE_KEY);
  if (savedGroups === null) {
    expandedGroups.value = new Set(
      vendorSections.value
        .flatMap((s) => s.groups)
        .filter((g) => g.skills.some((s) => updateResults.value[s.id]?.available))
        .map((g) => g.key)
    );
  } else {
    expandedGroups.value = new Set(groupKeys.filter((k) => !savedGroups.includes(k)));
  }
}

function toggleVendor(key: string) {
  const next = new Set(expandedVendors.value);
  if (next.has(key)) next.delete(key);
  else next.add(key);
  expandedVendors.value = next;
  saveCollapsedKeys(
    VENDOR_COLLAPSED_STORAGE_KEY,
    vendorSections.value.map((s) => s.key),
    next
  );
}

function toggleGroup(key: string) {
  const next = new Set(expandedGroups.value);
  if (next.has(key)) next.delete(key);
  else next.add(key);
  expandedGroups.value = next;
  saveCollapsedKeys(
    COLLAPSED_STORAGE_KEY,
    vendorSections.value.flatMap((s) => s.groups.map((g) => g.key)),
    next
  );
}

function isVendorExpanded(key: string): boolean {
  return searching.value || expandedVendors.value.has(key);
}

function isGroupExpanded(key: string): boolean {
  return searching.value || expandedGroups.value.has(key);
}

async function fetchPluginSkills() {
  if (loading.value) return;
  loading.value = true;
  try {
    pluginSkills.value = await skillsStore.fetchPluginSkills();
    // 自动检查已认领 plugin 的更新（使用 TTL 缓存），随后应用折叠状态
    await autoCheckUpdates();
    applyExpansionState();
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    loading.value = false;
  }
}

// 自动检查更新（使用 TTL 缓存，进入页面时调用）
async function autoCheckUpdates() {
  const adoptedSkills = pluginSkills.value.filter((s) => s.adopted === true);
  if (adoptedSkills.length === 0) return;
  try {
    const results = await skillsStore.checkPluginUpdates(adoptedSkills.map((s) => s.id));
    updateResults.value = results;
  } catch {
    // 静默失败，不打扰用户
  }
}

async function handleAdopt(skillId: string) {
  try {
    await skillsStore.adoptPluginSkill(skillId);
    toast.show(t("plugins.adopt_success"), "success");
    // 默认隐藏已认领：直接从本地列表移除；若当前处于「显示已认领」模式则保留并刷新状态
    if (!showAdopted.value) {
      pluginSkills.value = pluginSkills.value.filter((s) => s.id !== skillId);
      const nonEmptyGroups = new Set(vendorSections.value.flatMap((s) => s.groups.map((g) => g.key)));
      expandedGroups.value = new Set([...expandedGroups.value].filter((k) => nonEmptyGroups.has(k)));
    } else {
      const updated = await skillsStore.fetchPluginSkills();
      pluginSkills.value = updated;
    }
  } catch (e: unknown) {
    toast.show(String(e), "error");
  }
}

// 手动检查已认领的 plugin skills 是否有更新（强制刷新，忽略 TTL）
// L15：改为并发执行（后端 check 本身并发语义），多插件时不再串行等待
async function checkAllPluginUpdates() {
  checkingUpdates.value = true;
  try {
    const adoptedSkills = pluginSkills.value.filter((s) => s.adopted === true);
    const results: Record<string, { available: boolean; error?: string }> = {};
    await Promise.all(
      adoptedSkills.map(async (skill) => {
        try {
          const check = await skillsStore.checkSkillUpdate(skill.id, true); // force = true
          results[skill.id] = { available: check.available, error: check.error };
        } catch (e) {
          results[skill.id] = { available: false, error: String(e) };
        }
      })
    );
    updateResults.value = results;
    const availableCount = Object.values(results).filter((r) => r.available).length;
    if (availableCount > 0) {
      toast.show(t("plugins.updates_found", { count: availableCount }), "info");
    } else {
      toast.show(t("plugins.no_updates_found"), "success");
    }
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    checkingUpdates.value = false;
  }
}

// 更新同一 marketplace 的所有 plugin skills
async function handleUpdateMarketplace(marketplace: string) {
  updatingMarketplace.value = marketplace;
  try {
    const updatedIds = await skillsStore.updatePluginSkillsFromMarketplace(marketplace);
    toast.show(t("plugins.marketplace_updated", { count: updatedIds.length, marketplace }), "success");
    // 清除已更新的 skill 的更新状态
    const newResults = { ...updateResults.value };
    for (const id of updatedIds) {
      delete newResults[id];
    }
    updateResults.value = newResults;
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    updatingMarketplace.value = null;
  }
}

onMounted(() => {
  fetchPluginSkills();
});
</script>

<template>
  <div class="space-y-4">
    <!-- 统计概览 -->
    <section class="workspace-panel !p-3">
      <div class="flex items-center gap-3">
        <div class="flex items-center gap-2">
          <Puzzle :size="16" style="color: var(--c-plugin, #8b5cf6);" />
          <h2 class="text-sm font-semibold" style="color: var(--c-text-strong);">
            {{ t("plugins.view_title") }}
          </h2>
        </div>
        <span
          class="rounded-full px-2 py-0.5 text-xs"
          style="background: var(--c-plugin-light, rgba(139, 92, 246, 0.15)); color: var(--c-plugin, #8b5cf6);"
        >
          {{ filteredSkills.length }}
        </span>
        <!-- 按厂商的技能数分布 -->
        <span v-if="!searching" class="hidden items-center gap-2 text-[11px] md:flex" style="color: var(--c-text-secondary);">
          <template v-for="(stat, vendor) in vendorStats" :key="vendor">
            <span class="inline-flex items-center gap-1">
              <Package :size="11" style="color: var(--c-plugin, #8b5cf6);" />
              {{ vendorStatName(vendor) }} {{ stat }}
            </span>
          </template>
        </span>
        <div class="ml-auto flex items-center gap-1">
          <button
            v-if="adoptedHiddenCount > 0"
            class="action-toolbar-icon"
            :class="{ 'opacity-60': !showAdopted }"
            :title="showAdopted ? t('plugins.hide_adopted') : t('plugins.show_adopted')"
            @click="toggleShowAdopted"
          >
            <Eye v-if="!showAdopted" :size="15" />
            <EyeOff v-else :size="15" />
          </button>
          <button
            class="action-toolbar-icon disabled:opacity-50 disabled:cursor-not-allowed"
            :title="t('plugins.check_all_updates')"
            :disabled="loading || checkingUpdates"
            @click="checkAllPluginUpdates"
          >
            <CloudDownload :size="15" :class="{ 'animate-spin': checkingUpdates }" />
          </button>
          <button
            class="action-toolbar-icon disabled:opacity-50 disabled:cursor-not-allowed"
            :title="t('manage.refresh')"
            :disabled="loading"
            @click="fetchPluginSkills"
          >
            <RefreshCw :size="15" :class="{ 'animate-spin': loading }" />
          </button>
        </div>
      </div>
    </section>

    <!-- 搜索 -->
    <section class="workspace-panel !p-3">
      <div class="relative min-w-0">
        <Search
          :size="14"
          class="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2"
          style="color: var(--c-text-secondary);"
        />
        <input
          v-model="searchQuery"
          :placeholder="t('skills.search')"
          class="toolbar-control w-full rounded-md py-2 pl-9 pr-9 text-xs outline-none transition-colors"
        />
        <button
          v-if="searchQuery"
          type="button"
          class="absolute right-2 top-1/2 inline-flex -translate-y-1/2 items-center justify-center rounded-full p-1"
          style="color: var(--c-text-secondary);"
          @click="searchQuery = ''"
        >
          <X :size="13" />
        </button>
      </div>
    </section>

    <!-- Loading -->
    <div v-if="loading" class="space-y-3">
      <SkeletonCard v-for="i in 3" :key="i" />
    </div>

    <!-- Empty -->
    <section v-else-if="filteredSkills.length === 0" class="manage-empty-state">
      <div class="manage-empty-icon">
        <Puzzle :size="28" style="color: var(--c-plugin, #8b5cf6);" />
      </div>
      <h3>{{ t("plugins.empty") }}</h3>
      <p>{{ t("plugins.view_hint") }}</p>
    </section>

    <!-- 厂商 → 插件 → 技能 三级列表 -->
    <template v-else>
      <section v-for="section in vendorSections" :key="section.key" class="plugin-vendor-section">
        <!-- 厂商级折叠头 -->
        <div
          class="group flex cursor-pointer select-none items-center gap-2 rounded-md px-2 py-1.5 hover:bg-[var(--c-surface-hover)]"
          @click="toggleVendor(section.key)"
        >
          <ChevronRight
            :size="14"
            class="shrink-0 transition-transform"
            :style="{
              color: 'var(--c-plugin, #8b5cf6)',
              transform: isVendorExpanded(section.key) ? 'rotate(90deg)' : 'rotate(0deg)',
            }"
          />
          <Package :size="14" class="shrink-0" style="color: var(--c-plugin, #8b5cf6);" />
          <span class="text-xs font-bold tracking-wide" style="color: var(--c-text-strong);">
            {{ section.name }}
          </span>
          <span
            class="rounded-full px-1.5 text-[10px]"
            style="background: var(--c-plugin-light, rgba(139, 92, 246, 0.15)); color: var(--c-plugin, #8b5cf6);"
          >{{ section.total }}</span>
          <span class="text-[10px]" style="color: var(--c-text-secondary);">
            {{ t("plugins.plugin_count", { count: section.groups.length }) }}
          </span>
        </div>

        <!-- 插件组列表（带层级引导线） -->
        <div v-if="isVendorExpanded(section.key)" class="plugin-vendor-body ml-3 mt-1 space-y-3 border-l pl-3">
          <div v-for="group in section.groups" :key="group.key">
            <!-- 插件级折叠头 -->
            <div
              class="flex cursor-pointer select-none items-center gap-2 rounded-md px-2 py-1.5 hover:bg-[var(--c-surface-hover)]"
              @click="toggleGroup(group.key)"
            >
              <ChevronRight
                :size="13"
                class="shrink-0 transition-transform"
                :style="{
                  color: 'var(--c-plugin, #8b5cf6)',
                  transform: isGroupExpanded(group.key) ? 'rotate(90deg)' : 'rotate(0deg)',
                }"
              />
              <Puzzle :size="13" class="shrink-0" style="color: var(--c-plugin, #8b5cf6);" />
              <span class="text-[12px] font-semibold" style="color: var(--c-text-strong);">
                {{ group.label }}
              </span>
              <!-- 市场名与插件名不同时补充展示，避免同名插件跨市场混淆 -->
              <span
                v-if="group.marketplace && group.marketplace !== group.label"
                class="text-[10px]"
                style="color: var(--c-text-secondary);"
              >
                @{{ group.marketplace }}
              </span>
              <span
                class="rounded-full px-1.5 text-[9px]"
                style="background: var(--c-plugin-light, rgba(139, 92, 246, 0.15)); color: var(--c-plugin, #8b5cf6);"
              >{{ group.skills.length }}</span>
            </div>

            <!-- 技能卡 -->
            <div v-if="isGroupExpanded(group.key)" class="mt-1.5 space-y-2">
              <div
                v-for="skill in group.skills"
                :key="skill.id"
                class="plugin-skill-card"
              >
                <div class="flex items-center gap-3 px-3.5 py-3">
                  <Puzzle :size="14" class="shrink-0" style="color: var(--c-plugin, #8b5cf6);" />
                  <span class="text-sm font-medium truncate flex-1" style="color: var(--c-text-strong);">
                    {{ skill.name || skill.id }}
                  </span>
                  <!-- 版本徽章：来自插件缓存的版本目录 -->
                  <span
                    v-if="getPluginMeta(skill).version"
                    class="text-[10px] px-1.5 py-0.5 rounded shrink-0 font-mono"
                    style="background: var(--c-surface-hover, rgba(127,127,127,0.12)); color: var(--c-text-secondary);"
                    :title="t('plugins.version_badge')"
                  >
                    v{{ getPluginMeta(skill).version }}
                  </span>
                  <!-- Plugin 启用/禁用状态 -->
                  <span
                    v-if="skill.plugin_enabled === false"
                    class="text-[10px] px-1.5 py-0.5 rounded font-medium shrink-0 flex items-center gap-1"
                    style="background: var(--c-danger-light, rgba(239, 68, 68, 0.15)); color: var(--c-danger, #ef4444);"
                  >
                    <XCircle :size="10" />
                    {{ t("plugins.disabled") }}
                  </span>
                  <!-- 已认领状态 -->
                  <span
                    v-if="isAdopted(skill)"
                    class="text-[10px] px-1.5 py-0.5 rounded font-medium shrink-0"
                    style="background: var(--c-success-light, rgba(34, 197, 94, 0.15)); color: var(--c-success);"
                  >
                    {{ t("plugins.adopted") }}
                  </span>
                  <span
                    v-else
                    class="text-[10px] px-1.5 py-0.5 rounded font-medium shrink-0"
                    style="background: var(--c-plugin-light, rgba(139, 92, 246, 0.15)); color: var(--c-plugin, #8b5cf6);"
                  >
                    {{ t("manage.status_plugin") }}
                  </span>
                  <!-- 更新可用状态 -->
                  <span
                    v-if="isAdopted(skill) && updateResults[skill.id]?.available"
                    class="text-[10px] px-1.5 py-0.5 rounded font-medium shrink-0 flex items-center gap-1"
                    style="background: var(--c-warning-light, rgba(234, 179, 8, 0.15)); color: var(--c-warning, #eab308);"
                  >
                    <CloudDownload :size="10" />
                    {{ t("plugins.update_available") }}
                  </span>
                  <!-- 更新异常提示（如插件已被卸载） -->
                  <span
                    v-if="isAdopted(skill) && updateResults[skill.id]?.error"
                    class="text-[10px] px-1.5 py-0.5 rounded font-medium shrink-0 flex items-center gap-1 cursor-help"
                    style="background: var(--c-danger-light, rgba(239, 68, 68, 0.15)); color: var(--c-danger, #ef4444);"
                    :title="updateResults[skill.id]?.error"
                  >
                    <TriangleAlert :size="10" />
                    {{ t("manage.status_update_error") }}
                  </span>
                  <button
                    v-if="!isAdopted(skill)"
                    class="h-6 px-2 flex items-center justify-center rounded cursor-pointer transition-colors text-[10px] font-medium shrink-0 hover:brightness-110"
                    style="background: var(--c-plugin-light, rgba(139, 92, 246, 0.15)); color: var(--c-plugin, #8b5cf6);"
                    :title="t('plugins.adopt_to_library')"
                    @click.stop="handleAdopt(skill.id)"
                  >
                    <DownloadCloud :size="12" class="mr-1" />
                    {{ t("plugins.adopt") }}
                  </button>
                  <!-- 更新按钮（已认领且有更新可用时显示） -->
                  <button
                    v-if="isAdopted(skill) && updateResults[skill.id]?.available && getMarketplaceName(skill)"
                    class="h-6 px-2 flex items-center justify-center rounded cursor-pointer transition-colors text-[10px] font-medium shrink-0 hover:brightness-110"
                    style="background: var(--c-warning-light, rgba(234, 179, 8, 0.15)); color: var(--c-warning, #eab308);"
                    :title="t('plugins.update_marketplace')"
                    :disabled="updatingMarketplace === getMarketplaceName(skill)"
                    @click.stop="handleUpdateMarketplace(getMarketplaceName(skill)!)"
                  >
                    <RefreshCw :size="12" class="mr-1" :class="{ 'animate-spin': updatingMarketplace === getMarketplaceName(skill) }" />
                    {{ t("plugins.update_marketplace_scope", { marketplace: getMarketplaceName(skill) }) }}
                  </button>
                </div>
                <div v-if="skill.description" class="plugin-desc px-3.5 pb-3 text-[11px]" style="color: var(--c-text-secondary);">
                  {{ skill.description }}
                </div>
              </div>
            </div>
          </div>
        </div>
      </section>
    </template>
  </div>
</template>

<style scoped>
/* 厂商分区之间的分隔 */
.plugin-vendor-section + .plugin-vendor-section {
  margin-top: 14px;
}

/* 厂商内容区的层级引导线 */
.plugin-vendor-body {
  border-color: var(--c-border, rgba(139, 92, 246, 0.25));
}

.plugin-skill-card {
  border-radius: 8px;
  border: 1px solid var(--c-border, rgba(139, 92, 246, 0.25));
  background: var(--c-plugin-light, rgba(139, 92, 246, 0.05));
  transition: box-shadow 0.15s ease, border-color 0.15s ease;
}

.plugin-skill-card:hover {
  border-color: var(--c-plugin, #8b5cf6);
  box-shadow: 0 2px 8px rgba(139, 92, 246, 0.1);
}

/* 描述固定两行截断：-webkit-line-clamp 负责省略号；
   max-height(2×行高) 兜底硬裁，即使 clamp 失效也绝不超过两行 */
.plugin-desc {
  display: -webkit-box;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 2;
  line-clamp: 2;
  line-height: 1.5;
  max-height: 3em;
  overflow: hidden;
}
</style>
