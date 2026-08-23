import { onMounted, onUnmounted } from "vue";

// M4：Esc 处理栈——此前每个弹层各自挂 document 级 keydown，
// 同一次 Esc 会把「展开行 + 弹窗 + 浮层」同时关掉。改为后开先关：
// 只有栈顶（最近注册）的处理器响应，其余等待下一次 Esc。
type EscapeHandler = () => void;

const stack: EscapeHandler[] = [];

function handleKeydown(e: KeyboardEvent) {
  if (e.key !== "Escape" || stack.length === 0) return;
  const top = stack[stack.length - 1];
  top();
}

export function useEscapeKey(handler: EscapeHandler) {
  onMounted(() => {
    stack.push(handler);
    if (stack.length === 1) {
      document.addEventListener("keydown", handleKeydown);
    }
  });
  onUnmounted(() => {
    const idx = stack.indexOf(handler);
    if (idx >= 0) stack.splice(idx, 1);
    if (stack.length === 0) {
      document.removeEventListener("keydown", handleKeydown);
    }
  });
}
