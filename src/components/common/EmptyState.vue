<script setup lang="ts">
defineProps<{
  icon?: string; // lucide 全局组件名
  title: string;
  description?: string;
  actionLabel?: string;
}>();

defineEmits<{
  action: [];
}>();
</script>

<template>
  <div class="flex flex-col items-center py-16">
    <div v-if="icon" class="empty-icon-halo mb-4">
      <component :is="icon" :size="30" class="empty-icon-glyph" />
    </div>
    <p class="text-sm font-medium mb-1" style="color: var(--c-text);">
      {{ title }}
    </p>
    <p v-if="description" class="text-xs mb-5 text-center max-w-xs" style="color: var(--c-text-secondary);">
      {{ description }}
    </p>
    <button
      v-if="actionLabel"
      class="pressable text-xs px-4 py-2 rounded-md cursor-pointer font-medium btn-primary"
      @click="$emit('action')"
    >
      {{ actionLabel }}
    </button>
  </div>
</template>

<style scoped>
/* 空态图标：柔光圆底 + 内环，替代此前孤零零的一个图标 */
.empty-icon-halo {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 60px;
  height: 60px;
  border-radius: 50%;
  background: radial-gradient(
    circle at 50% 30%,
    color-mix(in srgb, var(--c-primary) 14%, var(--c-surface)) 0%,
    color-mix(in srgb, var(--c-primary) 5%, var(--c-surface)) 70%
  );
  box-shadow:
    0 0 0 1px color-mix(in srgb, var(--c-primary) 12%, transparent),
    0 0 0 8px color-mix(in srgb, var(--c-primary) 4%, transparent);
  animation: rise-in var(--dur-slow) var(--ease-out) both;
}

.empty-icon-glyph {
  color: color-mix(in srgb, var(--c-primary) 78%, var(--c-text-secondary));
}
</style>