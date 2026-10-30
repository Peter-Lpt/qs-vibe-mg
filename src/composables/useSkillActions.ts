import { ref } from "vue";
import { openPath } from "@tauri-apps/plugin-opener";
import { useSkillsStore } from "../stores/skills";
import { useToast } from "./useToast";
import type { Skill, SkillSource } from "../types";
import type { AgentStatus } from "./useSkillAgentStatus";
import { actionSuccessLabel } from "./skillActionRegistry";
import { renderMarkdown } from "../utils/markdown";

export type SkillActionSource =
  | Pick<SkillSource, "path" | "from" | "is_symlink" | "symlink_target">
  | { path: string; from?: string; is_symlink?: boolean; symlink_target?: string };

export function useSkillActions(t: (key: string, params?: Record<string, unknown>) => string) {
  const skillsStore = useSkillsStore();
  const toast = useToast();
  const previewContent = ref("");
  const previewLoading = ref(false);

  async function loadPreview(skill: Skill, source?: SkillActionSource) {
    previewLoading.value = true;
    try {
      const md = source?.path
        ? await skillsStore.previewSkillAtPath(source.path)
        : await skillsStore.previewSkill(skill.id);
      previewContent.value = renderMarkdown(md);
      return previewContent.value;
    } catch (e: unknown) {
      previewContent.value = "";
      toast.show(String(e), "error");
      return "";
    } finally {
      previewLoading.value = false;
    }
  }

  async function reveal(source: SkillActionSource) {
    try {
      await openPath(source.path);
    } catch (e: unknown) {
      toast.show(String(e), "error");
    }
  }

  function copyPath(source: SkillActionSource, target = false) {
    const value = target && source.symlink_target ? source.symlink_target : source.path;
    navigator.clipboard?.writeText(value).then(
      () => toast.show(t("manage.path_copied") || "Path copied", "success"),
      () => toast.show(value, "info")
    );
  }

  async function deleteLibrarySkill(skill: Skill) {
    await skillsStore.deleteSkill(skill.id);
    toast.show(t("skills.deleted_from_library", { skill: skill.name || skill.id }), "success");
  }

  async function deleteProjectSkill(skill: Skill, source: SkillActionSource) {
    await skillsStore.deleteProjectSource(skill.id, source.path);
    // 项目副本删除 ≠ 从技能库删除：库内条目仍在，文案必须区分（否则用户以为库被清了）
    toast.show(t("skills.deleted_from_project", { skill: skill.name || skill.id }), "success");
  }

  // 冗余清理：link/unlink/syncToLibrary/relink 包装已删除——
  // 组件一律走 runAgentAction（动作注册表收口）或直调 store

  async function runAgentAction(skill: Skill, status: AgentStatus) {
    switch (status.action) {
      case "link":
        await skillsStore.createLink(skill.id, status.agent.id);
        break;
      case "unlink":
        await skillsStore.removeLink(skill.id, status.agent.id, status.source?.path);
        break;
      case "sync_to_vibe":
        await skillsStore.syncToVibe(skill.id, status.agent.id, true, status.source?.path);
        break;
      case "relink":
        await skillsStore.relink(skill.id, status.agent.id, status.source?.path);
        break;
      case "remove_dangling":
        await skillsStore.removeLink(skill.id, status.agent.id, status.source?.path);
        break;
      default:
        return;
    }
    const message = actionSuccessLabel(t, status.action, status.agent.name);
    if (message) toast.show(message, "success");
  }

  return {
    previewContent,
    previewLoading,
    loadPreview,
    reveal,
    copyPath,
    deleteLibrarySkill,
    deleteProjectSkill,
    runAgentAction,
  };
}
