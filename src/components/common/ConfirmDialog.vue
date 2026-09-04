<script setup lang="ts">
import { useI18n } from "vue-i18n";
import { useEscapeKey } from "../../composables/useEscapeKey";
import AppDialog from "./AppDialog.vue";

const { t } = useI18n();

useEscapeKey(() => emit("cancel"));

const props = defineProps<{
  title: string;
  message: string;
  confirmText?: string;
  cancelText?: string;
  danger?: boolean;
  disabled?: boolean;
  error?: string | null;
}>();

const emit = defineEmits<{
  confirm: [];
  cancel: [];
}>();
</script>

<template>
  <AppDialog
    :title="props.title"
    size="sm"
    :close-on-backdrop="true"
    @close="emit('cancel')"
  >
    <p class="text-[13px] leading-6" style="color: var(--c-text-secondary);">{{ props.message }}</p>
    <!-- v0.4：可选附加区（如「并入并转链」高级选项 checkbox）；默认不渲染零影响 -->
    <slot name="body" />
    <div
      v-if="props.error"
      class="mt-3 rounded-md px-3 py-2 text-xs"
      style="background: var(--c-danger-light); color: var(--c-danger);"
    >
      {{ props.error }}
    </div>

    <template #footer>
      <button
        class="px-3 py-1.5 text-xs rounded-md border cursor-pointer hover:opacity-80 disabled:opacity-50"
        style="border-color: var(--c-border); color: var(--c-text);"
        :disabled="props.disabled"
        @click="emit('cancel')"
      >
        {{ props.cancelText || t('common.cancel') }}
      </button>
      <button
        class="px-3 py-1.5 text-xs rounded-md cursor-pointer hover:opacity-80 disabled:opacity-50 disabled:cursor-not-allowed"
        :style="{
          background: props.danger ? 'var(--c-danger)' : 'var(--c-primary)',
          color: 'white',
        }"
        :disabled="props.disabled"
        @click="emit('confirm')"
      >
        {{ props.confirmText || t('common.confirm') }}
      </button>
    </template>
  </AppDialog>
</template>
