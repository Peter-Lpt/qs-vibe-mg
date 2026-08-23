<script setup lang="ts">
// 通用弹窗：遮罩 + 居中 shell + 可选标题栏/关闭按钮 + body/footer 插槽。
// 用法：<AppDialog title="..." size="md" @close="..."> body </AppDialog>
//      <template #footer> 按钮区 </template>
// Esc 与遮罩点击默认关闭（可通过 closeOnBackdrop 关闭遮罩点击）。
// M5：焦点管理——打开时聚焦 shell、Tab 循环困在弹窗内、role/aria 语义。
import { nextTick, onMounted, onUnmounted, ref } from "vue";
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

const shellRef = ref<HTMLDivElement | null>(null);
const previouslyFocused = ref<HTMLElement | null>(null);

function focusFirst() {
  const shell = shellRef.value;
  if (!shell) return;
  const focusable = shell.querySelectorAll<HTMLElement>(
    'button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])'
  );
  (focusable[0] ?? shell).focus();
}

function trapFocus(e: KeyboardEvent) {
  if (e.key !== "Tab" || !shellRef.value) return;
  const focusable = Array.from(
    shellRef.value.querySelectorAll<HTMLElement>(
      'button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])'
    )
  ).filter((el) => !el.hasAttribute("disabled"));
  if (focusable.length === 0) {
    e.preventDefault();
    return;
  }
  const first = focusable[0];
  const last = focusable[focusable.length - 1];
  if (e.shiftKey && document.activeElement === first) {
    e.preventDefault();
    last.focus();
  } else if (!e.shiftKey && document.activeElement === last) {
    e.preventDefault();
    first.focus();
  }
}

onMounted(async () => {
  previouslyFocused.value = document.activeElement as HTMLElement | null;
  await nextTick();
  focusFirst();
});
onUnmounted(() => {
  // 焦点归还触发元素
  previouslyFocused.value?.focus?.();
});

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
        role="dialog"
        aria-modal="true"
        :aria-label="title"
        @click.self="closeOnBackdrop && emit('close')"
        @keydown="trapFocus"
      >
        <div
          ref="shellRef"
          class="modal-shell flex max-h-[82vh] w-full flex-col outline-none"
          :class="sizeClass[size]"
          tabindex="-1"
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
