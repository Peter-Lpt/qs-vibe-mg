<script setup lang="ts">
import { CheckCircle, Info, TriangleAlert, XCircle } from "@lucide/vue";
import { useToast } from "../../composables/useToast";
import type { Toast } from "../../composables/useToast";

const { toasts, dismiss } = useToast();

const toastIcons: Record<Toast["type"], typeof CheckCircle> = {
  success: CheckCircle,
  error: XCircle,
  warning: TriangleAlert,
  info: Info,
};

const toastAccents: Record<Toast["type"], string> = {
  success: "var(--c-success)",
  error: "var(--c-danger)",
  warning: "var(--c-warning)",
  info: "var(--c-primary)",
};

const toastTracks: Record<Toast["type"], string> = {
  success: "var(--c-success-light)",
  error: "var(--c-danger-light)",
  warning: "var(--c-warning-light)",
  info: "var(--c-primary-light)",
};
</script>

<template>
  <Teleport to="body">
    <!-- L8：aria-live 保证读屏可达；error 停留更久（useToast 已区分 duration） -->
    <div
      class="fixed top-4 right-4 z-[100] flex flex-col gap-2 pointer-events-none"
      style="max-width: 360px;"
      aria-live="polite"
      aria-atomic="false"
    >
      <TransitionGroup
        enter-active-class="transition duration-200 ease-out"
        leave-active-class="transition duration-150 ease-in"
        enter-from-class="opacity-0 translate-x-10"
        enter-to-class="opacity-100 translate-x-0"
        leave-from-class="opacity-100 translate-x-0"
        leave-to-class="opacity-0 translate-x-10"
      >
        <div
          v-for="toast in toasts"
          :key="toast.id"
          class="toast-card pointer-events-auto cursor-pointer"
          :title="toast.message"
          :style="{
            '--toast-accent': toastAccents[toast.type],
            '--toast-track': toastTracks[toast.type],
          }"
          @click="dismiss(toast.id)"
        >
          <component
            :is="toastIcons[toast.type]"
            :size="14"
            class="toast-icon shrink-0"
            aria-hidden="true"
          />
          <p class="toast-message">{{ toast.message }}</p>
          <span class="toast-progress-track" aria-hidden="true">
            <span
              class="toast-progress-bar"
              :style="{ animationDuration: `${toast.duration}ms` }"
            />
          </span>
        </div>
      </TransitionGroup>
    </div>
  </Teleport>
</template>

<style scoped>
.toast-card {
  position: relative;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 10px 12px 13px 10px;
  background: var(--c-surface);
  border-radius: 10px;
  border-left: 3px solid var(--toast-accent);
  box-shadow: var(--shadow-pop);
  overflow: hidden;
}

.toast-icon {
  color: var(--toast-accent);
  flex-shrink: 0;
}

.toast-message {
  margin: 0;
  font-size: 12px;
  line-height: 1.45;
  color: var(--c-text);
  word-break: break-word;
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}

.toast-progress-track {
  position: absolute;
  left: 3px;
  right: 0;
  bottom: 0;
  height: 2px;
  background: var(--toast-track);
}

.toast-progress-bar {
  display: block;
  width: 100%;
  height: 100%;
  background: var(--toast-accent);
  transform-origin: left center;
  animation-name: toast-progress;
  animation-timing-function: linear;
  animation-fill-mode: forwards;
}

@keyframes toast-progress {
  from {
    transform: scaleX(1);
  }
  to {
    transform: scaleX(0);
  }
}
</style>
