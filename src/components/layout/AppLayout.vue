<script setup lang="ts">
import { ref } from "vue";
import { useI18n } from "vue-i18n";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useAppStore } from "../../stores/app";
import { useCloseBehavior } from "../../composables/useCloseBehavior";

const { t } = useI18n();
const appStore = useAppStore();
const appWindow = getCurrentWindow();

// 关闭行为：ask | minimize_to_tray | close（共享单例，见 useCloseBehavior）
const { closeBehavior, setCloseBehavior } = useCloseBehavior();
const showCloseDialog = ref(false);
const rememberChoice = ref(false);

async function minimizeWindow() {
  await appWindow.minimize();
}

async function toggleMaximizeWindow() {
  await appWindow.toggleMaximize();
}

async function hideWindow() {
  await appWindow.hide();
}

async function closeWindow() {
  await appWindow.close();
}

async function handleCloseClick() {
  const behavior = closeBehavior.value;
  if (behavior === "minimize_to_tray") {
    await hideWindow();
  } else if (behavior === "close") {
    await closeWindow();
  } else {
    // "ask" - 显示选择对话框
    showCloseDialog.value = true;
  }
}

async function handleDialogChoice(choice: "minimize_to_tray" | "close") {
  showCloseDialog.value = false;
  if (rememberChoice.value) {
    setCloseBehavior(choice);
  }
  if (choice === "minimize_to_tray") {
    await hideWindow();
  } else {
    await closeWindow();
  }
}

function cancelDialog() {
  showCloseDialog.value = false;
}

async function handleTitlebarMouseDown(event: MouseEvent) {
  if (event.button !== 0) return;
  event.preventDefault();
  if (event.detail === 2) {
    await toggleMaximizeWindow();
    return;
  }
  await appWindow.startDragging();
}
</script>

<template>
  <div class="app-shell-root flex flex-col min-h-0">
    <div class="flex flex-1 min-h-0">
      <slot name="sidebar" />
      <div class="flex min-w-0 flex-1 flex-col">
        <header class="app-shell-header flex items-center gap-2 px-4 shrink-0">
          <div
            class="titlebar-drag-spacer flex-1 self-stretch min-w-4"
            @mousedown="handleTitlebarMouseDown"
          />

          <button
            class="icon-button"
            @click.stop="appStore.setTheme(appStore.resolvedTheme === 'dark' ? 'light' : 'dark')"
            :title="t('settings.theme')"
          >
            <Sun v-if="appStore.resolvedTheme === 'dark'" :size="16" />
            <Moon v-else :size="16" />
          </button>
          <div class="titlebar-divider" />
          <button class="window-button" :title="t('app.window_minimize')" @click.stop="minimizeWindow">
            <Minus :size="14" />
          </button>
          <button class="window-button" :title="t('app.window_maximize')" @click.stop="toggleMaximizeWindow">
            <Square :size="12" />
          </button>
          <button class="window-button window-button-close" :title="t('app.window_close')" @click.stop="handleCloseClick">
            <X :size="15" />
          </button>
        </header>

        <div class="app-shell-content flex-1 min-w-0 min-h-0 overflow-y-auto px-5 py-4" style="background: var(--c-bg);">
          <slot />
        </div>
      </div>
    </div>

    <!-- 关闭行为选择对话框（复用全局 modal 语义，与其它弹窗视觉一致） -->
    <Teleport to="body">
      <Transition name="fade">
        <div
          v-if="showCloseDialog"
          class="modal-backdrop fixed inset-0 z-50 flex items-center justify-center p-4"
          @click.self="cancelDialog"
        >
          <div class="modal-shell w-full max-w-[400px] p-5" style="background: var(--c-surface);">
            <h3 class="text-sm font-semibold mb-3" style="color: var(--c-text-strong);">
              {{ t('app.close_dialog_title') }}
            </h3>
            <p class="text-xs mb-4" style="color: var(--c-text-secondary);">
              {{ t('app.close_dialog_message') }}
            </p>
            <div class="flex flex-col gap-2 mb-4">
              <button
                class="dialog-button primary"
                @click="handleDialogChoice('minimize_to_tray')"
              >
                <Minimize2 :size="14" class="mr-2" />
                {{ t('app.minimize_to_tray') }}
              </button>
              <button
                class="dialog-button secondary"
                @click="handleDialogChoice('close')"
              >
                <X :size="14" class="mr-2" />
                {{ t('app.close_app') }}
              </button>
            </div>
            <label class="flex items-center gap-2 text-xs cursor-pointer" style="color: var(--c-text-secondary);">
              <input v-model="rememberChoice" type="checkbox" class="rounded" />
              {{ t('app.remember_choice') }}
            </label>
          </div>
        </div>
      </Transition>
    </Teleport>
  </div>
</template>

<style scoped>
.dialog-button {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 100%;
  padding: 10px 16px;
  border-radius: 8px;
  font-size: 13px;
  font-weight: 500;
  cursor: pointer;
  transition:
    background-color var(--dur-fast) var(--ease-out),
    box-shadow var(--dur-fast) var(--ease-out),
    transform var(--dur-fast) var(--ease-out);
}

.dialog-button:active {
  transform: scale(0.985);
}

.dialog-button.primary {
  background: var(--c-primary);
  color: #fff;
  box-shadow: 0 1px 2px rgba(15, 23, 42, 0.18);
}

.dialog-button.primary:hover {
  background: var(--c-primary-hover);
}

.dialog-button.secondary {
  background: var(--c-surface-hover);
  color: var(--c-text);
  border: 1px solid var(--c-border);
}

.dialog-button.secondary:hover {
  background: var(--c-border);
}
</style>
