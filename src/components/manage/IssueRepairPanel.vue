<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import type { Agent, Skill } from "../../types";
import { classifySkillSources } from "./manageFilters";

export type RepairGroupId = "conflict" | "dangling" | "missing_lib" | "project_only" | "linked_elsewhere";

const props = defineProps<{
  skills: Skill[];
  agents: Agent[];
}>();

const emit = defineEmits<{
  // 点击分组 = 应用对应筛选（显式动作，不自动全选、不自动弹批量）
  (e: "filter-group", group: RepairGroupId): void;
}>();

const { t } = useI18n();

// 四组谓词统一走 classifySkillSources（判定同源）：
// 插件/外部来源不再计入 Agent —— 与旧实现相比组计数会变化，属预期修正。
const groups = computed(() => {
  const data = [
    {
      id: "conflict" as const,
      label: t("manage.repair_conflicts"),
      icon: "TriangleAlert",
      color: "var(--c-warning)",
      skills: props.skills.filter((skill) => skill.has_conflict),
    },
    {
      id: "dangling" as const,
      label: t("manage.repair_dangling"),
      icon: "CircleSlash",
      color: "var(--c-danger)",
      skills: props.skills.filter((skill) => skill.has_dangling),
    },
    {
      id: "missing_lib" as const,
      label: t("manage.repair_missing_lib"),
      icon: "Package",
      color: "var(--c-primary)",
      skills: props.skills.filter((skill) => {
        const c = classifySkillSources(skill, props.agents);
        return !c.hasLibrary && c.hasAgent && c.hasProject;
      }),
    },
    {
      // v0.4（§7.4-3）：仅项目存在的技能——承接「并入库」入口（项目工作区处理）
      id: "project_only" as const,
      label: t("manage.repair_project_only"),
      icon: "FileBox",
      color: "var(--c-info)",
      skills: props.skills.filter((skill) => {
        const c = classifySkillSources(skill, props.agents);
        return !c.hasLibrary && !c.hasAgent && c.hasProject;
      }),
    },
    {
      id: "linked_elsewhere" as const,
      label: t("manage.repair_linked_elsewhere"),
      icon: "Share2",
      color: "var(--c-warning)",
      skills: props.skills.filter((skill) => {
        const c = classifySkillSources(skill, props.agents);
        return c.hasLinkedElsewhere;
      }),
    },
  ];
  return data.filter((group) => group.skills.length > 0);
});

// 总数按唯一 skill id 去重（组间可重叠，不按组长度求和）
const totalIssueSkills = computed(() => {
  const ids = new Set<string>();
  for (const group of groups.value) {
    for (const skill of group.skills) ids.add(skill.id);
  }
  return ids.size;
});

function handleGroupClick(group: (typeof groups.value)[number]) {
  emit("filter-group", group.id);
}
</script>

<template>
  <div
    v-if="groups.length > 0"
    class="rounded-lg border p-2.5"
    style="border-color: var(--c-border-subtle); background: var(--c-bg);"
  >
    <div class="mb-2 flex items-center gap-2">
      <CircleAlert :size="14" style="color: var(--c-warning);" />
      <span class="text-xs font-semibold" style="color: var(--c-text-strong);">
        {{ t("manage.repair_title") }}
      </span>
      <span class="truncate text-[11px]" style="color: var(--c-text-secondary);">
        {{ totalIssueSkills }} {{ t("manage.repair_groups") }}
      </span>
    </div>
    <div
      class="grid grid-cols-1 gap-1.5 sm:grid-cols-2"
    >
      <button
        v-for="group in groups"
        :key="group.id"
        type="button"
        class="rounded-md border px-2.5 py-2 text-left cursor-pointer transition-colors hover:bg-[var(--c-surface-hover)]"
        style="border-color: var(--c-border-subtle);"
        @click="handleGroupClick(group)"
      >
        <div class="flex items-center gap-2">
          <component :is="group.icon" :size="13" :style="{ color: group.color }" />
          <span class="truncate text-[10px] font-medium" style="color: var(--c-text);">{{ group.label }}</span>
          <span class="ml-auto text-[11px]" :style="{ color: group.color }">{{ group.skills.length }}</span>
        </div>
      </button>
    </div>
  </div>
</template>
