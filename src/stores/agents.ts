import { defineStore } from "pinia";
import { ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { Agent } from "../types";
import { useSkillsStore } from "./skills";

const COMMON_AGENT_IDS = new Set(["agents-shared", "agents-common"]);

function commonAgentName() {
  // 冗余清理：不再手写三分支文案绕过 i18n，统一取 locale 后查 key
  const locale = localStorage.getItem("vibe-locale") || "zh";
  const messages: Record<string, string> = {
    en: "Agents Common",
    "zh-TW": "Agents 公共技能目錄",
    zh: "Agents 公共技能目录",
  };
  return messages[locale] ?? messages.zh;
}

function normalizeAgentForDisplay(agent: Agent): Agent {
  if (agent.kind !== "common" && !COMMON_AGENT_IDS.has(agent.id)) return agent;
  return {
    ...agent,
    kind: "common",
    name: commonAgentName(),
  };
}

export const useAgentsStore = defineStore("agents", () => {
  const agents = ref<Agent[]>([]);
  const loading = ref(false);
  const error = ref<string | null>(null);

  // 竞态守卫：与 skills store 同型——慢的旧响应不得覆盖新响应
  let fetchRequestId = 0;

  async function fetchAgents() {
    const requestId = ++fetchRequestId;
    loading.value = true;
    error.value = null;
    try {
      const result = await invoke<Agent[]>("list_agents");
      if (requestId !== fetchRequestId) return;
      agents.value = result.map(normalizeAgentForDisplay);
    } catch (e: unknown) {
      if (requestId === fetchRequestId) error.value = String(e);
    } finally {
      if (requestId === fetchRequestId) loading.value = false;
    }
  }

  async function addCustomAgentWithOptions(
    name: string,
    skillsDir: string,
    detectDir?: string,
    additionalScanDirs: string[] = []
  ): Promise<Agent> {
    try {
      const agent = await invoke<Agent>("add_custom_agent_with_options", {
        name,
        skillsDir,
        detectDir: detectDir || null,
        additionalScanDirs,
      });
      await fetchAgents();
      return agent;
    } catch (e: unknown) {
      throw new Error(String(e));
    }
  }

  async function updateAgent(
    agentId: string,
    updates: { name?: string; skillsDir?: string; detectDir?: string | null; additionalScanDirs?: string[]; enabled?: boolean }
  ): Promise<Agent> {
    try {
      const agent = await invoke<Agent>("update_agent", {
        agentId,
        name: updates.name ?? null,
        skillsDir: updates.skillsDir ?? null,
        detectDir: updates.detectDir === undefined ? null : updates.detectDir,
        additionalScanDirs: updates.additionalScanDirs ?? null,
        enabled: updates.enabled ?? null,
      });
      await fetchAgents();
      await useSkillsStore().fetchSkills();
      return agent;
    } catch (e: unknown) {
      throw new Error(String(e));
    }
  }

  async function removeCustomAgent(agentId: string) {
    try {
      await invoke("remove_custom_agent", { agentId });
      await fetchAgents();
      await useSkillsStore().fetchSkills();
    } catch (e: unknown) {
      throw new Error(String(e));
    }
  }

  async function setVibeSkillsPath(newPath: string, migrate: boolean) {
    try {
      await invoke("set_vibe_skills_path", { newPath, migrate });
      await fetchAgents();
      await useSkillsStore().fetchSkills();
    } catch (e: unknown) {
      throw new Error(String(e));
    }
  }

  return {
    agents,
    loading,
    error,
    fetchAgents,
    addCustomAgentWithOptions,
    updateAgent,
    removeCustomAgent,
    setVibeSkillsPath,
  };
});
