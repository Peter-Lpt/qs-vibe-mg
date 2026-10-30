<script setup lang="ts">
defineProps<{
  lines?: number;
}>();
</script>

<template>
  <div
    class="rise-in space-y-3 rounded-lg border p-4"
    style="border-color: var(--c-border); background: var(--c-surface);"
  >
    <div class="skeleton-shimmer h-4 w-2/5 rounded-[var(--radius-sm)]" />
    <div class="skeleton-shimmer h-3 w-4/5 rounded-[var(--radius-sm)]" />
    <div
      v-for="i in (lines ?? 2)"
      :key="i"
      class="skeleton-shimmer h-3 rounded-[var(--radius-sm)]"
      :style="{ width: 90 - i * 10 + '%' }"
    />
  </div>
</template>