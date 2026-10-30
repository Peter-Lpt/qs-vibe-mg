import { defineStore } from "pinia";
import { computed, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { HistoryEntry } from "../types";

export const useHistoryStore = defineStore("history", () => {
  const entries = ref<HistoryEntry[]>([]);
  const loading = ref(false);
  const error = ref<string | null>(null);
  const searchQuery = ref("");
  const actionFilter = ref("");

  // 竞态守卫：undo/redo 后都会 fetchHistory，慢的旧响应可能覆盖新结果
  let historyRequestId = 0;

  async function fetchHistory() {
    const requestId = ++historyRequestId;
    loading.value = true;
    error.value = null;
    try {
      const result = await invoke<HistoryEntry[]>("get_history");
      if (requestId !== historyRequestId) return;
      entries.value = result;
    } catch (e: unknown) {
      if (requestId === historyRequestId) error.value = String(e);
    } finally {
      if (requestId === historyRequestId) loading.value = false;
    }
  }

  // 冗余清理：undo()/redo() 包装与 operationMessage 死状态已删除——
  // 所有调用方（App.vue / HistoryTab.vue）均使用 by_id 版本 + toast 反馈

  async function undoById(id: string) {
    try {
      await invoke("undo_by_id", { id });
      await fetchHistory();
    } catch (e: unknown) {
      throw new Error(String(e));
    }
  }

  async function redoById(id: string) {
    try {
      await invoke("redo_by_id", { id });
      await fetchHistory();
    } catch (e: unknown) {
      throw new Error(String(e));
    }
  }

  async function clearHistory() {
    try {
      await invoke("clear_history");
      await fetchHistory();
    } catch (e: unknown) {
      throw new Error(String(e));
    }
  }

  // F2：改为 computed——手动同步的 updateUndoRedoState 在 entries 变化后
  // 不被调用，导致「管理页操作后进历史页按 Ctrl+Z 无响应」的失效窗口
  const canUndo = computed(() => entries.value.some((e) => !e.undone));
  const canRedo = computed(() => entries.value.some((e) => e.undone));

  /** 最新可撤销条目的ID（堆栈顶）——倒序遍历，避免复制全量数组 */
  const latestUndoableId = computed<string | null>(() => {
    const list = entries.value;
    for (let i = list.length - 1; i >= 0; i--) {
      if (!list[i].undone) return list[i].id;
    }
    return null;
  });

  /** 最新可重做条目的ID（堆栈顶） */
  const latestRedoableId = computed<string | null>(() => {
    const list = entries.value;
    for (let i = list.length - 1; i >= 0; i--) {
      if (list[i].undone) return list[i].id;
    }
    return null;
  });

  /** 按搜索和过滤条件筛选后的条目 */
  const filteredEntries = computed<HistoryEntry[]>(() => {
    let result = entries.value.slice().reverse(); // 最新的在最上面

    if (searchQuery.value) {
      const q = searchQuery.value.toLowerCase();
      result = result.filter((e) => e.skill_id.toLowerCase().includes(q));
    }

    if (actionFilter.value) {
      result = result.filter((e) => e.action === actionFilter.value);
    }

    return result;
  });

  return {
    entries,
    loading,
    error,
    searchQuery,
    actionFilter,
    canUndo,
    canRedo,
    latestUndoableId,
    latestRedoableId,
    filteredEntries,
    fetchHistory,
    undoById,
    redoById,
    clearHistory,
  };
});