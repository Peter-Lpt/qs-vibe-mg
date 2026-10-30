<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { open } from "@tauri-apps/plugin-dialog";
import { useEscapeKey } from "../../composables/useEscapeKey";
import { normalizeProjectPath } from "../../composables/useSkillProjectStatus";
import { useToast } from "../../composables/useToast";
import { useSkillsStore } from "../../stores/skills";
import { useAgentsStore } from "../../stores/agents";
import { useAppStore } from "../../stores/app";
import { useProjectsStore } from "../../stores/projects";
import type { SyncTarget } from "../../types";

const { t } = useI18n();
const skillsStore = useSkillsStore();
const agentsStore = useAgentsStore();
const appStore = useAppStore();
const projectsStore = useProjectsStore();
const toast = useToast();

const emit = defineEmits<{
  close: [];
}>();

const props = defineProps<{
  /** 非空 = 绑定入口：给库内这条既有技能补标来源（后端 overwrite + expected_skill_id） */
  bindSkillId?: string;
}>();

useEscapeKey(() => {
  // M4：安装/链接进行中不允许 Esc 静默关闭丢失反馈
  if (!busy.value) emit("close");
});

const sourceMode = ref<"folder" | "git" | "command">("folder");
const sourceValue = ref("");
const referenceInstall = ref(false);
/** 库内已有同名条目：快照旧内容后原地替换并写入新溯源（补标来源的唯一可行路径） */
const overwriteExisting = ref(Boolean(props.bindSkillId));
const installing = ref(false);
const installError = ref<string | null>(null);

// ── v0.4 M3 §7.2/§7.6：安装位置（技能库 vs 项目副本）─────────────────────────
// library = 装中心库（现状默认，行为零回归）；project = 直装到项目
// （后端恒为复制、同名已存在报错；与「自动链接 agent」「reference」互斥，§5.1 动作7）。
type InstallLocation = "library" | "project";

const isBind = computed(() => Boolean(props.bindSkillId));

/** 项目上下文（scopeRoot 非空）预选「项目副本」= 当前项目；全局上下文默认库。绑定入口锁定库 */
const installLocation = ref<InstallLocation>(
  !props.bindSkillId && appStore.scopeRoot ? "project" : "library"
);
// scope 的 root 与 targets 的 root 同为配置原样字符串，直接作为预选值
const projectRoot = ref<string>(appStore.scopeRoot ?? "");
const projectSubdir = ref<string>("");
/** 用户手动选过 subdir 后不再被智能预选覆盖（并触发 §7.6 记忆） */
const subdirTouched = ref(false);

const isProjectInstall = computed(() => installLocation.value === "project");

/** 根候选：projectsStore 按 root 分组顺序（= 配置 project_roots 顺序） */
const projectRoots = computed(() => projectsStore.listTargets.map((g) => g.root));

/** targets 尚未到达时保留 scope 预选值的可显示性（select 不空白） */
const rootOptions = computed(() => {
  if (projectRoot.value && !projectRoots.value.includes(projectRoot.value)) {
    return [projectRoot.value, ...projectRoots.value];
  }
  return projectRoots.value;
});

/** 当前 root 的候选子目录（后端按「启用的 agent」派生 + 通用 skills；include_missing=true 时含不存在的，标注「将创建」） */
const subdirOptions = computed(() =>
  projectRoot.value ? projectsStore.targetsForRoot(projectRoot.value) : []
);

/** root 比较键：对齐后端 normalize_root_str（trim + 反斜杠转正斜杠）+ 大小写不敏感 */
function rootKey(p: string): string {
  return normalizeProjectPath(p).trim().replace(/\/+$/, "").toLocaleLowerCase();
}

function rootDisplayName(root: string): string {
  const parts = root.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] || root;
}

function ensureTargets() {
  if (projectsStore.targets.length === 0 && !projectsStore.loading) {
    // include_missing=true：列全派生候选子目录（exists=false 的标注将创建）
    void projectsStore.fetchTargets(true);
  }
}

/** root 变更：清 subdir 并重走智能预选 */
function chooseRoot(root: string) {
  if (root === projectRoot.value) return;
  projectRoot.value = root;
  projectSubdir.value = "";
  subdirTouched.value = false;
  applySubdirPreselect();
}

const rootModel = computed({
  get: () => projectRoot.value,
  set: (r: string) => chooseRoot(r),
});

/** folder 模式对最终技能名的最佳推断：源目录 basename（frontmatter name 拿不到时仅此） */
function inferredFolderName(): string {
  const norm = sourceValue.value.trim().replace(/\\/g, "/").replace(/\/+$/, "");
  const i = norm.lastIndexOf("/");
  return i >= 0 ? norm.slice(i + 1) : norm;
}

/** 同名技能已部署在该 root 的哪个 subdir（project_deployments 结构化字段：root 归一比较，不再拆字符串） */
function findDeployedSubdirFor(name: string): string | null {
  const skill = skillsStore.skills.find((s) => s.id === name);
  const deps = skill?.project_deployments ?? [];
  const key = rootKey(projectRoot.value);
  for (const dep of deps) {
    if (rootKey(dep.root) === key && dep.subdir) return dep.subdir;
  }
  return null;
}

/** 子目录智能预选（三级）：① 同名技能已在该 root 某 subdir → ② 唯一已存在技能 subdir → ③ 记忆默认 */
function applySubdirPreselect() {
  const opts = subdirOptions.value;
  if (opts.length === 0 || projectSubdir.value || subdirTouched.value) return;
  const valid = new Set(opts.map((o) => o.subdir));
  // ① 仅在「能知道最终 name」时用：folder 模式取源目录 basename；git/command 未知 → 跳过
  if (sourceMode.value === "folder" && sourceValue.value.trim()) {
    const dep = findDeployedSubdirFor(inferredFolderName());
    if (dep && valid.has(dep)) {
      projectSubdir.value = dep;
      return;
    }
  }
  // ② 该 root 唯一已存在且有技能的子目录
  const existing = opts.filter((o) => o.exists && o.skill_count > 0);
  if (existing.length === 1) {
    projectSubdir.value = existing[0].subdir;
    return;
  }
  // ③ config.project_subdir_defaults[root]（后端落 key 前做 trim + 斜杠归一，双 key 兜底）
  const defaults = appStore.config?.project_subdir_defaults;
  if (defaults) {
    const raw =
      defaults[projectRoot.value] ??
      defaults[projectRoot.value.trim().replace(/\\/g, "/")];
    if (raw && valid.has(raw)) {
      projectSubdir.value = raw;
      return;
    }
  }
  // 三级都无 → 留空，强制用户显式选择
}

function onSubdirChange(ev: Event) {
  const value = (ev.target as HTMLSelectElement).value;
  projectSubdir.value = value;
  subdirTouched.value = true;
  // §7.6：手动选定后记忆为该项目根默认子目录（失败不阻塞安装，仅记日志）
  if (value && projectRoot.value) {
    void projectsStore.setSubdirDefault(projectRoot.value, value).catch((e: unknown) => {
      console.error("remember subdir default failed:", e);
    });
  }
}

// 位置切换 / targets 数据到达：确保取数 → 校正 root（scope 优先）→ 需要时补 subdir 预选
watch(
  [installLocation, () => projectsStore.targets],
  ([loc]) => {
    if (loc !== "project") return;
    ensureTargets();
    const roots = projectRoots.value;
    if (roots.length === 0) return; // 无项目根：展示提示，提交时校验兜底
    const currentOk = roots.some((r) => rootKey(r) === rootKey(projectRoot.value));
    if (!currentOk) {
      const scope = appStore.scopeRoot;
      const hit = scope ? roots.find((r) => rootKey(r) === rootKey(scope)) : null;
      chooseRoot(hit ?? roots[0]);
    }
    if (!projectSubdir.value && !subdirTouched.value) applySubdirPreselect();
  },
  { immediate: true }
);

// folder 模式下用户稍后填入/选择路径时，① 号预选可随之精化
watch([sourceMode, sourceValue], () => {
  if (
    installLocation.value === "project" &&
    !projectSubdir.value &&
    !subdirTouched.value
  ) {
    applySubdirPreselect();
  }
});

const locationOptions = computed(() => [
  { key: "library" as const, label: t("skills.install_location_library") },
  { key: "project" as const, label: t("skills.install_location_project") },
]);

// 安装目标：勾选的 agent 在安装成功后自动链接
const targetAgents = computed(() =>
  agentsStore.agents.filter((a) => a.detected && a.enabled)
);
const selectedTargets = ref<Set<string>>(new Set());
const linking = ref(false);
// 部分链接失败时的「仅重试链接」状态：技能已装好，只差几个 agent 的链接。
// 不提供这个出口的话，用户只能关掉弹窗再重装 —— 会撞「已存在」死路。
const retryingLinks = ref(false);
const pendingLinks = ref<{ skillId: string; agents: { id: string; name: string }[] } | null>(null);
const busy = computed(() => installing.value || linking.value || retryingLinks.value);
const allTargetsSelected = computed(
  () => targetAgents.value.length > 0 && selectedTargets.value.size === targetAgents.value.length
);

function toggleTarget(agentId: string) {
  const next = new Set(selectedTargets.value);
  if (next.has(agentId)) next.delete(agentId);
  else next.add(agentId);
  selectedTargets.value = next;
}

function toggleAllTargets() {
  selectedTargets.value =
    allTargetsSelected.value
      ? new Set()
      : new Set(targetAgents.value.map((a) => a.id));
}

const modeOptions = computed(() => [
  { key: "folder", label: t("skills.install_mode_folder") },
  { key: "git", label: t("skills.install_mode_git") },
  { key: "command", label: t("skills.install_mode_command") },
]);

const currentPlaceholder = computed(() => {
  if (sourceMode.value === "git") return t("skills.install_git_placeholder");
  if (sourceMode.value === "command") return t("skills.install_command_placeholder");
  return t("skills.source_path_placeholder");
});

const currentHint = computed(() => {
  if (sourceMode.value === "git") return t("skills.install_git_hint");
  if (sourceMode.value === "command") return t("skills.install_command_hint");
  return t("skills.install_hint");
});

async function pickFolder() {
  try {
    const selected = await open({
      directory: true,
      multiple: false,
      title: t("skills.select_folder"),
    });
    if (selected) {
      sourceValue.value = selected;
    }
  } catch (e: unknown) {
    console.error("Failed to open folder picker:", e);
  }
}

async function handleInstall() {
  if (busy.value) return; // 防重复触发
  const value = sourceValue.value.trim();
  if (!value) {
    installError.value = t("skills.source_path_required");
    return;
  }
  // M12：git 模式做格式预检，避免明显非法的 URL 走完整安装流程才报错
  if (sourceMode.value === "git") {
    const ok = /^https:\/\//.test(value) || /^http:\/\//.test(value) || /^ssh:\/\//.test(value) || /^git@/.test(value);
    if (!ok) {
      installError.value = t("skills.install_git_invalid");
      return;
    }
  }

  // v0.4 M3：项目直装目标（null=装库，与现状完全一致）
  let target: SyncTarget | null = null;
  if (isProjectInstall.value) {
    if (!projectRoot.value || projectRoots.value.length === 0) {
      installError.value = t("skills.install_root_required");
      return;
    }
    if (!projectSubdir.value) {
      installError.value = t("skills.install_subdir_required");
      return;
    }
    target = { kind: "project", root: projectRoot.value, subdir: projectSubdir.value };
  }

  installing.value = true;
  installError.value = null;

  try {
    const skill = await skillsStore.installSkillFromSource(
      sourceMode.value,
      value,
      // 项目安装后端恒为复制（不写 reference）；传 false 明示，UI 已隐藏开关
      isProjectInstall.value ? false : referenceInstall.value,
      target,
      // 绑定入口恒覆盖（expectedSkillId 后端防错：源解析出的名字不一致就中止）
      isProjectInstall.value ? false : overwriteExisting.value,
      props.bindSkillId ?? null
    );

    if (isBind.value) {
      // 补标完成：先重拉列表（安装回执不带 linked_agents / 项目部署项），
      // 再立刻跑一次检测（绕过 TTL 缓存），徽章从「未知」切到真实来源口径
      await skillsStore.refreshSkills();
      await skillsStore.checkSkillUpdate(skill.id, true).catch((e: unknown) => {
        console.error("update check after bind failed:", e);
      });
      toast.show(t("skills.install_bind_success", { name: skill.name || skill.id }), "success");
      emit("close");
      return;
    }

    if (isProjectInstall.value) {
      // 直装项目：不产库技能、不链接 agent；刷新列表后 toast 成功并关闭
      await skillsStore.refreshSkills();
      void projectsStore.fetchTargets(true); // skill_count 已变化
      toast.show(
        t("skills.install_project_success", {
          name: skill.name || skill.id,
          target: `${rootDisplayName(projectRoot.value)} · ${projectSubdir.value}`,
        }),
        "success"
      );
      emit("close");
      return;
    }

    const targets = [...selectedTargets.value];
    if (targets.length > 0) {
      linking.value = true;
      const failed: { id: string; name: string }[] = [];
      for (const agentId of targets) {
        try {
          await skillsStore.createLink(skill.id, agentId, true);
        } catch {
          failed.push({
            id: agentId,
            name: agentsStore.agents.find((a) => a.id === agentId)?.name || agentId,
          });
        }
      }
      await skillsStore.refreshSkills();
      await agentsStore.fetchAgents();
      if (failed.length > 0) {
        // M12：分隔符不再硬编码中文标点
        pendingLinks.value = { skillId: skill.id, agents: failed };
        installError.value = `${t("skills.install_link_failed", { count: failed.length })}: ${failed
          .map((a) => a.name)
          .join(", ")}`;
        return; // 部分失败时留在弹窗展示，可关闭或「仅重试链接」
      }
    }
    emit("close");
  } catch (e: unknown) {
    // 项目直装的「同名已存在」等后端错误为中文串，直接展示
    installError.value = String(e);
  } finally {
    installing.value = false;
    linking.value = false;
  }
}

/** 只重试失败的 agent 链接：技能已在库内，重跑安装会撞「已存在」，所以必须独立出口 */
async function retryFailedLinks() {
  const pending = pendingLinks.value;
  if (!pending || retryingLinks.value) return;
  retryingLinks.value = true;
  const stillFailed: { id: string; name: string }[] = [];
  try {
    for (const agent of pending.agents) {
      try {
        await skillsStore.createLink(pending.skillId, agent.id, true);
      } catch {
        stillFailed.push(agent);
      }
    }
    await skillsStore.refreshSkills();
    await agentsStore.fetchAgents();
    if (stillFailed.length === 0) {
      pendingLinks.value = null;
      installError.value = null;
      toast.show(t("skills.retry_links_success"), "success");
      emit("close");
    } else {
      pendingLinks.value = { skillId: pending.skillId, agents: stillFailed };
      installError.value = `${t("skills.install_link_failed", { count: stillFailed.length })}: ${stillFailed
        .map((a) => a.name)
        .join(", ")}`;
    }
  } finally {
    retryingLinks.value = false;
  }
}

const submitLabel = computed(() => {
  if (linking.value) return t("skills.install_linking");
  if (isBind.value && installing.value) return t("skills.bind_source_binding");
  if (!installing.value) return isBind.value ? t("skills.bind_source_submit") : t("skills.install");
  return sourceMode.value === "command"
    ? t("skills.install_command_running")
    : t("app.loading");
});
</script>

<template>
  <Teleport to="body">
    <div
      class="modal-backdrop fixed inset-0 z-50 flex items-center justify-center p-4"
      role="dialog"
      aria-modal="true"
      :aria-label="isBind ? t('skills.bind_source_title') : t('skills.install')"
      @click.self="!busy && emit('close')"
    >
      <div
        class="modal-shell w-full max-w-[560px]"
      >
        <div class="modal-header">
          <h3 class="text-[15px] font-semibold" style="color: var(--c-text);">{{ isBind ? t("skills.bind_source_title") : t("skills.install") }}</h3>
        </div>

        <div class="modal-body">
          <div class="install-mode-tabs">
            <button
              v-for="option in modeOptions"
              :key="option.key"
              type="button"
              class="install-mode-tab"
              :class="sourceMode === option.key ? 'font-medium' : ''"
              :disabled="busy"
              :style="{
                background: sourceMode === option.key ? 'var(--c-primary)' : 'var(--c-surface)',
                borderColor: 'var(--c-border)',
                color: sourceMode === option.key ? 'white' : 'var(--c-text)',
                opacity: busy ? 0.6 : 1,
                cursor: busy ? 'not-allowed' : 'pointer',
              }"
              @click="sourceMode = option.key as 'folder' | 'git' | 'command'"
            >
              {{ option.label }}
            </button>
          </div>

          <!-- v0.4 M3 §7.2：安装位置（模式选择之后、来源输入之前）；绑定入口锁定中心库，不展示 -->
          <div v-if="!isBind" class="install-location-section">
            <label class="install-field-label">{{ t("skills.install_location_label") }}</label>
            <div class="grid grid-cols-2 gap-2">
              <label
                v-for="option in locationOptions"
                :key="option.key"
                class="flex min-w-0 items-center gap-2 border px-2.5 py-2 text-xs"
                style="border-radius: var(--radius-sm);"
                :style="{
                  borderColor: 'var(--c-border)',
                  background: installLocation === option.key ? 'var(--c-primary-light)' : 'var(--c-surface)',
                  color: 'var(--c-text)',
                  cursor: busy ? 'not-allowed' : 'pointer',
                  opacity: busy ? 0.6 : 1,
                }"
              >
                <input
                  v-model="installLocation"
                  type="radio"
                  name="install-location"
                  :value="option.key"
                  :disabled="busy"
                  class="h-3.5 w-3.5 shrink-0 cursor-pointer rounded"
                  style="accent-color: var(--c-primary);"
                />
                <span class="truncate">{{ option.label }}</span>
              </label>
            </div>

            <template v-if="isProjectInstall">
              <p v-if="projectRoots.length === 0 && !projectsStore.loading" class="install-field-hint">
                {{ t("projects.noTargets") }}
              </p>
              <template v-else>
                <label class="install-field-label" style="margin-top: 12px;">
                  {{ t("skills.install_project_root_label") }}
                </label>
                <select
                  v-model="rootModel"
                  :disabled="busy"
                  class="install-source-input"
                  style="background: var(--c-bg); border-color: var(--c-border); color: var(--c-text);"
                >
                  <option v-for="r in rootOptions" :key="r" :value="r" :title="r">
                    {{ rootDisplayName(r) }}
                  </option>
                </select>
                <label class="install-field-label" style="margin-top: 12px;">
                  {{ t("projects.subdirLabel") }}
                </label>
                <select
                  :value="projectSubdir"
                  :disabled="busy"
                  class="install-source-input"
                  style="background: var(--c-bg); border-color: var(--c-border); color: var(--c-text);"
                  @change="onSubdirChange"
                >
                  <option value="" disabled>{{ t("skills.install_subdir_placeholder") }}</option>
                  <option v-for="opt in subdirOptions" :key="opt.subdir" :value="opt.subdir" :title="opt.path">
                    {{ opt.subdir }}{{ opt.exists ? "" : ` · ${t("skills.install_subdir_will_create")}` }}
                  </option>
                </select>
              </template>
              <!-- §7.2：复制式落点提示（git 友好；与自动链接互斥的说明） -->
              <p class="install-field-hint">{{ t("skills.install_project_hint") }}</p>
            </template>
          </div>

          <label class="install-field-label">
            {{ t("skills.install_source_label") }}
          </label>
          <div class="install-source-row">
            <input
              v-model="sourceValue"
              :placeholder="currentPlaceholder"
              :disabled="busy"
              class="install-source-input"
              style="background: var(--c-bg); border-color: var(--c-border); color: var(--c-text);"
              @keyup.enter="handleInstall"
            />
            <button
              v-if="sourceMode === 'folder'"
              class="install-browse-button"
              :disabled="busy"
              @click="pickFolder"
            >
              {{ t("skills.select_folder") }}
            </button>
          </div>
          <p class="install-field-hint">
            {{ currentHint }}
          </p>
          <!-- 绑定入口的口径说明：npx 命令的真实上游是 git 仓库，不是 npm 上的 CLI 包 -->
          <p v-if="isBind" class="install-field-hint" style="color: var(--c-primary);">
            {{
              sourceMode === "command"
                ? t("skills.bind_command_hint")
                : t("skills.bind_hint", { skill: bindSkillId })
            }}
          </p>
          <!-- 补标/重装入口：库内同名条目允许覆盖（项目直装走分发语义，不展示） -->
          <template v-if="!isProjectInstall">
            <label class="install-reference-option">
              <input
                v-model="overwriteExisting"
                type="checkbox"
                :disabled="busy || isBind"
                class="h-3.5 w-3.5 cursor-pointer rounded"
                style="accent-color: var(--c-primary);"
              />
              <span>{{ t("skills.install_overwrite") }}</span>
            </label>
            <p class="install-reference-hint">
              {{ t("skills.install_overwrite_hint") }}
            </p>
          </template>
          <!-- 项目直装恒为复制：reference 开关隐藏（§5.1 动作7 互斥），选回库恢复原样 -->
          <template v-if="!isProjectInstall">
            <label class="install-reference-option">
              <input
                v-model="referenceInstall"
                type="checkbox"
                :disabled="busy"
                class="h-3.5 w-3.5 cursor-pointer rounded"
                style="accent-color: var(--c-primary);"
              />
              <span>{{ t("skills.install_reference") }}</span>
            </label>
            <p class="install-reference-hint">
              {{ t("skills.install_reference_hint") }}
            </p>
          </template>

          <div v-if="targetAgents.length > 0 && !isProjectInstall" class="install-target-section">
            <div class="install-target-header">
              <label class="install-field-label install-target-label">
                {{ t("skills.install_target_label") }}
              </label>
              <label class="install-target-toggle">
                <input
                  type="checkbox"
                  :checked="allTargetsSelected"
                  :disabled="busy"
                  class="h-3.5 w-3.5 cursor-pointer rounded"
                  style="accent-color: var(--c-primary);"
                  @change="toggleAllTargets"
                />
                <span>{{ t("skills.install_target_all") }}</span>
              </label>
            </div>
            <div class="install-target-list">
              <label
                v-for="agent in targetAgents"
                :key="agent.id"
                class="install-target-item"
              >
                <input
                  type="checkbox"
                  :checked="selectedTargets.has(agent.id)"
                  :disabled="busy"
                  class="h-3.5 w-3.5 cursor-pointer rounded shrink-0"
                  style="accent-color: var(--c-primary);"
                  @change="toggleTarget(agent.id)"
                />
                <span class="truncate">{{ agent.name }}</span>
              </label>
            </div>
            <p class="install-field-hint">
              {{ t("skills.install_target_hint") }}
            </p>
          </div>

          <div v-if="installError" class="install-error" role="alert">
            {{ installError }}
            <button
              v-if="pendingLinks"
              type="button"
              class="mt-2 inline-flex items-center gap-1 rounded px-2 py-1 text-xs"
              style="background: var(--c-primary); color: white;"
              :disabled="retryingLinks"
              @click="retryFailedLinks"
            >
              <RefreshCw :size="12" :class="{ 'animate-spin': retryingLinks }" />
              {{ t("skills.retry_links_only") }}
            </button>
          </div>
        </div>
        <div class="modal-actions install-actions">
          <button
            class="install-cancel-button"
            style="border-color: var(--c-border); color: var(--c-text);"
            @click="emit('close')"
            :disabled="busy"
          >
            {{ t("settings.cancel") }}
          </button>
          <button
            class="install-submit-button"
            style="background: var(--c-primary); color: white;"
            @click="handleInstall"
            :disabled="busy"
          >
            {{ submitLabel }}
          </button>
        </div>
      </div>
    </div>
  </Teleport>
</template>

<style scoped>
/* style.css 不在本文件所有权内，新区块样式就地声明（沿用 CSS 变量主题） */
.install-location-section {
  margin-bottom: 18px;
}
</style>
