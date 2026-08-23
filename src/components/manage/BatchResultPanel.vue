<script setup lang="ts">
// 批量操作结果面板（列表级批量与 skill 级批量共用展示）。
// 由父组件控制挂载时机（v-if），内部仅在 result 非空时渲染。
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import type { BatchResult } from "../../composables/useBatchActions";

const props = defineProps<{
  result: BatchResult | null;
}>();

const emit = defineEmits<{
  (e: "close"): void;
}>();

const { t } = useI18n();
const result = computed(() => props.result);
</script>

<template>
  <Teleport to="body">
    <div
      v-if="result"
      class="modal-backdrop fixed inset-0 z-50 flex items-center justify-center p-4"
      @click.self="emit('close')"
    >
      <div class="modal-shell flex w-full max-w-lg flex-col" style="max-height: 80vh;">
        <div class="modal-header shrink-0">
          <h3 class="text-sm font-semibold" style="color: var(--c-text);">
            {{ t("batch.result_title") }}
          </h3>
          <button
            class="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md hover:bg-[var(--c-surface-hover)]"
            style="color: var(--c-text-secondary);"
            type="button"
            :aria-label="t('common.close')"
            @click="emit('close')"
          >
            <X :size="15" />
          </button>
        </div>
        <div class="min-h-0 flex-1 overflow-y-auto p-4 space-y-3">
          <div class="flex items-center gap-3 text-xs">
            <span class="num rounded-full px-1.5 py-0.5 text-[11px]" style="background: var(--c-success-light); color: var(--c-success);">
              {{ result.success }} {{ t("batch.result_success") }}
            </span>
            <span v-if="result.errors > 0" class="num rounded-full px-1.5 py-0.5 text-[11px]" style="background: var(--c-danger-light); color: var(--c-danger);">
              {{ result.errors }} {{ t("batch.result_error") }}
            </span>
            <!-- M6：warnings 不再被吞 -->
            <span v-if="result.warnings > 0" class="num rounded-full px-1.5 py-0.5 text-[11px]" style="background: var(--c-warning-light); color: var(--c-warning);">
              {{ result.warnings }} {{ t("batch.result_warning_group") }}
            </span>
          </div>
          <div class="rounded border text-[11px] overflow-hidden" style="border-color: var(--c-border);">
            <div class="max-h-64 overflow-y-auto">
              <div
                v-for="(detail, i) in result.details.slice(0, 100)"
                :key="i"
                class="flex items-center gap-2 px-3 py-1.5"
                :style="{
                  background: i % 2 ? 'var(--c-surface)' : 'transparent',
                  color:
                    detail.status === 'error'
                      ? 'var(--c-danger)'
                      : detail.status === 'warning'
                        ? 'var(--c-warning)'
                        : 'var(--c-text)',
                }"
              >
                <span class="shrink-0 w-3">{{ detail.status === "success" ? "✓" : detail.status === "warning" ? "!" : "✗" }}</span>
                <span class="truncate flex-1">{{ detail.skillName }}</span>
                <span style="color: var(--c-text-tertiary);">→</span>
                <span class="truncate" style="color: var(--c-text-secondary);">{{ detail.agentName }}</span>
                <span v-if="detail.message" class="truncate text-[11px] max-w-[120px]" :title="detail.message">({{ detail.message }})</span>
              </div>
              <div v-if="result.details.length > 100" class="px-3 py-1.5 text-[11px]" style="color: var(--c-text-tertiary);">
                ... {{ result.details.length - 100 }} {{ t("manage.batch_detail_more") }}
              </div>
            </div>
          </div>
        </div>
        <div class="flex shrink-0 items-center justify-end border-t px-4 py-2.5" style="border-color: var(--c-border);">
          <button
            class="rounded-md px-4 py-1.5 text-[11px] font-medium cursor-pointer"
            style="background: var(--c-primary); color: white;"
            @click="emit('close')"
          >
            {{ t("common.confirm") }}
          </button>
        </div>
      </div>
    </div>
  </Teleport>
</template>
