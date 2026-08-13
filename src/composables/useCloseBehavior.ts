import { ref } from "vue";

export type CloseBehavior = "ask" | "minimize_to_tray" | "close";

export const CLOSE_BEHAVIORS: { value: CloseBehavior; labelKey: string }[] = [
  { value: "ask", labelKey: "settings.close_behavior_ask" },
  { value: "minimize_to_tray", labelKey: "settings.close_behavior_minimize" },
  { value: "close", labelKey: "settings.close_behavior_close" },
];

const STORAGE_KEY = "vibe-close-behavior";

const stored = localStorage.getItem(STORAGE_KEY);
const closeBehavior = ref<CloseBehavior>(
  stored === "minimize_to_tray" || stored === "close" ? stored : "ask"
);

export function setCloseBehavior(value: CloseBehavior) {
  closeBehavior.value = value;
  localStorage.setItem(STORAGE_KEY, value);
}

export function useCloseBehavior() {
  return { closeBehavior, setCloseBehavior };
}
