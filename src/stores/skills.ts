import { defineStore } from "pinia";
import { computed, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type {
  AppConfig,
  MarketplaceUpgradeReport,
  PluginMarketplaceSync,
  Skill,
  SkillUpdateCheck,
  SyncTarget,
} from "../types";
import { useAgentsStore } from "./agents";
import { useAppStore } from "./app";

export interface SyncActionResult {
  synced_count: number;
  errors: string[];
  warnings: string[];
}

// TTL 缓存：避免频繁检测更新
const UPDATE_CHECK_TTL_MS = 60 * 60 * 1000; // 60 分钟
const updateCheckCache = new Map<string, { timestamp: number; result: SkillUpdateCheck }>();

function getCachedCheck(skillId: string): SkillUpdateCheck | null {
  const cached = updateCheckCache.get(skillId);
  if (!cached) return null;
  const now = Date.now();
  if (now - cached.timestamp > UPDATE_CHECK_TTL_MS) {
    updateCheckCache.delete(skillId);
    return null;
  }
  return cached.result;
}

function setCachedCheck(skillId: string, result: SkillUpdateCheck) {
  updateCheckCache.set(skillId, { timestamp: Date.now(), result });
}

export const useSkillsStore = defineStore("skills", () => {
  const skills = ref<Skill[]>([]);
  const loading = ref(false);
  const error = ref<string | null>(null);
  const updateChecks = ref<Record<string, SkillUpdateCheck>>({});
  // M8：plugin 计数入 store（排除已认领项），adopt/更新后可同步刷新
  const pluginSkillsCount = ref(0);

  // 竞态守卫：fetchSkills 与 refreshSkills 共用同一序号——
  // 此前只有 refreshSkills 有守卫，慢的旧 fetchSkills 响应会覆盖新列表
  let listRequestId = 0;

  async function fetchSkills() {
    const requestId = ++listRequestId;
    loading.value = true;
    error.value = null;
    try {
      const result = await invoke<Skill[]>("list_skills");
      if (requestId !== listRequestId) return;
      skills.value = result;
      pruneUpdateChecks(new Set(skills.value.map((s) => s.id)));
    } catch (e: unknown) {
      if (requestId === listRequestId) error.value = String(e);
    } finally {
      if (requestId === listRequestId) loading.value = false;
    }
  }

  async function refreshSkills(): Promise<void> {
    const requestId = ++listRequestId;
    try {
      const nextSkills = await invoke<Skill[]>("list_skills");
      if (requestId !== listRequestId) return;
      skills.value = nextSkills;
      pruneUpdateChecks(new Set(skills.value.map((s) => s.id)));
      error.value = null;
    } catch (e: unknown) {
      if (requestId === listRequestId) error.value = String(e);
    }
  }

  // M8：plugin 计数刷新（口径与 PluginSkillsView 默认视图一致——排除已认领，
  // v0.4 评审 P1-3：同时排除已认领/分发到项目的项，与视图中「未处理」的语义对齐）
  async function refreshPluginSkillsCount() {
    try {
      const pluginSkills = await invoke<Skill[]>("list_plugin_skills");
      pluginSkillsCount.value = pluginSkills.filter(
        (s) => !s.adopted && (s.project_deployments?.length ?? 0) === 0
      ).length;
    } catch {
      pluginSkillsCount.value = 0;
    }
  }

  // v0.4 §7.6：记忆某项目根的默认分发子目录（subdir=null 清除记忆）。
  // 后端返回更新后的完整配置——同步回 app store，让 project_subdir_defaults 立即生效。
  // （InstallDialog 同事会在 projects.ts 提供同名能力，两者互不依赖、在此并存）
  async function setProjectSubdirDefault(root: string, subdir: string | null): Promise<void> {
    const config = await invoke<AppConfig>("set_project_subdir_default", { root, subdir });
    useAppStore().config = config;
  }

  // 清理已不存在于技能列表中的更新检测结果（删除/改名/迁移的 skill），
  // 避免异常徽章统计到"幽灵"条目而筛选列表却为空（刷新一致性）
  function pruneUpdateChecks(validIds: Set<string>) {
    const next: Record<string, SkillUpdateCheck> = {};
    let changed = false;
    for (const [skillId, check] of Object.entries(updateChecks.value)) {
      if (validIds.has(skillId)) {
        next[skillId] = check;
      } else {
        changed = true;
        updateCheckCache.delete(skillId);
      }
    }
    if (changed) updateChecks.value = next;
  }

  // 清除单个 skill 的检测结果（内存 + TTL 缓存）
  function clearUpdateCheck(skillId: string) {
    updateCheckCache.delete(skillId);
    const next = { ...updateChecks.value };
    delete next[skillId];
    updateChecks.value = next;
  }

  async function createLink(skillId: string, agentId: string, silent = false): Promise<string> {
    const result = await invoke<string>("create_link", { skillId, agentId });
    if (!silent) {
      refreshSkills();
      useAgentsStore().fetchAgents();
    }
    return result;
  }

  async function removeLink(skillId: string, agentId: string, sourcePath?: string) {
    await invoke("remove_link", { skillId, agentId, sourcePath: sourcePath ?? null });
    refreshSkills();
    useAgentsStore().fetchAgents();
  }

  async function detachKeepLocalCopy(skillId: string, agentId: string, sourcePath?: string) {
    await invoke("detach_keep_local_copy", { skillId, agentId, sourcePath: sourcePath ?? null });
    refreshSkills();
    useAgentsStore().fetchAgents();
  }

  async function removeAgentSkillCopy(skillId: string, agentId: string, sourcePath: string) {
    await invoke("remove_agent_skill_copy", { skillId, agentId, sourcePath });
    refreshSkills();
    useAgentsStore().fetchAgents();
  }

  // 冗余清理：installSkill 死代码已删除——唯一安装入口是 installSkillFromSource
  // （InstallDialog 的 folder 模式也走 sourceMode="folder"）

  async function installSkillFromSource(
    sourceMode: string,
    sourceValue: string,
    reference = false,
    target?: SyncTarget | null,
    // 补标来源：overwrite=库内同名条目允许快照后覆盖；expectedSkillId=防错（源解析名字不一致即中止）
    overwrite = false,
    expectedSkillId?: string | null
  ): Promise<Skill> {
    const skill = await invoke<Skill>("install_skill_from_source", {
      sourceMode,
      sourceValue,
      reference,
      // v0.4 动作7：null/undefined=装库（现状）；{kind:"project"}=直装到项目
      target: target ?? null,
      overwrite,
      expectedSkillId: expectedSkillId ?? null,
    });
    // 整体替换数组引用（而非原地 push/替换），确保 App 层的 [skills, length] watch 触发
    const i = skills.value.findIndex((s) => s.id === skill.id);
    if (i >= 0) {
      const next = [...skills.value];
      next[i] = skill;
      skills.value = next;
    } else {
      skills.value = [...skills.value, skill];
    }
    return skill;
  }

  async function updateSkill(skillId: string, force = false): Promise<Skill> {
    const skill = await invoke<Skill>("update_skill", { skillId, force });
    // 整体替换数组引用——原地替换既不改引用也不改 length，App 的 watch 不触发，
    // 后端已记录的 Update 历史就不会出现在历史页（4.3）
    const i = skills.value.findIndex((s) => s.id === skill.id);
    if (i >= 0) {
      const next = [...skills.value];
      next[i] = skill;
      skills.value = next;
    } else {
      skills.value = [...skills.value, skill];
    }
    // 更新成功后清除旧检测结果：异常徽章立即消失，下次打开详情时重新检测
    clearUpdateCheck(skillId);
    return skill;
  }

  async function updatePluginSkillsFromMarketplace(marketplace: string): Promise<string[]> {
    const updatedIds = await invoke<string[]>("update_plugin_skills_from_marketplace", { marketplace });
    // 清除已更新 skill 的缓存与检测结果（更新后不再有可用更新）
    for (const id of updatedIds) {
      updateCheckCache.delete(id);
      const next = { ...updateChecks.value };
      delete next[id];
      updateChecks.value = next;
    }
    await refreshSkills();
    return updatedIds;
  }

  /**
   * 清掉某市场相关技能的检测缓存（内存 TTL + 检测结果）。
   * 市场内容或插件版本变化后旧检测结果不再可信，由调用方重跑检查。
   * （市场名在来源上——SkillSource.plugin_marketplace；Skill 自身只有 plugin_source 展示串）
   */
  function clearMarketplaceUpdateChecks(marketplace: string) {
    const next = { ...updateChecks.value };
    let changed = false;
    for (const skill of skills.value) {
      if (skill.sources.some((source) => source.plugin_marketplace === marketplace)) {
        updateCheckCache.delete(skill.id);
        if (skill.id in next) {
          delete next[skill.id];
          changed = true;
        }
      }
    }
    if (changed) updateChecks.value = next;
  }

  /**
   * 同步市场克隆（对官方 CLI 维护的 git 副本做 `git pull --ff-only`）。
   *
   * 为什么需要：官方插件缓存只在 plugin.json 版本号变化时重建。版本号没变而市场已更新时，
   * 缓存永远是旧内容——只有克隆能拉到真值。同步成功后清掉该市场的检测缓存，由调用方重跑检查。
   */
  async function syncPluginMarketplace(marketplace: string): Promise<PluginMarketplaceSync[]> {
    const results = await invoke<PluginMarketplaceSync[]>("sync_plugin_marketplace", { marketplace });
    // 按 status 判定是否真有内容变化（老后端无 status 时按 updated 兜底）；skipped/failed 不清缓存
    const changed = results.some(
      (item) => (item.status ?? (item.updated ? "updated" : "up_to_date")) === "updated"
    );
    if (changed) {
      clearMarketplaceUpdateChecks(marketplace);
    }
    return results;
  }

  /**
   * 应用内一键更新市场：调用官方 CLI 升级该市场的插件（`claude plugin update` / `codex plugin add`），
   * CLI 缺失时后端回退到市场克隆。返回分步报告，调用方据此提示。
   *
   * 成功即清掉该市场相关技能的检测缓存：插件版本/内容已变，旧结果不再可信（调用方随后强制重查）。
   */
  async function upgradeMarketplacePlugins(
    marketplace: string
  ): Promise<MarketplaceUpgradeReport> {
    const report = await invoke<MarketplaceUpgradeReport>("upgrade_marketplace_plugins", {
      marketplace,
    });
    clearMarketplaceUpdateChecks(marketplace);
    return report;
  }

  // 检查插件更新（带 TTL 保护，进入页面时在后台调用；复用 checkSkillUpdate 的缓存）
  // 并发执行：串行时单条慢检查（git fetch / 目录哈希）会把整轮拖到数秒，首屏与刷新都受影响。
  async function checkPluginUpdates(skillIds: string[]): Promise<Record<string, { available: boolean; error?: string }>> {
    const entries = await Promise.all(
      skillIds.map(async (id): Promise<[string, { available: boolean; error?: string }]> => {
        try {
          const check = await checkSkillUpdate(id);
          return [id, { available: check.available, error: check.error }];
        } catch (e) {
          return [id, { available: false, error: String(e) }];
        }
      })
    );
    return Object.fromEntries(entries);
  }

  async function checkSkillUpdate(skillId: string, force = false): Promise<SkillUpdateCheck> {
    // 检查缓存（除非强制刷新）
    if (!force) {
      const cached = getCachedCheck(skillId);
      if (cached) {
        updateChecks.value = { ...updateChecks.value, [skillId]: cached };
        return cached;
      }
    }
    const result = await invoke<SkillUpdateCheck>("check_skill_update", { skillId });
    setCachedCheck(skillId, result);
    updateChecks.value = { ...updateChecks.value, [skillId]: result };
    return result;
  }

  async function checkAllSkillUpdates(): Promise<SkillUpdateCheck[]> {
    const results = await invoke<SkillUpdateCheck[]>("check_all_skill_updates");
    // 结果统一写入 TTL 缓存，checkSkillUpdate 后续可命中
    for (const result of results) setCachedCheck(result.skill_id, result);
    updateChecks.value = Object.fromEntries(results.map((result) => [result.skill_id, result]));
    return results;
  }

  // 恢复上次落盘的更新检测结果（重启后无需重新联网即可看到历史状态）
  async function loadUpdateChecks() {
    const results = await invoke<SkillUpdateCheck[]>("load_update_checks");
    if (results.length > 0) {
      updateChecks.value = Object.fromEntries(results.map((result) => [result.skill_id, result]));
    }
  }

  // 更新异常：有 error 的检测结果
  const updateErrors = computed(() => {
    const errors: Record<string, string> = {};
    for (const [skillId, check] of Object.entries(updateChecks.value)) {
      if (check.error) {
        errors[skillId] = check.error;
      }
    }
    return errors;
  });

  // 更新异常数量
  const updateErrorCount = computed(() => Object.keys(updateErrors.value).length);

  // 监听异常数量变化，更新系统托盘菜单
  watch(updateErrorCount, async (count) => {
    try {
      await invoke("update_tray_menu", { errorCount: count });
    } catch {
      // 静默失败，不影响主流程
    }
  });

  async function deleteSkill(skillId: string) {
    await invoke("delete_library_skill", { skillId });
    clearUpdateCheck(skillId);
    refreshSkills();
    useAgentsStore().fetchAgents();
  }

  async function deleteProjectSource(skillId: string, sourcePath: string) {
    await invoke("delete_project_source", { skillId, sourcePath });
    refreshSkills();
    useAgentsStore().fetchAgents();
  }

  async function previewSkill(skillId: string): Promise<string> {
    return await invoke<string>("preview_skill", { skillId });
  }

  async function previewSkillAtPath(path: string): Promise<string> {
    return await invoke<string>("preview_skill_at_path", { path });
  }

  async function syncToVibe(
    skillId: string,
    agentId: string,
    force = false,
    sourcePath?: string
  ): Promise<string> {
    const result = await invoke<string>("sync_to_vibe", {
      skillId,
      agentId,
      force,
      sourcePath: sourcePath ?? null,
    });
    refreshSkills();
    useAgentsStore().fetchAgents();
    return result;
  }

  async function relink(skillId: string, agentId: string, sourcePath?: string): Promise<string> {
    const result = await invoke<string>("relink", {
      skillId,
      agentId,
      sourcePath: sourcePath ?? null,
    });
    refreshSkills();
    useAgentsStore().fetchAgents();
    return result;
  }

  async function replaceWithLibrary(
    skillId: string,
    agentId: string,
    sourcePath?: string
  ): Promise<string> {
    const result = await invoke<string>("replace_with_library", {
      skillId,
      agentId,
      sourcePath: sourcePath ?? null,
    });
    refreshSkills();
    useAgentsStore().fetchAgents();
    return result;
  }

  async function batchSkillAction(
    skillId: string,
    agentIds: string[],
    action: string,
    silent = false
  ): Promise<SyncActionResult> {
    const result = await invoke<SyncActionResult>("batch_skill_action", { skillId, agentIds, action });
    if (!silent) {
      refreshSkills();
      useAgentsStore().fetchAgents();
    }
    return result;
  }

  async function fetchPluginSkills(): Promise<Skill[]> {
    return invoke<Skill[]>("list_plugin_skills");
  }

  async function adoptPluginSkill(skillId: string, target?: SyncTarget | null): Promise<Skill> {
    const adoptedSkill = await invoke<Skill>("adopt_plugin_skill", {
      skillId,
      // v0.4 动作6：null=认领到库（现状）；{kind:"project"}=认领到项目（D4 冲突报错）
      target: target ?? null,
    });
    // 刷新 regular skills 列表以包含新认领的 skill，并同步 plugin 计数（M8）
    await Promise.all([refreshSkills(), refreshPluginSkillsCount()]);
    return adoptedSkill;
  }

  return {
    skills,
    loading,
    error,
    pluginSkillsCount,
    fetchSkills,
    refreshSkills,
    refreshPluginSkillsCount,
    createLink,
    removeLink,
    detachKeepLocalCopy,
    removeAgentSkillCopy,
    installSkillFromSource,
    updateSkill,
    updatePluginSkillsFromMarketplace,
    syncPluginMarketplace,
    upgradeMarketplacePlugins,
    checkSkillUpdate,
    checkAllSkillUpdates,
    loadUpdateChecks,
    checkPluginUpdates,
    updateChecks,
    updateErrorCount,
    deleteSkill,
    deleteProjectSource,
    previewSkill,
    previewSkillAtPath,
    syncToVibe,
    relink,
    replaceWithLibrary,
    batchSkillAction,
    fetchPluginSkills,
    adoptPluginSkill,
    setProjectSubdirDefault,
  };
});
