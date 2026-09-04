import { defineStore } from "pinia";
import { computed, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type {
  AppConfig,
  OpReport,
  ProjectAction,
  ProjectDeploymentTarget,
  ProjectTarget,
  Skill,
} from "../types";
// 说明：skills.ts 目前不反向 import projects.ts，顶层引入无循环；
// 若未来出现循环，可把下方 refreshSkills 调用改为函数内 `await import("./skills")`。
import { useSkillsStore, type SyncActionResult } from "./skills";

/** batch_project_link_action 的 action 取值（与后端契约一致） */
export type ProjectBatchAction = Extract<ProjectAction, "deploy" | "import" | "detach"> | "remove";

/** 按 root 分组的项目目标（root 为配置原样字符串，组顺序 = root 首次出现顺序） */
export interface ProjectTargetGroup {
  root: string;
  targets: ProjectTarget[];
}

export const useProjectsStore = defineStore("projects", () => {
  const targets = ref<ProjectTarget[]>([]);
  const loading = ref(false);
  const error = ref<string | null>(null);

  // 竞态守卫：与 skills / agents store 同型——慢的旧响应不得覆盖新响应
  let listRequestId = 0;

  async function fetchTargets(includeMissing = true) {
    const requestId = ++listRequestId;
    loading.value = true;
    error.value = null;
    try {
      // 后端参数名 include_missing → Tauri IPC 按 camelCase 传递。
      // v0.4 审查 P1-1：缓存默认取全量集合（含 exists=false 的「将创建」候选）——
      // existing-only 缓存会让零技能子目录的新项目根在分发/直装/认领选择器里死锁
      // （store 只有非空数据，UI 的 targets.length===0 补拉守卫永不触发）。
      // 「将创建」行由 store 统一持有；需要真实目录的消费者自行按 exists 过滤。
      const result = await invoke<ProjectTarget[]>("list_project_targets", { includeMissing });
      if (requestId !== listRequestId) return;
      targets.value = result;
    } catch (e: unknown) {
      if (requestId === listRequestId) error.value = String(e);
    } finally {
      if (requestId === listRequestId) loading.value = false;
    }
  }

  /** 强制刷新（与 fetchTargets 同义：缓存全量集合） */
  async function refresh() {
    await fetchTargets(true);
  }

  // 变更后统一刷新：技能列表（来源/哈希/project_deployments 变化）+ 项目目标（skill_count 变化）
  // refreshSkills 等待完成，targets 刷新不阻塞调用方（对齐 skills.ts 中 fetchAgents 的 fire-and-forget 风格）
  async function afterMutation() {
    await useSkillsStore().refreshSkills();
    void fetchTargets(true);
  }

  /** 库 → 项目：分发一份（copy 或 symlink），mode=null 时走配置默认 project_deploy_mode_default */
  async function syncLibraryToProject(
    skillId: string,
    target: ProjectDeploymentTarget,
    opts: { force?: boolean; mode?: "copy" | "symlink" | null } = {}
  ): Promise<OpReport> {
    const result = await invoke<OpReport>("sync_library_to_project", {
      skillId,
      root: target.root,
      subdir: target.subdir,
      force: opts.force ?? false,
      mode: opts.mode ?? null,
    });
    await afterMutation();
    return result;
  }

  /** 项目 → 库：把项目副本并入库；linkMode=true 时入库后项目位置改指库的链接 */
  async function adoptProjectToLibrary(
    skillId: string,
    target: ProjectDeploymentTarget,
    opts: { force?: boolean; linkMode?: boolean } = {}
  ): Promise<Skill> {
    const skill = await invoke<Skill>("adopt_project_skill_to_library", {
      skillId,
      root: target.root,
      subdir: target.subdir,
      force: opts.force ?? false,
      linkMode: opts.linkMode ?? false,
    });
    await afterMutation();
    return skill;
  }

  /** 摘链：断开项目位置指向库的链接并保留独立副本；后端返回落位模式（"copy"）。
   * 审查 P2-10a：v0.4 起项目上下文内 UI 直接经本 action，原「返回路径」语义已不适用 */
  async function detachProjectLink(
    skillId: string,
    target: ProjectDeploymentTarget
  ): Promise<string> {
    const removedPath = await invoke<string>("detach_project_link", {
      skillId,
      root: target.root,
      subdir: target.subdir,
    });
    await afterMutation();
    return removedPath;
  }

  /** 同一 skill 对多个项目位置批量操作（deploy/import/detach/remove） */
  async function batchProjectAction(
    skillId: string,
    targetsArg: ProjectDeploymentTarget[],
    action: ProjectBatchAction
  ): Promise<SyncActionResult> {
    const result = await invoke<SyncActionResult>("batch_project_link_action", {
      skillId,
      targets: targetsArg,
      action,
    });
    await afterMutation();
    return result;
  }

  /**
   * v0.4 §7.6：记住某项目根的默认技能子目录（InstallDialog 用户手动选定 subdir 后调用）。
   * 后端 `set_project_subdir_default` 立即落盘并返回完整 Config；这里把返回值同步进
   * appStore.config——运行时 store 状态写入，不改 app.ts 文件；appStore 经动态 import
   * 取用，避免与 app.ts 产生顶层耦合。若同步失败（理论上仅 Pinia 未激活时），
   * 后端已落盘，前端在下次 fetchConfig（应用重启/设置保存）时自然读到新值。
   */
  async function setSubdirDefault(root: string, subdir: string): Promise<void> {
    // camelCase IPC：root / subdir（subdir 传 null 可清除记忆，本 action 只做设置）
    const config = await invoke<AppConfig>("set_project_subdir_default", { root, subdir });
    try {
      const { useAppStore } = await import("./app");
      useAppStore().config = config;
    } catch (e: unknown) {
      console.error("setSubdirDefault: sync appStore.config failed:", e);
    }
  }

  /** 按 root 分组（root 首次出现顺序），供 UI 渲染「项目 → 子目录」两级列表 */
  const listTargets = computed<ProjectTargetGroup[]>(() => {
    const groups: ProjectTargetGroup[] = [];
    const index = new Map<string, number>();
    for (const t of targets.value) {
      const at = index.get(t.root);
      if (at === undefined) {
        index.set(t.root, groups.length);
        groups.push({ root: t.root, targets: [t] });
      } else {
        groups[at].targets.push(t);
      }
    }
    return groups;
  });

  /** 纯 selector：取某 root（配置原样字符串）下的全部目标位置 */
  function targetsForRoot(root: string): ProjectTarget[] {
    return targets.value.filter((t) => t.root === root);
  }

  return {
    targets,
    loading,
    error,
    listTargets,
    targetsForRoot,
    fetchTargets,
    refresh,
    syncLibraryToProject,
    adoptProjectToLibrary,
    detachProjectLink,
    batchProjectAction,
    setSubdirDefault,
  };
});
