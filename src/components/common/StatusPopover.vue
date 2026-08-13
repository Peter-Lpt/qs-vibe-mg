<script setup lang="ts">
// 通用锚定浮层：定位到触发元素旁，自动做视口翻转与边界钳制。
// 用法：<StatusPopover v-model="open" :trigger="triggerEl"> ... </StatusPopover>
// 触发元素内部/浮层内部的 pointerdown 不会关闭；点击外部、Esc、滚动/缩放均关闭。
import { onMounted, onUnmounted, ref, watch } from "vue";

const props = withDefaults(
  defineProps<{
    modelValue: boolean;
    trigger: HTMLElement | null;
    width?: number;
    gap?: number;
    estimatedHeight?: number;
  }>(),
  { width: 288, gap: 8, estimatedHeight: 220 }
);

const emit = defineEmits<{
  (e: "update:modelValue", value: boolean): void;
}>();

const popoverEl = ref<HTMLElement | null>(null);
const style = ref<Record<string, string>>({});

function updatePosition() {
  const t = props.trigger;
  if (!t) return;
  const rect = t.getBoundingClientRect();
  const margin = 12;
  const left = Math.min(
    window.innerWidth - props.width - margin,
    Math.max(margin, rect.right - props.width)
  );
  const top =
    rect.bottom + props.gap + props.estimatedHeight > window.innerHeight - margin
      ? Math.max(margin, rect.top - props.estimatedHeight - props.gap)
      : rect.bottom + props.gap;
  style.value = {
    left: `${left}px`,
    top: `${top}px`,
    width: `${props.width}px`,
  };
}

watch(
  () => props.modelValue,
  (open) => {
    if (open) updatePosition();
  }
);

function handleViewportChange() {
  if (props.modelValue) updatePosition();
}

function handlePointerDown(event: PointerEvent) {
  if (!props.modelValue) return;
  const target = event.target instanceof Node ? event.target : null;
  if (!target) return;
  if (props.trigger?.contains(target)) return;
  if (popoverEl.value?.contains(target)) return;
  emit("update:modelValue", false);
}

function handleKeydown(event: KeyboardEvent) {
  if (event.key === "Escape" && props.modelValue) {
    emit("update:modelValue", false);
  }
}

onMounted(() => {
  window.addEventListener("resize", handleViewportChange);
  window.addEventListener("scroll", handleViewportChange, true);
  document.addEventListener("pointerdown", handlePointerDown);
  document.addEventListener("keydown", handleKeydown);
});

onUnmounted(() => {
  window.removeEventListener("resize", handleViewportChange);
  window.removeEventListener("scroll", handleViewportChange, true);
  document.removeEventListener("pointerdown", handlePointerDown);
  document.removeEventListener("keydown", handleKeydown);
});
</script>

<template>
  <Teleport to="body">
    <Transition name="pop">
      <div
        v-if="modelValue"
        ref="popoverEl"
        class="fixed z-[1000] rounded-lg border p-3"
        :style="{
          ...style,
          background: 'var(--c-surface-raised)',
          borderColor: 'var(--c-border)',
          boxShadow: 'var(--shadow-pop)',
        }"
      >
        <slot />
      </div>
    </Transition>
  </Teleport>
</template>

<style scoped>
.pop-enter-active,
.pop-leave-active {
  transition: opacity var(--dur-fast) ease, transform var(--dur-fast) ease;
}

.pop-enter-from,
.pop-leave-to {
  opacity: 0;
  transform: translateY(2px);
}
</style>
