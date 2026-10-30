<script setup lang="ts">
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useToast } from "../../composables/useToast";
import { useSkillAgentStatus } from "../../composables/useSkillAgentStatus";
import { useSkillActions } from "../../composables/useSkillActions";
import type { Skill, Agent } from "../../types";
import { classifySkillSources } from "./manageFilters";
import ConfirmDialog from "../common/ConfirmDialog.vue";
import StatusPopover from "../common/StatusPopover.vue";
import SkillDetail from "./SkillDetail.vue";

const props = defineProps<{
  skill: Skill;
  agents: Agent[];
  expanded?: boolean;
  selected?: boolean;
}>();

const emit = defineEmits<{
  (e: "update:expanded", value: boolean): void;
  (e: "toggle:select", skillId: string): void;
  (e: "sync-plugin", skillId: string): void;
}>();

const { t } = useI18n();
const toast = useToast();
const actions = useSkillActions((k, p) => t(k, p as Record<string, unknown>));

const agentsRef = computed(() => props.agents);
const skillRef = computed(() => props.skill);
const { allAgentStatuses, syncedCount, totalCount } =
  useSkillAgentStatus(skillRef, agentsRef, (k, p) => t(k, p as Record<string, unknown>));

const expandedLocal = ref(false);
const isExpanded = computed({
  get: () => props.expanded ?? expandedLocal.value,
  set: (v: boolean) => {
    if (props.expanded === undefined) {
      expandedLocal.value = v;
    } else {
      emit("update:expanded", v);
    }
  },
});

const previewContent = ref("");
const previewLoading = ref(false);
const showPreview = ref(false);
const showDeleteConfirm = ref(false);

// ── Agent 状态图例（聚合状态点 + StatusPopover） ──
const legendOpen = ref(false);
const legendPinned = ref(false);
const legendTrigger = ref<HTMLElement | null>(null);
let legendHideTimer: ReturnType<typeof setTimeout> | null = null;

function clearLegendHideTimer() {
  if (legendHideTimer) {
    clearTimeout(legendHideTimer);
    legendHideTimer = null;
  }
}

function showLegend(pinned = false) {
  clearLegendHideTimer();
  if (pinned) legendPinned.value = true;
  legendOpen.value = true;
}

function scheduleHideLegend() {
  if (legendPinned.value) return;
  clearLegendHideTimer();
  legendHideTimer = setTimeout(() => {
    legendOpen.value = false;
  }, 120);
}

function closeLegend() {
  clearLegendHideTimer();
  legendPinned.value = false;
  legendOpen.value = false;
}

function toggleLegend() {
  if (legendOpen.value && legendPinned.value) {
    closeLegend();
    return;
  }
  showLegend(true);
}

const hasLibrarySource = computed(() => props.skill.sources.some((s) => s.from === "vibe-lib"));

// 项目作用域来源（可多个，不同项目目录不同）
const projectSources = computed(() =>
  props.skill.sources.filter((s) => s.source_kind === "project" || s.from.startsWith("project:"))
);
const projectLabels = computed(() =>
  projectSources.value.map((s) => {
    const raw = s.from.replace(/^project:/, "");
    const parts = raw.split(/[\\/]/).filter(Boolean);
    return { name: parts[parts.length - 1] || "Project", key: s.from };
  })
);
// v0.4（§7.2/D7）：项目副本与库哈希不一致 → chip 加警示点（漂移不再点亮全局
// conflict 徽章，行级提醒走这里；悬空项目链接 content_hash 为空不误报）
const projectDrift = computed(() => {
  const lib = props.skill.sources.find((s) => s.from === "vibe-lib");
  if (!lib?.content_hash) return false;
  return projectSources.value.some(
    (s) => s.content_hash !== "" && s.content_hash !== lib.content_hash
  );
});
const hasLinkedElsewhere = computed(
  () => classifySkillSources(props.skill, props.agents).hasLinkedElsewhere
);

// 检查是否从 Plugin 认领过来的
const isAdoptedFromPlugin = computed(() => {
  return props.skill.sources.some((s) => s.origin?.method === "marketplace");
});

// ── 行级状态：左侧状态色条 + 聚合状态点 ──
const statusStripeColor = computed(() => {
  const s = props.skill;
  if (s.has_dangling) return "var(--c-danger)";
  if (s.has_conflict) return "var(--c-warning)";
  if (s.is_duplicate) return "var(--c-info)";
  if (s.from_plugin) return "var(--c-plugin, #8b5cf6)";
  return "transparent";
});

const aggregateStatusColor = computed(() => {
  const s = props.skill;
  if (s.has_dangling) return "var(--c-danger)";
  if (s.has_conflict) return "var(--c-warning)";
  if (s.is_duplicate) return "var(--c-info)";
  if (hasLinkedElsewhere.value) return "var(--c-warning)";
  if (totalCount.value > 0) {
    return syncedCount.value === totalCount.value
      ? "var(--c-success)"
      : "var(--c-warning)";
  }
  return "var(--c-text-tertiary)";
});

function statusTip(item: (typeof allAgentStatuses.value)[number]): string {
  const parts = [`${item.agent.name}: ${item.statusLabel}`, displayPath(item.agent.skills_dir)];
  if (item.source?.path) parts.push(`${t("manage.source_path")}: ${displayPath(item.source.path)}`);
  if (item.source?.symlink_target) parts.push(`${t("manage.symlink_target")}: ${displayPath(item.source.symlink_target)}`);
  return parts.join("\n");
}

function displayPath(path: string | undefined): string {
  return (path || "").replace(/[\\/]+/g, "/");
}

async function toggleExpand() {
  isExpanded.value = !isExpanded.value;
}

async function togglePreview() {
  showPreview.value = !showPreview.value;
  if (showPreview.value && !previewContent.value) {
    previewLoading.value = true;
    previewContent.value = await actions.loadPreview(props.skill);
    previewLoading.value = false;
  }
}

async function handleDelete() {
  try {
    if (hasLibrarySource.value) {
      await actions.deleteLibrarySkill(props.skill);
    } else if (projectSources.value.length === 1) {
      await actions.deleteProjectSkill(props.skill, projectSources.value[0]);
    }
    showDeleteConfirm.value = false;
  } catch (e: unknown) {
    toast.show(String(e), "error");
  }
}

function handleSyncPlugin() {
  emit("sync-plugin", props.skill.id);
}
</script>

<template>
  <div
    class="skill-row-shell relative"
    :style="{
      borderColor: skill.has_conflict
        ? 'color-mix(in srgb, var(--c-warning) 62%, var(--c-border))'
        : skill.has_dangling
          ? 'color-mix(in srgb, var(--c-danger) 62%, var(--c-border))'
          : skill.is_duplicate
            ? 'color-mix(in srgb, var(--c-info) 62%, var(--c-border))'
            : selected || isExpanded
              ? 'color-mix(in srgb, var(--c-primary) 55%, var(--c-border))'
              : 'var(--c-border)',
      background: selected ? 'var(--c-primary-light)' : undefined,
    }"
  >
    <!-- 左侧状态色条 -->
    <span
      class="absolute inset-y-0 left-0 w-1"
      :style="{ background: statusStripeColor }"
      aria-hidden="true"
    />

    <!-- 卡片头（两行）：点击展开行内详情 -->
    <div class="select-none px-3.5 py-2.5 cursor-pointer" @click="toggleExpand">
      <!-- 行 1：名称 + 徽章 + 状态（左）+ 操作（右） -->
      <div class="flex items-center gap-2.5">
        <input
          type="checkbox"
          :checked="selected"
          class="w-3.5 h-3.5 rounded cursor-pointer shrink-0"
          style="accent-color: var(--c-primary);"
          :aria-label="t('common.select')"
          @click.stop="emit('toggle:select', props.skill.id)"
        />
        <span class="text-sm font-semibold truncate" style="color: var(--c-text-strong);">
          {{ skill.name || skill.id }}
        </span>

        <span
          v-for="project in projectLabels"
          :key="project.key"
          class="badge badge--primary shrink-0 inline-flex items-center gap-1"
          :title="projectDrift
            ? `${project.name} · ${t('manage.source_kind_project')} · ${t('projects.stateDrifted')}`
            : `${project.name} · ${t('manage.source_kind_project')}`"
        >
          {{ project.name }}
          <span
            v-if="projectDrift"
            class="inline-block h-1.5 w-1.5 rounded-full shrink-0"
            style="background: var(--c-warning);"
          />
        </span>
        <span
          v-if="skill.from_plugin && skill.plugin_source"
          class="badge badge--plugin shrink-0"
        >
          {{ skill.plugin_source }}
        </span>
        <span v-else-if="isAdoptedFromPlugin" class="badge badge--plugin shrink-0">
          {{ t("plugins.from_plugin") }}
        </span>
        <span v-if="skill.missing_name" class="badge badge--danger shrink-0">
          {{ t("manage.missing_name") }}
        </span>

        <!-- 状态区：跟随名称，信息归左 -->
        <span
          class="flex shrink-0 items-center gap-1.5"
          @mouseleave="scheduleHideLegend"
        >
          <span class="num text-[11px] shrink-0" style="color: var(--c-text-secondary);">
            {{ syncedCount }}/{{ totalCount }}
          </span>
          <span
            class="w-2.5 h-2.5 rounded-full shrink-0 inline-block"
            :style="{ background: aggregateStatusColor, boxShadow: '0 0 0 2px var(--c-surface)' }"
            :title="t('manage.agent_status_legend')"
            @mouseenter="showLegend()"
          />
          <button
            ref="legendTrigger"
            class="w-5 h-5 inline-flex items-center justify-center rounded cursor-help"
            style="color: var(--c-text-secondary);"
            :title="t('manage.agent_status_legend')"
            @mouseenter="showLegend()"
            @click.stop="toggleLegend"
          >
            <CircleAlert :size="12" />
          </button>

          <StatusPopover
            v-model="legendOpen"
            :trigger="legendTrigger"
            :width="288"
          >
            <div @mouseenter="showLegend()" @mouseleave="scheduleHideLegend">
              <div class="text-[11px] font-semibold mb-2" style="color: var(--c-text);">
                {{ t("manage.agent_status_legend") }}
              </div>
              <div v-for="item in allAgentStatuses" :key="item.agent.id" class="flex items-start gap-2 py-1">
                <span
                  class="w-2 h-2 rounded-full mt-1 shrink-0"
                  :style="{ background: item.statusColor }"
                  :title="statusTip(item)"
                />
                <div class="min-w-0">
                  <div class="text-[11px] truncate" style="color: var(--c-text);">
                    {{ item.agent.name }} - {{ item.statusLabel }}
                  </div>
                </div>
              </div>
            </div>
          </StatusPopover>
        </span>

        <!-- 操作区：最右 -->
        <span class="ml-auto flex shrink-0 items-center gap-1">
          <button
            v-if="skill.from_plugin && !hasLibrarySource"
            class="h-6 px-2 inline-flex items-center justify-center rounded cursor-pointer transition-colors text-[11px] font-medium"
            style="background: var(--c-plugin-light, rgba(139, 92, 246, 0.15)); color: var(--c-plugin, #8b5cf6);"
            @click.stop="handleSyncPlugin"
            :title="t('manage.sync_to_library')"
          >
            <DownloadCloud :size="12" class="mr-1" />
            {{ t("manage.sync_to_library") }}
          </button>
          <button
            class="row-action"
            :style="{
              background: showPreview ? 'var(--c-primary-light)' : 'transparent',
              color: showPreview ? 'var(--c-primary)' : 'var(--c-text-secondary)',
            }"
            @click.stop="togglePreview"
            :title="t('skills.preview')"
          >
            <Eye :size="14" />
          </button>
          <button
            v-if="hasLibrarySource || projectSources.length === 1"
            class="row-action"
            style="color: var(--c-danger);"
            @click.stop="showDeleteConfirm = true"
            :title="hasLibrarySource ? t('skills.delete_library') : t('skills.delete_project')"
          >
            <Trash2 :size="14" />
          </button>
        </span>
      </div>

      <!-- 行 2：描述（单行省略，弱化处理） -->
      <div class="mt-0.5 pl-[26px]">
        <p v-if="skill.description" class="truncate text-[11px] leading-[1.45]" style="color: var(--c-text-secondary);">
          {{ skill.description }}
        </p>
        <p v-else class="truncate text-[11px] italic leading-[1.45] opacity-70" style="color: var(--c-text-tertiary);">
          {{ t("manage.no_description") }}
        </p>
      </div>
    </div>

    <!-- 行内预览 -->
    <div v-if="showPreview" class="px-3.5 pb-3">
      <div
        v-if="previewContent"
        class="markdown-body rounded-md border p-3 max-h-[300px] overflow-y-auto"
        style="background: var(--c-bg); border-color: var(--c-border);"
        v-html="previewContent"
      />
      <div v-else-if="previewLoading" class="text-xs" style="color: var(--c-text-secondary);">
        {{ t("app.loading") }}
      </div>
    </div>

    <!-- 行内详情展开 -->
    <Transition name="slide">
      <div v-if="isExpanded" class="border-t px-3.5 pb-3.5" style="border-color: var(--c-border);">
        <SkillDetail :skill="skill" :agents="agents" embedded />
      </div>
    </Transition>

    <ConfirmDialog
      v-if="showDeleteConfirm"
      :title="hasLibrarySource ? t('skills.delete_library') : t('skills.delete_project')"
      :message="hasLibrarySource ? t('skills.delete_library_confirm', { name: skill.name }) : t('skills.delete_project_confirm', { name: skill.name })"
      :confirm-text="hasLibrarySource ? t('skills.delete_library') : t('skills.delete_project')"
      :danger="true"
      @confirm="handleDelete"
      @cancel="showDeleteConfirm = false"
    />
  </div>
</template>

<style scoped>
.badge {
  display: inline-flex;
  align-items: center;
  padding: 1px 7px;
  border-radius: 6px;
  font-size: 11px;
  font-weight: 500;
  line-height: 1.4;
  white-space: nowrap;
}

.badge--primary {
  background: var(--c-primary-light);
  color: var(--c-primary);
}

.badge--plugin {
  background: var(--c-plugin-light, rgba(139, 92, 246, 0.15));
  color: var(--c-plugin, #8b5cf6);
}

.badge--danger {
  background: var(--c-danger-light);
  color: var(--c-danger);
}

.row-action {
  width: 28px;
  height: 28px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  border-radius: var(--radius-sm);
  transition:
    background-color var(--dur-fast) var(--ease-out),
    color var(--dur-fast) var(--ease-out),
    transform var(--dur-fast) var(--ease-out);
}

.row-action:active {
  transform: scale(0.92);
}

.row-action:hover {
  background: var(--c-surface-hover);
}
</style>
