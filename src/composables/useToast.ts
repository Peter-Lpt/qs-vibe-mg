import { ref } from "vue";

export interface Toast {
  id: number;
  type: "success" | "error" | "info" | "warning";
  message: string;
  duration: number;
}

const toasts = ref<Toast[]>([]);
let nextId = 0;

export function useToast() {
  function show(
    message: string,
    type: Toast["type"] = "success",
    duration?: number
  ) {
    const id = nextId++;
    // L8：error 需要更长停留时间供用户阅读（此前所有类型一律 3000ms）
    const effectiveDuration = duration ?? (type === "error" ? 6000 : 3000);
    toasts.value.push({ id, type, message, duration: effectiveDuration });
    setTimeout(() => dismiss(id), effectiveDuration);
  }

  function dismiss(id: number) {
    toasts.value = toasts.value.filter((t) => t.id !== id);
  }

  return { toasts, show, dismiss };
}
