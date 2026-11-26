<script setup lang="ts">
import { computed, onActivated, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useSkillsStore } from "../../stores/skills";
import { useProjectsStore } from "../../stores/projects";
import { useAppStore } from "../../stores/app";
import { normalizeProjectPath } from "../../composables/useSkillProjectStatus";
import { useToast } from "../../composables/useToast";
import type {
  MarketplaceUpgradeReport,
  PluginMarketplaceSync,
  Skill,
  SkillSource,
  SyncTarget,
} from "../../types";
import AppDialog from "../common/AppDialog.vue";
import SkeletonCard from "../common/SkeletonCard.vue";

const { t } = useI18n();
const skillsStore = useSkillsStore();
const projectsStore = useProjectsStore();
const appStore = useAppStore();
const toast = useToast();

const pluginSkills = ref<Skill[]>([]);
const loading = ref(false);
const searchQuery = ref("");
const checkingUpdates = ref(false);
const updateResults = ref<Record<string, { available: boolean; error?: string }>>({});
const checkingMarkets = ref<Set<string>>(new Set());
// 正在跑一键「更新市场」的市场（兼防并发；组头按钮据此显示分步文案并禁用）
const upgradingMarkets = ref<Set<string>>(new Set());
// 正在更新单个技能的行（行内「更新」按钮各自 busy，互不牵连）
const updatingSkillIds = ref<Set<string>>(new Set());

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

// 用户手动忽略的更新检测（本地偏好，仅影响提示的显示）
const IGNORED_UPDATES_STORAGE_KEY = "vibe-plugin-update-ignored";
const ignoredUpdates = ref<Set<string>>(loadIgnoredUpdates());

function loadIgnoredUpdates(): Set<string> {
  try {
    const raw = localStorage.getItem(IGNORED_UPDATES_STORAGE_KEY);
    return new Set<string>(raw ? JSON.parse(raw) : []);
  } catch {
    return new Set();
  }
}

function isUpdateIgnored(skillId: string): boolean {
  return ignoredUpdates.value.has(skillId);
}

function setUpdateIgnored(skillId: string, ignored: boolean) {
  const next = new Set(ignoredUpdates.value);
  if (ignored) next.add(skillId);
  else next.delete(skillId);
  ignoredUpdates.value = next;
  try {
    localStorage.setItem(IGNORED_UPDATES_STORAGE_KEY, JSON.stringify([...next]));
  } catch {
    // 存储不可用时仅本次会话生效
  }
}

function isAdopted(skill: Skill): boolean {
  return skill.adopted === true;
}

// ── v0.4 M3：项目部署状态 + 认领到项目（§7.2 / 评审 P1-3） ─────
// v0.4 重构：project_deployments 已是结构化 {root,subdir}，前端不再维护
// PROJECT_SKILL_SUBDIRS 镜像清单，也没有 `${root}/${subdir}` 字符串反解。
const scopeRoot = computed(() => appStore.scopeRoot);
const scopeRootName = computed(() =>
  scopeRoot.value ? rootDisplayName(scopeRoot.value) : ""
);

function deploymentCount(skill: Skill): number {
  return skill.project_deployments?.length ?? 0;
}

/** 已认领/分发到任意项目 → 默认视图排除（重复认领到同位置会撞后端 D4 同名冲突） */
function isDeployedToProject(skill: Skill): boolean {
  return deploymentCount(skill) > 0;
}

/** root 显示名 = 路径最后一段（root 为配置原样字符串，可能含 ~） */
function rootDisplayName(root: string): string {
  const parts = normalizeProjectPath(root).split("/").filter(Boolean);
  return parts[parts.length - 1] || root;
}

/** 已部署徽章 tooltip：逐行列出全部部署位置（root 显示 basename，字段结构化直读） */
function deploymentTooltip(skill: Skill): string {
  return (skill.project_deployments ?? [])
    .map((d) => `${rootDisplayName(d.root)}/${d.subdir}`)
    .join("\n");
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

// ── 分组：厂商（Claude/Codex）→ 市场 → 技能 ───────────
// 以市场（缓存一级目录）为分组单位：同一市场的插件共享一个 git 源，
// 「更新市场」等动作也是以市场为粒度，按插件分组会把它们拆散。
interface PluginGroup {
  key: string;
  /** 展示名：市场名（如 r-d-center / coe-skills），厂商由上级分组承担 */
  label: string;
  /** 该市场下的插件名（多于 1 个时组头提示，行内标注具体插件） */
  pluginNames: string[];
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

/** 过滤 + 按厂商/市场两级分组 */
const vendorSections = computed<VendorSection[]>(() => {
  const list = filteredSkills.value;
  const byVendor = new Map<PluginMeta["vendor"], Map<string, PluginGroup>>();
  for (const skill of list) {
    const meta = getPluginMeta(skill);
    if (!byVendor.has(meta.vendor)) byVendor.set(meta.vendor, new Map());
    const groups = byVendor.get(meta.vendor)!;
    const key = meta.marketplace || "unknown";
    if (!groups.has(key)) {
      groups.set(key, { key, label: key, pluginNames: [], skills: [] });
    }
    const group = groups.get(key)!;
    group.skills.push(skill);
    if (meta.pluginName && !group.pluginNames.includes(meta.pluginName)) {
      group.pluginNames.push(meta.pluginName);
    }
  }
  return [...byVendor.entries()]
    .sort((a, b) => VENDOR_ORDER[a[0]] - VENDOR_ORDER[b[0]])
    .map(([vendor, groups]) => {
      const sectionGroups = [...groups.values()].map((group) => {
        // 同一市场内先把同插件的行排在一起，再按技能名排
        group.skills.sort(
          (a, b) =>
            getPluginMeta(a).pluginName.localeCompare(getPluginMeta(b).pluginName) ||
            a.name.localeCompare(b.name)
        );
        return group;
      });
      return {
        key: vendor,
        name: vendorDisplayName(vendor),
        groups: sectionGroups.sort((a, b) => a.label.localeCompare(b.label)),
        total: sectionGroups.reduce((sum, g) => sum + g.skills.length, 0),
      };
    });
});

// 头部统计：按厂商拆分的技能数（始终基于全量，不随搜索抖动）
const vendorStats = computed(() =>
  pluginSkills.value.reduce<Record<string, number>>((acc, s) => {
    const vendor = getPluginMeta(s).vendor;
    acc[vendor] = (acc[vendor] ?? 0) + 1;
    return acc;
  }, {})
);

// 搜索时强制全展开（也让已认领命中项可见）；清空后恢复记忆的折叠/隐藏状态
const searching = computed(() => searchQuery.value.trim().length > 0);

const filteredSkills = computed(() => {
  let list = pluginSkills.value;
  const query = searchQuery.value.trim().toLowerCase();
  // 默认视图排除：已认领（在库）或已认领/分发到项目的项（评审 P1-3：
  // 已部署项若仍当未认领展示，重复认领到同位置会撞后端 D4 同名冲突）。
  // 但搜索是显式查找，不排除：某市场的技能全部已认领时，整组会连同市场名一起消失，
  // 搜关键词也无结果，看起来像「根本没扫到」（真实反馈：插件页找不到 r-d-center）。
  if (!showAdopted.value && !searching.value) {
    list = list.filter((s) => !isAdopted(s) && !isDeployedToProject(s));
  }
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

// 默认视图被隐藏的项 = 排除口径命中（已认领 或 已部署项目），决定眼睛按钮/提示条是否出现
const adoptedHiddenCount = computed(
  () => pluginSkills.value.filter((s) => isAdopted(s) || isDeployedToProject(s)).length
);

// 被隐藏项所属的市场名，在提示条里点名，避免用户以为某个市场根本没被识别
const hiddenGroupLabels = computed(() => {
  const labels = new Set<string>();
  for (const skill of pluginSkills.value) {
    if (isAdopted(skill) || isDeployedToProject(skill)) {
      const meta = getPluginMeta(skill);
      labels.add(meta.marketplace || meta.pluginName);
    }
  }
  const all = [...labels].filter(Boolean);
  const shown = all.slice(0, 3).join("、");
  return all.length > 3 ? `${shown}…` : shown;
});

// ── 折叠状态持久化（厂商级 + 市场组级各一套）。组粒度由「市场/插件」改为「市场」，
// key 含义变了 → 升级存储 key，避免旧折叠清单把新组全折叠。
const COLLAPSED_STORAGE_KEY = "vibe-plugin-groups-collapsed-v2";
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
    // 只拉列表：列表到手立刻解除骨架，更新检查不参与首屏
    pluginSkills.value = await skillsStore.fetchPluginSkills();
    applyExpansionState();
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    loading.value = false;
  }
  // 更新检查转后台（并发 + TTL）：慢检查不再拖住首屏，结果回来补徽章/计数
  if (!checkingUpdates.value) void autoCheckUpdates();
}

// 自动检查更新（后台：并发 + TTL 缓存）。静默失败，不打扰用户
async function autoCheckUpdates() {
  const adoptedSkills = pluginSkills.value.filter((s) => s.adopted === true);
  if (adoptedSkills.length === 0) return;
  checkingUpdates.value = true;
  try {
    updateResults.value = await skillsStore.checkPluginUpdates(adoptedSkills.map((s) => s.id));
  } catch {
    // 静默失败：列表本身已经可用
  } finally {
    checkingUpdates.value = false;
  }
}

async function handleAdopt(skillId: string) {
  try {
    await skillsStore.adoptPluginSkill(skillId);
    toast.show(t("plugins.adopt_success"), "success");
    // 默认隐藏已认领：直接从本地列表移除；若当前处于「显示已认领」模式则保留并刷新状态
    await removeAdoptedRow(skillId);
  } catch (e: unknown) {
    toast.show(String(e), "error");
  }
}

/** 认领成功后的列表收敛：默认视图本地移除该行并清理空展开；展开模式重拉全量 */
async function removeAdoptedRow(skillId: string) {
  if (!showAdopted.value) {
    pluginSkills.value = pluginSkills.value.filter((s) => s.id !== skillId);
    const nonEmptyGroups = new Set(vendorSections.value.flatMap((s) => s.groups.map((g) => g.key)));
    expandedGroups.value = new Set([...expandedGroups.value].filter((k) => nonEmptyGroups.has(k)));
  } else {
    const updated = await skillsStore.fetchPluginSkills();
    pluginSkills.value = updated;
  }
}

// ── 认领 split：菜单 + 项目位置选择器 ─────────────────────────
const busy = ref(false);
const openMenuSkillId = ref<string | null>(null);

function toggleAdoptMenu(skillId: string) {
  openMenuSkillId.value = openMenuSkillId.value === skillId ? null : skillId;
}

function closeAdoptMenu() {
  openMenuSkillId.value = null;
}

/** 项目上下文菜单项：认领到库（主路径让位给当前项目，库降为次级项） */
function menuAdoptToLibrary(skill: Skill) {
  closeAdoptMenu();
  handleAdopt(skill.id);
}

interface AdoptPickerState {
  /** global = 选 root+subdir（显式选择，不记忆）；scope = 当前项目根下选 subdir（选后记忆，§7.6） */
  mode: "global" | "scope";
  skill: Skill;
}

const picker = ref<AdoptPickerState | null>(null);
const pickerSel = ref<{ root: string; subdir: string } | null>(null);

const pickerTargetGroups = computed(() => {
  const groups = projectsStore.listTargets;
  if (picker.value?.mode !== "scope") return groups;
  const root = scopeRoot.value ?? "";
  return groups.filter((g) => g.root === root);
});

function isPickerRowSelected(root: string, subdir: string): boolean {
  return !!pickerSel.value && pickerSel.value.root === root && pickerSel.value.subdir === subdir;
}

async function openAdoptPicker(skill: Skill, mode: "global" | "scope") {
  closeAdoptMenu();
  pickerSel.value = null;
  picker.value = { mode, skill };
  // 「将创建」候选依赖 includeMissing=true：store 无数据时补拉一次
  if (projectsStore.targets.length === 0 && !projectsStore.loading) {
    await projectsStore.fetchTargets(true);
  }
  const firstExisting = pickerTargetGroups.value.flatMap((g) => g.targets).find((tg) => tg.exists);
  pickerSel.value = firstExisting
    ? { root: firstExisting.root, subdir: firstExisting.subdir }
    : null;
}

async function confirmAdoptPicker() {
  const p = picker.value;
  const sel = pickerSel.value;
  if (!p || !sel) return;
  picker.value = null;
  if (p.mode === "scope") {
    // §7.6：让用户选一次后记忆为该项目根默认子目录；记忆失败不阻塞认领本身
    try {
      await skillsStore.setProjectSubdirDefault(sel.root, sel.subdir);
    } catch {
      // 静默，与 ProjectWorkspace.rememberSubdir 同口径
    }
  }
  await adoptToProject(p.skill, sel.root, sel.subdir);
}

/** 认领到项目位置（D4：项目处已存在同名 → 后端中文错误，toast 展示，文案含改认领到库引导） */
async function adoptToProject(skill: Skill, root: string, subdir: string) {
  if (busy.value) return;
  busy.value = true;
  try {
    const target: SyncTarget = { kind: "project", root, subdir };
    await skillsStore.adoptPluginSkill(skill.id, target);
    toast.show(
      t("plugins.adopt_to_project_success", {
        name: skill.name || skill.id,
        project: rootDisplayName(root),
      }),
      "success"
    );
    // 认领到项目后该 item 已部署 → 默认视图排除（与认领到库同收敛路径）
    await removeAdoptedRow(skill.id);
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    busy.value = false;
  }
}

/**
 * 项目上下文主按钮（§7.6 子目录隐式解析，认领语义版）：
 * ② 唯一已存在子目录 → ③ 记忆默认 subdir → ④ 弹选择器选一次并记忆。
 * 审查 P2-3：规则①（同名已存在目录）对「认领」不成立——认领到已存在位置必撞后端
 * D4 拒绝（认领≠分发/更新，没有就地覆盖语义）；已部署技能默认视图本就排除，
 * 用户经「显示已部署」重走认领时按新位置解析，命中同位置会得到明确的 D4 引导。
 */
async function handleAdoptScope(skill: Skill) {
  const root = scopeRoot.value;
  if (!root || busy.value) return;
  if (projectsStore.targets.length === 0 && !projectsStore.loading) {
    await projectsStore.fetchTargets(true);
  }
  const targets = projectsStore.targetsForRoot(root);
  // ② 项目仅有一个已存在技能子目录
  const existing = targets.filter((t) => t.exists);
  if (existing.length === 1) {
    await adoptToProject(skill, root, existing[0].subdir);
    return;
  }
  // ③ 记忆默认子目录（后端落 key 前做 trim + 斜杠归一，双 key 兜底——对齐 InstallDialog）
  const defaults = appStore.config?.project_subdir_defaults;
  const def = defaults
    ? defaults[root] ?? defaults[root.trim().replace(/\\/g, "/")]
    : undefined;
  if (def) {
    await adoptToProject(skill, root, def);
    return;
  }
  // ④ 解析不出 → 弹子目录选择器，用户选一次并记忆
  await openAdoptPicker(skill, "scope");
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
    const blockedCount = Object.entries(results).filter(
      ([id, r]) => r.error && !isUpdateIgnored(id)
    ).length;
    if (availableCount > 0) {
      toast.show(t("plugins.updates_found", { count: availableCount }), "info");
    } else if (blockedCount > 0) {
      // 有行被后端跳过时「未发现更新」会误导
      toast.show(t("plugins.all_updates_blocked", { count: blockedCount }), "warning");
    } else {
      toast.show(t("plugins.no_updates_found"), "success");
    }
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    checkingUpdates.value = false;
  }
}

// 市场级动作（组头按钮）：已认领行默认被 filteredSkills 排除，故一律基于全量 pluginSkills 计算
function marketAdoptedSkills(marketplace: string): Skill[] {
  return pluginSkills.value.filter(
    (s) => isAdopted(s) && getMarketplaceName(s) === marketplace
  );
}

function marketUpdateCount(marketplace: string): number {
  return marketAdoptedSkills(marketplace).filter(
    (s) => updateResults.value[s.id]?.available
  ).length;
}

// 被后端跳过自动更新的行（版本号未变/缓存更旧/插件已卸载），排除用户已忽略的
function marketBlockedSkills(marketplace: string): Skill[] {
  return marketAdoptedSkills(marketplace).filter(
    (s) => Boolean(updateResults.value[s.id]?.error) && !isUpdateIgnored(s.id)
  );
}

function marketBlockedReasons(marketplace: string): string {
  return marketBlockedSkills(marketplace)
    .map((s) => `${s.name || s.id}: ${updateResults.value[s.id]?.error}`)
    .join("\n");
}

function isMarketChecking(marketplace: string): boolean {
  return checkingMarkets.value.has(marketplace);
}

// 只强制刷新本市场已认领技能（忽略 TTL，不碰其他市场）
// silent=true 时不自报结果，由调用方（一键更新市场）汇总成一条 toast
async function checkMarketUpdates(marketplace: string, silent = false): Promise<void> {
  const skills = marketAdoptedSkills(marketplace);
  if (skills.length === 0 || isMarketChecking(marketplace)) return;
  checkingMarkets.value = new Set([...checkingMarkets.value, marketplace]);
  try {
    const next = { ...updateResults.value };
    await Promise.all(
      skills.map(async (skill) => {
        try {
          const check = await skillsStore.checkSkillUpdate(skill.id, true);
          next[skill.id] = { available: check.available, error: check.error };
        } catch (e: unknown) {
          next[skill.id] = { available: false, error: String(e) };
        }
      })
    );
    updateResults.value = next;
    if (silent) return;
    const available = skills.filter((s) => next[s.id]?.available).length;
    const blocked = skills.filter((s) => next[s.id]?.error).length;
    if (available > 0) {
      toast.show(t("plugins.market_updates_found", { count: available }), "info");
    } else if (blocked > 0) {
      toast.show(
        t("plugins.market_update_blocked", { marketplace, count: blocked }),
        "warning"
      );
    } else {
      toast.show(t("plugins.market_no_updates", { marketplace }), "success");
    }
  } finally {
    const rest = new Set(checkingMarkets.value);
    rest.delete(marketplace);
    checkingMarkets.value = rest;
  }
}

// ── 应用内一键更新市场 ─────────────────────────────────────
// 五步串行：拉取市场克隆 → 官方 CLI 升级插件 → 重扫缓存 → 强制重查 → 更新库内已认领技能。
// 拉取与 CLI 升级互为兜底：CLI 缺失或插件版本号未变（官方不重建缓存）时，克隆是唯一能拿到真值的内容源。
type UpgradePhase = "sync" | "plugins" | "scan" | "check" | "update";

const UPGRADE_PHASE_KEYS: Record<UpgradePhase, string> = {
  sync: "plugins.upgrade_step_sync",
  plugins: "plugins.upgrade_step_plugins",
  scan: "plugins.upgrade_step_scan",
  check: "plugins.upgrade_step_check",
  update: "plugins.updating",
};

// 各市场当前进行到哪一步（组头按钮据此显示分步 busy 文案）
const marketUpgradePhase = ref<Record<string, UpgradePhase>>({});
// 「更新全部市场」的进度；null = 未在进行（同时承担防重复点击）
const upgradeAllProgress = ref<{ done: number; total: number } | null>(null);
const upgradingAllMarkets = computed(() => upgradeAllProgress.value !== null);

function isMarketUpgrading(marketplace: string): boolean {
  return upgradingMarkets.value.has(marketplace);
}

function setMarketUpgradePhase(marketplace: string, phase: UpgradePhase | null) {
  const next = { ...marketUpgradePhase.value };
  if (phase) next[marketplace] = phase;
  else delete next[marketplace];
  marketUpgradePhase.value = next;
}

/** 组头主按钮文案：空闲=「更新市场」，进行中=当前步骤 */
function marketUpgradeLabel(marketplace: string): string {
  const phase = marketUpgradePhase.value[marketplace];
  return phase ? t(UPGRADE_PHASE_KEYS[phase]) : t("plugins.market_upgrade");
}

/**
 * 全部市场（去重排序）：「更新全部市场」的遍历范围，也是该按钮的显示条件。
 * 含 0 个已认领技能的市场也要算——「在 App 内直接更新插件市场」本身就发生在这类市场上，
 * 若只遍历已认领市场，用户最常见的「装了插件但还没认领」场景会被整个封住。
 */
const upgradeableMarkets = computed<string[]>(() => {
  const names = new Set<string>();
  for (const skill of pluginSkills.value) {
    const marketplace = getMarketplaceName(skill);
    if (marketplace) names.add(marketplace);
  }
  return [...names].sort((a, b) => a.localeCompare(b));
});

/** 单市场一键更新的结果（流程本身不弹 toast：「更新全部市场」需要汇总成一条） */
interface MarketUpgradeOutcome {
  marketplace: string;
  /** 官方 CLI 实际升级的插件数 */
  plugins: number;
  /** 库内实际更新的技能数 */
  skills: number;
  /** 未找到官方 CLI 的厂商（后端已回退克隆） */
  cliMissing: string[];
  /** 首个失败原因（步骤失败/命令异常）；无则 undefined */
  firstFailure?: string;
}

/** 同步结果状态：新后端直接给 status，老后端按 updated 兜底；只有 "failed" 算失败 */
function syncResultStatus(
  result: PluginMarketplaceSync
): "updated" | "up_to_date" | "skipped" | "failed" {
  return result.status ?? (result.updated ? "updated" : "up_to_date");
}

/** 执行五步流程，不弹 toast——结果交调用方汇总 */
async function runMarketUpgrade(marketplace: string): Promise<MarketUpgradeOutcome> {
  let firstFailure: string | undefined;
  const noteFailure = (message: string) => {
    if (!firstFailure) firstFailure = message;
  };

  // ① 拉取市场克隆：失败只记录原因并继续（不阻断后面的 CLI 升级与技能更新）
  setMarketUpgradePhase(marketplace, "sync");
  try {
    const syncResults = await skillsStore.syncPluginMarketplace(marketplace);
    // 按 status 判定：skipped（本地来源市场/无克隆）与 up_to_date 都不是失败
    const failed = syncResults.filter((r) => syncResultStatus(r) === "failed");
    if (failed.length > 0) {
      noteFailure(failed.map((r) => `${r.vendor}: ${r.message}`).join("；"));
    }
  } catch (e: unknown) {
    noteFailure(String(e));
  }

  // ② 官方 CLI 升级插件；CLI 缺失时后端回退克隆，并把厂商名写进 cli_missing
  setMarketUpgradePhase(marketplace, "plugins");
  let report: MarketplaceUpgradeReport = {
    marketplace,
    steps: [],
    upgraded_plugins: [],
    cli_missing: [],
  };
  try {
    report = await skillsStore.upgradeMarketplacePlugins(marketplace);
    const failedStep = report.steps.find((step) => !step.ok);
    if (failedStep) {
      noteFailure(`${failedStep.vendor} ${failedStep.target}: ${failedStep.message}`);
    }
  } catch (e: unknown) {
    noteFailure(String(e));
  }

  // ③ 只重扫插件缓存列表（升级后活跃版本目录可能已变）：
  // 这里用 store 的纯列表拉取，不走组件 fetchPluginSkills——否则会再触发一次后台整轮检查
  setMarketUpgradePhase(marketplace, "scan");
  try {
    pluginSkills.value = await skillsStore.fetchPluginSkills();
  } catch (e: unknown) {
    noteFailure(String(e));
  }

  // ④ 本流程唯一一次检测：force 重查本市场已认领技能（silent：结果并入汇总 toast）
  setMarketUpgradePhase(marketplace, "check");
  try {
    await checkMarketUpdates(marketplace, true);
  } catch (e: unknown) {
    noteFailure(String(e));
  }

  // ⑤ 从市场克隆/缓存更新库内已认领技能（后端按溯源派发）
  setMarketUpgradePhase(marketplace, "update");
  let updatedIds: string[] = [];
  try {
    updatedIds = await skillsStore.updatePluginSkillsFromMarketplace(marketplace);
  } catch (e: unknown) {
    noteFailure(String(e));
  }

  // 已更新的技能不再有「有更新」徽章：清掉本页的检测结果快照
  if (updatedIds.length > 0) {
    const nextResults = { ...updateResults.value };
    for (const id of updatedIds) delete nextResults[id];
    updateResults.value = nextResults;
  }

  return {
    marketplace,
    plugins: report.upgraded_plugins.length,
    skills: updatedIds.length,
    cliMissing: report.cli_missing,
    firstFailure,
  };
}

/** 单市场结果 → 一条 toast：成功报数量；CLI 缺失/步骤失败仍是同一条，附首个原因 */
function reportMarketUpgrade(outcome: MarketUpgradeOutcome) {
  const params = { plugins: outcome.plugins, skills: outcome.skills };
  if (outcome.cliMissing.length > 0) {
    const vendors = outcome.cliMissing.join(", ");
    toast.show(
      outcome.firstFailure
        ? t("plugins.market_upgrade_cli_missing_reason", {
            ...params,
            vendors,
            reason: outcome.firstFailure,
          })
        : t("plugins.market_upgrade_cli_missing", { ...params, vendors }),
      "warning"
    );
  } else if (outcome.firstFailure) {
    toast.show(
      t("plugins.market_upgrade_failed", {
        ...params,
        marketplace: outcome.marketplace,
        reason: outcome.firstFailure,
      }),
      "warning"
    );
  } else {
    toast.show(t("plugins.market_upgraded", params), "success");
  }
}

/** 组头「更新市场」：单市场一键流程（自带结果 toast） */
async function handleUpgradeMarket(marketplace: string) {
  if (isMarketUpgrading(marketplace) || upgradingAllMarkets.value) return;
  upgradingMarkets.value = new Set([...upgradingMarkets.value, marketplace]);
  try {
    reportMarketUpgrade(await runMarketUpgrade(marketplace));
  } catch (e: unknown) {
    // 五步内部已各自兜住异常，走到这里属意外错误
    toast.show(String(e), "error");
  } finally {
    // KeepAlive 下组件不销毁：无论成功/失败/切走视图都要手动恢复 busy，否则按钮永久卡死
    const rest = new Set(upgradingMarkets.value);
    rest.delete(marketplace);
    upgradingMarkets.value = rest;
    setMarketUpgradePhase(marketplace, null);
  }
}

/** 工具栏「更新全部市场」文案：空闲=「更新全部市场」，进行中=「更新中… 2/3」 */
const upgradeAllLabel = computed(() => {
  const progress = upgradeAllProgress.value;
  return progress
    ? t("plugins.market_upgrading_all", progress)
    : t("plugins.market_upgrade_all");
});

/** 串行更新所有插件市场（并发跑官方 CLI 与 git pull 会互相扰动） */
async function handleUpgradeAllMarkets() {
  if (upgradingAllMarkets.value) return;
  const markets = upgradeableMarkets.value;
  if (markets.length === 0) return;
  upgradeAllProgress.value = { done: 0, total: markets.length };
  const outcomes: MarketUpgradeOutcome[] = [];
  try {
    for (const [index, marketplace] of markets.entries()) {
      upgradeAllProgress.value = { done: index, total: markets.length };
      // 该市场已有单市场动作在跑：跳过，避免同一市场并发升级
      if (isMarketUpgrading(marketplace)) continue;
      upgradingMarkets.value = new Set([...upgradingMarkets.value, marketplace]);
      try {
        outcomes.push(await runMarketUpgrade(marketplace));
      } catch (e: unknown) {
        outcomes.push({
          marketplace,
          plugins: 0,
          skills: 0,
          cliMissing: [],
          firstFailure: String(e),
        });
      } finally {
        const rest = new Set(upgradingMarkets.value);
        rest.delete(marketplace);
        upgradingMarkets.value = rest;
        setMarketUpgradePhase(marketplace, null);
      }
    }
  } finally {
    upgradeAllProgress.value = null;
  }
  // 全部结束：一条汇总 toast（有问题时用 warning 并附首个原因）
  const plugins = outcomes.reduce((sum, o) => sum + o.plugins, 0);
  const skills = outcomes.reduce((sum, o) => sum + o.skills, 0);
  const problems = outcomes.filter((o) => o.firstFailure || o.cliMissing.length > 0);
  if (problems.length === 0) {
    toast.show(
      t("plugins.market_upgrade_all_done", {
        markets: markets.length,
        plugins,
        skills,
      }),
      "success"
    );
    return;
  }
  const first = problems[0];
  const reason =
    first.firstFailure ??
    t("plugins.cli_missing_short", { vendors: first.cliMissing.join(", ") });
  toast.show(
    t("plugins.market_upgrade_all_partial", {
      markets: markets.length,
      failed: problems.length,
      plugins,
      skills,
      reason,
    }),
    "warning"
  );
}

// 官方 CLI 修复命令（只产出可复制文本，不代执行、不写 Claude/Codex 状态文件）
function marketFixCommands(
  marketplace: string,
  vendor: string,
  blocked: Skill[]
): string[] {
  const plugins = [
    ...new Set(blocked.map((s) => getPluginMeta(s).pluginName)),
  ].filter((name) => name && name !== marketplace);
  if (vendor === "codex") {
    return [
      `codex plugin marketplace upgrade ${marketplace}`,
      ...plugins.map((p) => `codex plugin add ${p}@${marketplace}`),
    ];
  }
  return [
    `claude plugin marketplace update ${marketplace}`,
    ...plugins.map((p) => `claude plugin update ${p}`),
  ];
}

function copyFixCommands(marketplace: string, vendor: string) {
  const commands = marketFixCommands(
    marketplace,
    vendor,
    marketBlockedSkills(marketplace)
  ).join("\n");
  navigator.clipboard?.writeText(commands).then(
    () => toast.show(t("plugins.fix_command_copied"), "success"),
    () => toast.show(commands, "info")
  );
}

// 行内「更新」：只更新这一个技能（旧实现点一个技能却整市场更新，误导用户）
function isSkillUpdating(skillId: string): boolean {
  return updatingSkillIds.value.has(skillId);
}

async function handleUpdateSkill(skill: Skill) {
  if (isSkillUpdating(skill.id)) return;
  updatingSkillIds.value = new Set([...updatingSkillIds.value, skill.id]);
  try {
    await skillsStore.updateSkill(skill.id, true);
    // 更新后按该技能重跑检测：徽章/计数才能收敛（updateSkill 已清掉旧检测结果）
    try {
      const check = await skillsStore.checkSkillUpdate(skill.id, true);
      updateResults.value = {
        ...updateResults.value,
        [skill.id]: { available: check.available, error: check.error },
      };
    } catch (e: unknown) {
      updateResults.value = {
        ...updateResults.value,
        [skill.id]: { available: false, error: String(e) },
      };
    }
    pluginSkills.value = await skillsStore.fetchPluginSkills();
    toast.show(t("plugins.skill_updated", { name: skill.name || skill.id }), "success");
  } catch (e: unknown) {
    toast.show(String(e), "error");
  } finally {
    // 与市场级一致：KeepAlive 下必须手动恢复，否则切视图回来按钮卡在 busy
    const rest = new Set(updatingSkillIds.value);
    rest.delete(skill.id);
    updatingSkillIds.value = rest;
  }
}

onMounted(() => {
  fetchPluginSkills();
});

// KeepAlive 下三个视图共享实例：只在 onMounted 拉数据会让本页切回来仍是陈旧快照
// （在别处认领/更新/分发后回到插件页看到的是旧状态）。首次激活由 onMounted 负责，
// 之后的激活都重拉一次（fetchPluginSkills 自带 loading 互斥）。
let skipNextActivate = true;
onActivated(() => {
  if (skipNextActivate) {
    skipNextActivate = false;
    return;
  }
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
          <!-- 后台检查更新中的轻量提示：列表已渲染，检查结果回来再补徽章/计数 -->
          <span
            v-if="checkingUpdates && !loading"
            class="flex items-center gap-1 text-[11px]"
            style="color: var(--c-text-secondary);"
          >
            <RefreshCw :size="11" class="animate-spin" />
            {{ t("plugins.checking_updates") }}
          </span>
          <!-- 工具栏可见文字按钮：串行一键更新所有插件市场（含 0 已认领技能的市场） -->
          <button
            v-if="upgradeableMarkets.length > 0"
            class="action-toolbar-text gap-1 disabled:opacity-50 disabled:cursor-not-allowed"
            :title="t('plugins.market_upgrade_all_hint')"
            :disabled="upgradingAllMarkets"
            @click="handleUpgradeAllMarkets"
          >
            <CloudDownload :size="14" :class="{ 'animate-spin': upgradingAllMarkets }" />
            {{ upgradeAllLabel }}
          </button>
          <button
            v-if="adoptedHiddenCount > 0 && !searching"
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

      <!-- 搜索 -->
      <div class="relative mt-2.5 min-w-0">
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

    <!-- 默认隐藏已认领项的说明条：没这行提示，已被全部认领的市场会「凭空消失」 -->
    <section
      v-if="!showAdopted && adoptedHiddenCount > 0 && !searching"
      class="workspace-panel flex flex-wrap items-center gap-2 !px-3 !py-2 text-[11px]"
      style="color: var(--c-text-secondary);"
    >
      <EyeOff :size="13" class="shrink-0" style="color: var(--c-text-secondary);" />
      <span class="min-w-0 flex-1">
        {{
          t("plugins.hidden_adopted_hint", {
            count: adoptedHiddenCount,
            groups: hiddenGroupLabels,
          })
        }}
      </span>
      <button
        type="button"
        class="shrink-0 cursor-pointer rounded px-2 py-1 text-[11px] font-medium transition-colors hover:bg-[var(--c-surface-hover)]"
        style="color: var(--c-primary);"
        @click="toggleShowAdopted"
      >
        {{ t("plugins.show_adopted") }}
      </button>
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
      <h3>
        {{ !searching && adoptedHiddenCount > 0 ? t("plugins.empty_all_adopted") : t("plugins.empty") }}
      </h3>
      <p>{{ t("plugins.view_hint") }}</p>
    </section>

    <!-- 厂商 → 市场 → 技能 三级列表 -->
    <template v-else>
      <section v-for="section in vendorSections" :key="section.key" class="plugin-vendor-section">
        <!-- 厂商级折叠头 -->
        <div
          class="plugin-group-header group flex cursor-pointer select-none items-center gap-2 rounded-md px-2 py-2"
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
            {{ t("plugins.marketplace_count", { count: section.groups.length }) }}
          </span>
        </div>

        <!-- 插件组列表（带层级引导线） -->
        <div v-if="isVendorExpanded(section.key)" class="plugin-vendor-body ml-3 mt-1 space-y-3 border-l pl-3">
          <div v-for="group in section.groups" :key="group.key">
            <!-- 插件级折叠头 -->
            <div
              class="plugin-group-header flex cursor-pointer select-none items-center gap-2 rounded-md px-2 py-2"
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
              <!-- 市场内含多个插件时补充插件数，具体插件在行内标注 -->
              <span
                v-if="group.pluginNames.length > 1"
                class="text-[10px]"
                style="color: var(--c-text-secondary);"
              >
                {{ t("plugins.plugin_count", { count: group.pluginNames.length }) }}
              </span>
              <span
                class="rounded-full px-1.5 text-[9px]"
                style="background: var(--c-plugin-light, rgba(139, 92, 246, 0.15)); color: var(--c-plugin, #8b5cf6);"
              >{{ group.skills.length }}</span>
              <!-- 市场级动作：已认领行默认隐藏，故基于全量 pluginSkills 计算 -->
              <div class="ml-auto flex shrink-0 items-center gap-1" @click.stop>
                <span
                  v-if="marketUpdateCount(group.key) > 0"
                  class="rounded px-1.5 py-0.5 text-[10px] font-medium"
                  style="background: var(--c-warning-light, rgba(234, 179, 8, 0.15)); color: var(--c-warning, #eab308);"
                >
                  {{ t("plugins.market_updates_found", { count: marketUpdateCount(group.key) }) }}
                </span>
                <span
                  v-if="marketBlockedSkills(group.key).length > 0"
                  class="cursor-help rounded px-1.5 py-0.5 text-[10px] font-medium"
                  style="background: var(--c-warning-light, rgba(234, 179, 8, 0.15)); color: var(--c-warning, #eab308);"
                  :title="marketBlockedReasons(group.key)"
                >
                  {{ t("plugins.market_blocked_count", { count: marketBlockedSkills(group.key).length }) }}
                </span>
                <!-- 组头动作：检查更新（次要，仅有已认领技能时才有意义）+ 更新市场（primary，所有市场都有） -->
                <button
                  v-if="marketAdoptedSkills(group.key).length > 0"
                  class="market-action-btn"
                  :disabled="isMarketChecking(group.key) || isMarketUpgrading(group.key) || upgradingAllMarkets"
                  @click.stop="checkMarketUpdates(group.key)"
                >
                  <RefreshCw :size="12" :class="{ 'animate-spin': isMarketChecking(group.key) }" />
                  {{ t("plugins.market_check_updates") }}
                </button>
                <!-- 更新市场不依赖已认领技能：0 已认领的市场同样要能在 App 内升级插件 -->
                <button
                  class="market-action-btn market-action-btn--primary"
                  :disabled="isMarketUpgrading(group.key) || isMarketChecking(group.key) || upgradingAllMarkets"
                  :title="t('plugins.market_upgrade_hint')"
                  @click.stop="handleUpgradeMarket(group.key)"
                >
                  <CloudDownload
                    :size="12"
                    :class="{ 'animate-spin': isMarketUpgrading(group.key) }"
                  />
                  {{ marketUpgradeLabel(group.key) }}
                </button>
              </div>
            </div>

            <!-- 自动更新被跳过：原因与修复路径（只给命令文本，不代执行官方 CLI） -->
            <div
              v-if="marketBlockedSkills(group.key).length > 0"
              class="mt-1.5 flex items-start gap-2 rounded-md px-2.5 py-1.5 text-[10px] leading-relaxed"
              style="background: var(--c-warning-light, rgba(234, 179, 8, 0.12)); color: var(--c-warning, #eab308);"
            >
              <TriangleAlert :size="12" class="mt-0.5 shrink-0" />
              <div class="min-w-0 flex-1">
                <div class="font-medium">
                  {{ t("plugins.blocked_notice_title", { count: marketBlockedSkills(group.key).length }) }}
                </div>
                <div class="mt-0.5" style="color: var(--c-text-secondary);">
                  {{ t("plugins.blocked_notice_hint") }}
                </div>
                <pre
                  class="mt-1 overflow-x-auto whitespace-pre font-mono text-[10px]"
                  style="color: var(--c-text);"
                >{{ marketFixCommands(group.key, section.key, marketBlockedSkills(group.key)).join("\n") }}</pre>
              </div>
              <button
                class="shrink-0 cursor-pointer rounded px-1.5 py-0.5 text-[10px] font-medium transition-colors hover:brightness-110"
                style="background: var(--c-surface-hover, rgba(127,127,127,0.12)); color: var(--c-text);"
                @click.stop="copyFixCommands(group.key, section.key)"
              >
                {{ t("plugins.copy_fix_command") }}
              </button>
              <!-- 重复的「先同步市场」已删：组头「更新市场」已覆盖该出路（拉取 + 升级 + 更新一条链） -->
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
                  <!-- 按市场分组后行内标注所属插件（市场名与插件名一致时不重复展示） -->
                  <span
                    v-if="getPluginMeta(skill).pluginName !== group.label"
                    class="shrink-0 rounded px-1.5 py-0.5 text-[10px] font-mono"
                    style="background: var(--c-surface-hover, rgba(127,127,127,0.12)); color: var(--c-text-secondary);"
                    :title="group.label"
                  >
                    {{ getPluginMeta(skill).pluginName }}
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
                  <!-- 已部署项目徽章：tooltip 逐行列出全部 {root}/{subdir} 位置 -->
                  <span
                    v-if="isDeployedToProject(skill)"
                    class="text-[10px] px-1.5 py-0.5 rounded font-medium shrink-0 cursor-help"
                    style="background: var(--c-info-light, rgba(59, 130, 246, 0.15)); color: var(--c-info, #3b82f6);"
                    :title="deploymentTooltip(skill)"
                  >
                    {{ t("projects.adoptedToProjectsBadge", { name: deploymentCount(skill) }) }}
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
                  <!-- 自动更新被跳过（版本号未变/缓存未重建/插件已卸载；tooltip 含原因与命令） -->
                  <span
                    v-if="isAdopted(skill) && updateResults[skill.id]?.error && !isUpdateIgnored(skill.id)"
                    class="text-[10px] px-1.5 py-0.5 rounded font-medium shrink-0 flex items-center gap-1 cursor-help"
                    style="background: var(--c-warning-light, rgba(234, 179, 8, 0.15)); color: var(--c-warning, #eab308);"
                    :title="updateResults[skill.id]?.error"
                  >
                    <TriangleAlert :size="10" />
                    {{ t("plugins.update_blocked") }}
                  </span>
                  <button
                    v-if="isAdopted(skill) && updateResults[skill.id]?.error && !isUpdateIgnored(skill.id)"
                    class="shrink-0 cursor-pointer rounded p-0.5 transition-colors hover:bg-[var(--c-surface-hover)]"
                    style="color: var(--c-text-secondary);"
                    :title="t('plugins.ignore_update')"
                    @click.stop="setUpdateIgnored(skill.id, true)"
                  >
                    <EyeOff :size="11" />
                  </button>
                  <span
                    v-if="isAdopted(skill) && updateResults[skill.id]?.error && isUpdateIgnored(skill.id)"
                    class="text-[10px] px-1.5 py-0.5 rounded font-medium shrink-0 cursor-pointer"
                    style="background: var(--c-surface-hover, rgba(127,127,127,0.12)); color: var(--c-text-secondary);"
                    :title="t('plugins.restore_update')"
                    @click.stop="setUpdateIgnored(skill.id, false)"
                  >
                    {{ t("plugins.update_ignored") }}
                  </span>
                  <!-- 认领 split：全局=「认领」到库（现状不变）+菜单「认领到项目…」；
                       项目上下文=主按钮直接认领到当前项目（§7.6 隐式解析）+菜单「认领到库…」 -->
                  <div v-if="!isAdopted(skill)" class="relative flex shrink-0 items-center">
                    <button
                      class="h-6 pl-2 pr-2 flex items-center justify-center rounded cursor-pointer transition-colors text-[10px] font-medium shrink-0 hover:brightness-110 disabled:opacity-50 disabled:cursor-not-allowed"
                      style="background: var(--c-plugin-light, rgba(139, 92, 246, 0.15)); color: var(--c-plugin, #8b5cf6); border-top-right-radius: 0; border-bottom-right-radius: 0;"
                      :title="scopeRoot ? t('plugins.adopt_to_project_scope', { name: scopeRootName }) : t('plugins.adopt_to_library')"
                      :disabled="!!scopeRoot && busy"
                      @click.stop="scopeRoot ? handleAdoptScope(skill) : handleAdopt(skill.id)"
                    >
                      <DownloadCloud :size="12" class="mr-1" />
                      {{ scopeRoot ? t("plugins.adopt_to_project_scope", { name: scopeRootName }) : t("plugins.adopt") }}
                    </button>
                    <button
                      type="button"
                      class="h-6 w-4.5 flex items-center justify-center cursor-pointer transition-colors hover:brightness-110"
                      style="background: var(--c-plugin-light, rgba(139, 92, 246, 0.15)); color: var(--c-plugin, #8b5cf6); box-shadow: inset 1px 0 0 rgba(139, 92, 246, 0.35); border-top-left-radius: 0; border-bottom-left-radius: 0;"
                      :aria-expanded="openMenuSkillId === skill.id"
                      @click.stop="toggleAdoptMenu(skill.id)"
                    >
                      <ChevronDown :size="11" />
                    </button>
                    <template v-if="openMenuSkillId === skill.id">
                      <div class="fixed inset-0 z-20" @click="closeAdoptMenu()"></div>
                      <div
                        class="absolute right-0 top-full z-30 mt-1 min-w-[10rem] rounded-md border py-1 shadow-lg"
                        style="background: var(--c-surface); border-color: var(--c-border);"
                      >
                        <button
                          v-if="!scopeRoot"
                          type="button"
                          class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-[11px] cursor-pointer hover:bg-[var(--c-surface-hover)]"
                          style="color: var(--c-text);"
                          @click.stop="openAdoptPicker(skill, 'global')"
                        >
                          <FolderTree :size="12" style="color: var(--c-plugin, #8b5cf6);" />
                          {{ t("plugins.adopt_to_project_menu") }}
                        </button>
                        <button
                          v-else
                          type="button"
                          class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-[11px] cursor-pointer hover:bg-[var(--c-surface-hover)]"
                          style="color: var(--c-text);"
                          @click.stop="menuAdoptToLibrary(skill)"
                        >
                          <DownloadCloud :size="12" style="color: var(--c-plugin, #8b5cf6);" />
                          {{ t("plugins.adopt_to_library_menu") }}
                        </button>
                      </div>
                    </template>
                  </div>
                  <!-- 单技能更新（已认领且有更新可用时显示）：只更新这一行，不再整市场连带 -->
                  <button
                    v-if="isAdopted(skill) && updateResults[skill.id]?.available"
                    class="h-6 px-2 flex items-center justify-center rounded cursor-pointer transition-colors text-[10px] font-medium shrink-0 hover:brightness-110 disabled:opacity-50 disabled:cursor-not-allowed"
                    style="background: var(--c-warning-light, rgba(234, 179, 8, 0.15)); color: var(--c-warning, #eab308);"
                    :title="t('plugins.update_skill_hint')"
                    :disabled="isSkillUpdating(skill.id)"
                    @click.stop="handleUpdateSkill(skill)"
                  >
                    <RefreshCw :size="12" class="mr-1" :class="{ 'animate-spin': isSkillUpdating(skill.id) }" />
                    {{ isSkillUpdating(skill.id) ? t("plugins.updating") : t("plugins.update") }}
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

    <!-- 认领到项目选择器：global = 选 root+subdir（不记忆）；scope = 项目根下选子目录（选后记忆，§7.6） -->
    <AppDialog
      v-if="picker"
      :title="picker?.mode === 'scope' ? t('plugins.pick_subdir_title') : t('projects.adoptToProject')"
      size="sm"
      @close="picker = null"
    >
      <div class="space-y-3">
        <p class="text-[11px] leading-relaxed" style="color: var(--c-text-secondary);">
          {{ t("plugins.adopt_picker_hint") }}
        </p>
        <div v-if="pickerTargetGroups.length === 0">
          <p v-if="projectsStore.loading" class="text-[11px]" style="color: var(--c-text-secondary);">…</p>
          <template v-else>
            <p class="text-[12px]" style="color: var(--c-text-secondary);">{{ t("projects.noTargets") }}</p>
            <p class="mt-1 text-[11px]" style="color: var(--c-text-tertiary);">{{ t("projects.noTargetsHint") }}</p>
          </template>
        </div>
        <div v-for="group in pickerTargetGroups" :key="group.root" class="space-y-1">
          <div class="flex items-center gap-1.5 px-1 pt-1">
            <Folder :size="12" style="color: var(--c-text-secondary);" />
            <span class="text-[11px] font-semibold" style="color: var(--c-text-strong);" :title="group.root">
              {{ rootDisplayName(group.root) }}
            </span>
          </div>
          <button
            v-for="tg in group.targets"
            :key="tg.root + '/' + tg.subdir"
            type="button"
            class="flex w-full items-center gap-2 rounded-md border px-2.5 py-1.5 text-left cursor-pointer transition-colors hover:bg-[var(--c-surface-hover)]"
            :style="isPickerRowSelected(tg.root, tg.subdir)
              ? { background: 'var(--c-primary-light)', borderColor: 'var(--c-primary)' }
              : { borderColor: 'var(--c-border)' }"
            @click="pickerSel = { root: tg.root, subdir: tg.subdir }"
          >
            <span
              class="flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded-full border"
              :style="isPickerRowSelected(tg.root, tg.subdir)
                ? { borderColor: 'var(--c-primary)', color: 'var(--c-primary)' }
                : { borderColor: 'var(--c-border)' }"
            >
              <Check v-if="isPickerRowSelected(tg.root, tg.subdir)" :size="9" />
            </span>
            <span class="font-mono text-[11px]" style="color: var(--c-text);">{{ tg.subdir }}</span>
            <span
              v-if="!tg.exists"
              class="ml-auto rounded px-1.5 py-0.5 text-[9px] font-medium"
              style="background: var(--c-warning-light, rgba(234, 179, 8, 0.15)); color: var(--c-warning, #eab308);"
            >
              {{ t("plugins.will_create_tag") }}
            </span>
            <span v-else class="ml-auto text-[10px]" style="color: var(--c-text-secondary);">
              {{ t("projects.skillCount", { count: tg.skill_count }) }}
            </span>
          </button>
        </div>
      </div>
      <template #footer>
        <div class="flex w-full items-center justify-end gap-2">
          <button
            type="button"
            class="rounded-md border px-3 py-1.5 text-xs cursor-pointer hover:bg-[var(--c-surface-hover)]"
            style="border-color: var(--c-border); color: var(--c-text-secondary);"
            @click="picker = null"
          >
            {{ t("common.cancel") }}
          </button>
          <button
            type="button"
            class="rounded-md px-3 py-1.5 text-xs font-medium cursor-pointer disabled:opacity-50 disabled:cursor-not-allowed hover:brightness-110"
            style="background: var(--c-primary); color: white;"
            :disabled="!pickerSel || busy || (picker?.mode === 'scope' && !scopeRoot)"
            @click="confirmAdoptPicker"
          >
            {{ t("common.confirm") }}
          </button>
        </div>
      </template>
    </AppDialog>
  </div>
</template>

<style scoped>
/* 厂商分区之间的分隔 */
.plugin-vendor-section {
  padding: 8px 10px;
  border-radius: var(--radius-lg);
  border: 1px solid var(--c-border);
  background: var(--c-surface);
  box-shadow: var(--shadow-sm);
  transition:
    border-color var(--dur-fast) var(--ease-out),
    box-shadow var(--dur-base) var(--ease-out);
}

.plugin-vendor-section:hover {
  border-color: color-mix(in srgb, var(--c-plugin, #8b5cf6) 22%, var(--c-border));
}

.plugin-vendor-section + .plugin-vendor-section {
  margin-top: 12px;
}

/* 折叠头：hover 底色与图标轻微位移，让「整行可点」更明确 */
.plugin-group-header {
  transition:
    background-color var(--dur-fast) var(--ease-out),
    color var(--dur-fast) var(--ease-out);
}

.plugin-group-header:hover {
  background: var(--c-surface-hover);
}

/* 厂商内容区的层级引导线 */
.plugin-vendor-body {
  border-color: var(--c-border, rgba(139, 92, 246, 0.25));
}

.plugin-skill-card {
  border-radius: var(--radius-md);
  border: 1px solid var(--c-border, rgba(139, 92, 246, 0.25));
  background: var(--c-plugin-light, rgba(139, 92, 246, 0.05));
  transition:
    box-shadow var(--dur-base) var(--ease-out),
    border-color var(--dur-fast) var(--ease-out),
    transform var(--dur-base) var(--ease-out);
}

.plugin-skill-card:hover {
  transform: translateY(-1px);
  box-shadow: var(--shadow-sm);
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

/* 市场组头动作按钮：次要（检查更新）与主按钮（更新市场）同规格，主按钮强调色 */
.market-action-btn {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  height: 24px;
  padding: 0 8px;
  border: 1px solid var(--c-border);
  border-radius: 6px;
  background: var(--c-surface);
  color: var(--c-text-secondary);
  font-size: 10px;
  font-weight: 500;
  cursor: pointer;
  transition: background 0.15s ease, color 0.15s ease, filter 0.15s ease;
}

.market-action-btn:hover:not(:disabled) {
  background: var(--c-surface-hover);
  color: var(--c-text);
}

.market-action-btn--primary {
  border-color: var(--c-primary, #3b82f6);
  background: var(--c-primary, #3b82f6);
  color: #fff;
}

.market-action-btn--primary:hover:not(:disabled) {
  background: var(--c-primary, #3b82f6);
  color: #fff;
  filter: brightness(1.08);
}

.market-action-btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}
</style>
