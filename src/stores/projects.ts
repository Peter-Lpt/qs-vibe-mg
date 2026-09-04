import { defineStore } from "pinia";
import { computed, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type {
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

  async function fetchTargets(includeMissing = false) {
    const requestId = ++listRequestId;
    loading.value = true;
    error.value = null;
    try {
      // 后端参数名 include_missing → Tauri IPC 按 camelCase 传递
      const result = await invoke<ProjectTarget[]>("list_project_targets", { includeMissing });
      if (requestId !== listRequestId) return;
      targets.value = result;
    } catch (e: unknown) {
      if (requestId === listRequestId) error.value = String(e);
    } finally {
      if (requestId === listRequestId) loading.value = false;
    }
  }

  /** 强制刷新：连带列出不存在的候选目录（exists=false，分发时会自动创建） */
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

  /** 摘链：断开项目位置指向库的链接，保留项目副本；返回被摘除的路径 */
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
  };
});
