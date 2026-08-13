<script setup lang="ts">
// 通用弹窗：遮罩 + 居中 shell + 可选标题栏/关闭按钮 + body/footer 插槽。
// 用法：<AppDialog title="..." size="md" @close="..."> body </AppDialog>
//      <template #footer> 按钮区 </template>
// Esc 与遮罩点击默认关闭（可通过 closeOnBackdrop 关闭遮罩点击）。
import { useEscapeKey } from "../../composables/useEscapeKey";

withDefaults(
  defineProps<{
    title?: string;
    size?: "sm" | "md" | "lg";
    closeOnBackdrop?: boolean;
    showCloseButton?: boolean;
  }>(),
  { size: "md", closeOnBackdrop: true, showCloseButton: true }
);

const emit = defineEmits<{
  (e: "close"): void;
}>();

useEscapeKey(() => emit("close"));

const sizeClass = {
  sm: "max-w-sm",
  md: "max-w-lg",
  lg: "max-w-2xl",
};
</script>

<template>
  <Teleport to="body">
    <Transition name="fade">
      <div
        class="modal-backdrop fixed inset-0 z-50 flex items-center justify-center p-4"
        @click.self="closeOnBackdrop && emit('close')"
      >
        <div
          class="modal-shell flex max-h-[82vh] w-full flex-col"
          :class="sizeClass[size]"
        >
          <div v-if="title || showCloseButton" class="modal-header shrink-0">
            <h3 class="text-sm font-semibold" style="color: var(--c-text);">
              {{ title }}
            </h3>
            <button
              v-if="showCloseButton"
              class="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md hover:bg-[var(--c-surface-hover)]"
              style="color: var(--c-text-secondary);"
              type="button"
              :aria-label="title || 'close'"
              @click="emit('close')"
            >
              <X :size="15" />
            </button>
          </div>
          <div class="modal-body min-h-0 flex-1 overflow-y-auto">
            <slot />
          </div>
          <div v-if="$slots.footer" class="modal-actions shrink-0">
            <slot name="footer" />
          </div>
        </div>
      </div>
    </Transition>
  </Teleport>
</template>
