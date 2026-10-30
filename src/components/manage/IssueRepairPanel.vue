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
  <div v-if="groups.length > 0" class="repair-panel">
    <div class="repair-panel__head">
      <span class="repair-panel__head-icon">
        <CircleAlert :size="13" />
      </span>
      <span class="repair-panel__title">{{ t("manage.repair_title") }}</span>
      <span class="repair-panel__summary num">
        {{ totalIssueSkills }} {{ t("manage.repair_groups") }}
      </span>
    </div>
    <div class="repair-grid">
      <button
        v-for="group in groups"
        :key="group.id"
        type="button"
        class="repair-chip"
        :style="{ '--chip-accent': group.color }"
        @click="handleGroupClick(group)"
      >
        <component :is="group.icon" :size="14" class="repair-chip__icon" />
        <span class="repair-chip__label">{{ group.label }}</span>
        <span class="repair-chip__count num">{{ group.skills.length }}</span>
      </button>
    </div>
  </div>
</template>

<style scoped>
.repair-panel {
  padding: 10px 12px 12px;
  border-radius: var(--radius-lg);
  border: 1px solid var(--c-border-subtle);
  background: var(--c-surface);
  box-shadow: var(--shadow-sm);
}

.repair-panel__head {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 9px;
}

.repair-panel__head-icon {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 22px;
  height: 22px;
  border-radius: 50%;
  color: var(--c-warning);
  background: color-mix(in srgb, var(--c-warning) 12%, transparent);
}

.repair-panel__title {
  font-size: 12px;
  font-weight: 600;
  color: var(--c-text-strong);
}

.repair-panel__summary {
  font-size: 11px;
  color: var(--c-text-secondary);
}

.repair-grid {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

/* 每个分组一个「带左侧色条的小卡片」，比原来只有左标签右数字的格子更能看出该修什么 */
.repair-chip {
  position: relative;
  flex: 0 0 auto;
  min-width: 164px;
  display: flex;
  align-items: center;
  gap: 8px;
  min-height: 38px;
  padding: 6px 10px 6px 12px;
  border-radius: var(--radius-md);
  border: 1px solid var(--c-border-subtle);
  background: var(--c-surface);
  cursor: pointer;
  text-align: left;
  transition:
    border-color var(--dur-fast) var(--ease-out),
    background-color var(--dur-fast) var(--ease-out),
    box-shadow var(--dur-base) var(--ease-out),
    transform var(--dur-fast) var(--ease-out);
}

.repair-chip::before {
  content: "";
  position: absolute;
  left: 0;
  top: 20%;
  bottom: 20%;
  width: 3px;
  border-radius: 0 3px 3px 0;
  background: var(--chip-accent);
  opacity: 0.85;
  transition: top var(--dur-fast) var(--ease-out), bottom var(--dur-fast) var(--ease-out);
}

.repair-chip:hover {
  border-color: color-mix(in srgb, var(--chip-accent) 34%, var(--c-border));
  background: color-mix(in srgb, var(--chip-accent) 5%, var(--c-surface));
  box-shadow: var(--shadow-sm);
}

.repair-chip:hover::before {
  top: 8%;
  bottom: 8%;
}

.repair-chip:active {
  transform: scale(0.99);
}

.repair-chip__icon {
  flex-shrink: 0;
  color: var(--chip-accent);
}

.repair-chip__label {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 11px;
  font-weight: 500;
  color: var(--c-text);
}

.repair-chip__count {
  margin-left: auto;
  padding: 1px 7px;
  border-radius: 999px;
  font-size: 11px;
  font-weight: 600;
  color: var(--chip-accent);
  background: color-mix(in srgb, var(--chip-accent) 12%, transparent);
}
</style>
