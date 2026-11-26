# AGENTS.md

## What this is

QS-Vibe (qs-vibe-mg) — Tauri 2 桌面应用（Rust 后端 + Vue 3 / TypeScript 前端），用于通过统一技能库 `~/.vibe-skills/` 集中管理多个 AI 编码 agent 的 skills（Claude Code、Hermes、Pi Agent、OpenCode、Codex CLI、MiMo Code、共享 agents 等）。Skills 通过符号链接（symlink）挂接到各 agent 目录，并支持 git / 文件夹 / 命令 / 插件市场等多种安装来源与来源溯源（provenance）。遵循 [Agent Skills](https://agentskills.io) 开放标准。

当前版本：v0.4.0（package.json）。v0.1 功能（安装/删除、预览、批量操作、撤销/重做、i18n、主题、设置、自定义 agent）已完成；v0.4 项目级作用域已落地（copy-first 分发、上下文切换器、插件认领到项目、历史项目目标）。

## Commands

```bash
pnpm install          # 安装依赖
pnpm dev              # 启动 Vite 开发服务器（仅前端）
pnpm build            # vue-tsc 类型检查 + Vite 生产构建（仅前端）
pnpm tauri dev        # 带 Tauri 的运行（首次 Rust 编译 3-5 分钟）
pnpm tauri build      # 生产构建（打包）
pnpm preview          # Vite 预览已构建前端
cargo test            # 运行 Rust 测试（在 src-tauri/ 下）
cargo check          # 仅 Rust 类型检查（在 src-tauri/ 下）
```

**Windows 要求**：执行任何 cargo/tauri 命令前设置 Rust 环境变量：
```
$env:RUSTUP_HOME = "D:\environment\rust\.rustup"
$env:CARGO_HOME = "D:\environment\rust\.cargo"
```
**Windows 符号链接要求**：需开启开发者模式，或以管理员身份运行终端。

## Architecture

整体为「前端通过 Tauri IPC 调用 Rust 后端」的单进程架构。前端不直接访问文件系统；所有磁盘操作都经 `invoke()` 转发到 Rust 命令。后端无数据库，状态保存在用户目录的 JSON 文件（`~/.vibe-skills/.vibe-config.json`、`.vibe-history.json`，每个 skill 的 `.vibe-origin.json` / `.vibe-origin/` 溯源文件）。

---

### 前端（Vue 3 + TypeScript + Vite + Pinia + Tailwind 4 + vue-i18n）

**技术栈**：Vue 3 `<script setup>`、TypeScript、Vite 8、Pinia 3、Tailwind CSS 4（`@tailwindcss/vite`，仅用工具类 + CSS 变量主题，无自定义 CSS 文件）、vue-i18n 9、lucide 图标、marked（SKILL.md 渲染）。

**入口与外壳**
- `src/main.ts`：挂载 `App.vue`，注册 Pinia、i18n、图标。
- `src/App.vue`：应用外壳。两个主 Tab：`manage`（技能工作区）与 `history`（撤销/重做）；`SettingsPage` 以浮层形式弹出。挂载时依次 `appStore.init()` → `fetchAgents()` → `fetchSkills()` → `fetchHistory()`。全局快捷键：Ctrl+1/2 切 Tab；在 history Tab 内 Ctrl+Z 撤销、Ctrl+Shift+Z 重做。

**状态层（Pinia stores，`src/stores/`）—— 所有后端调用都经 store，组件不直接 invoke**
- `projects.ts`：v0.4 项目目标缓存（`list_project_targets`）+ 项目动作封装（分发/并入/摘链/移除/批量/setSubdirDefault）。
- `skills.ts`：技能列表/搜索/仪表盘/问题检测；`installSkillFromSource`/`adoptPluginSkill` 支持 `target`（v0.4，None=现状装库/认领库）；链接管理 `createLink`/`removeLink`/`detachKeepLocalCopy`/`removeAgentSkillCopy`；安装 `installSkill`/`installSkillFromSource`（folder/git/command 三种来源）/更新 `updateSkill`/更新检查 `checkSkillUpdate`/`checkAllSkillUpdates`/删除 `deleteSkill`/预览 `previewSkill`/`previewSkillAtPath`；同步 `syncToVibe`/`relink`/`replaceWithLibrary`/`batchSkillAction`。变更后自动 `refreshSkills()` + `fetchAgents()`。
- `agents.ts`：`listAgents`/`addCustomAgent`/`updateAgent`/`removeCustomAgent`/`getSkillsTree`。
- `history.ts`：`getHistory`/`undo`/`redo`（含 by_id 版本）/`clearHistory`；`updateUndoRedoState()`。
- `app.ts`：当前 Tab、locale、主题、`showSettings`、`init()`。

**组件层（`src/components/`）**
- `layout/`：`AppLayout`（外壳 + 主题 CSS 变量）、`AppSidebar`（左侧导航）。
- `manage/`（核心工作区）：
  - `ProjectWorkspace.vue`：v0.4 项目工作区（项目上下文主界面：列表隔离、六态徽章+状态驱动动作、可从库分发分区、隐式目标批量、子目录解析与记忆）
  - `SkillsView.vue`：主组合视图——顶部统计卡、筛选中心（关键词防抖、排序、按问题/状态/来源/Agent 分面，逻辑在 `manageFilters.ts`）、`IssueRepairPanel`（冲突/断链/重复修复入口）、技能列表 `SkillRow`（可展开为 `SkillDetail`）、底部批量操作条、回到顶部。工具栏快筛：「有更新」（问题类，警示色）与「未标记来源」（**中性快筛** `untrackedOnly`，非 `IssueFilter`——未补标不算问题，只列状态，计数不进「需要关注」；补标入口在 SkillDetail「绑定来源」）。**`InstallDialog` 宿主在 `App.vue`**（三个视图都在 KeepAlive 里，各自挂弹窗会在切视图时悬留遮罩），发起入口统一走 `appStore.openInstallDialog(skillId?)`——传 skillId 即「绑定来源」模式（锁库 + overwrite 锁定 + expectedSkillId）。
  - `SkillDetail.vue`：来源区头部在库条目无溯源（`hasUntrackedLibrarySource`）时展示「绑定来源」按钮；`canUpdateSource`/`checkForUpdate` 依旧只在有 origin 时生效。
  - `PluginSkillsView.vue`：Plugin 技能独立视图（认领/更新/启用状态）。分组为厂商（Claude/Codex）→ **市场**（缓存一级目录）→ 技能，市场内多插件时组头计插件数、行内标插件名。默认隐藏已认领（在库）与已分发到项目的项，仅以提示条点名被隐藏的市场并提供一键展开；搜索关键词时不排除这类项（否则整市场全部已认领＝连市场名一起消失，看起来像没扫到）。
- `history/`：`HistoryTab.vue`（撤销/重做时间线）。
- `settings/`：`SettingsPage.vue`（含内联的自定义 Agent 增删改）。
- `common/`：`ConfirmDialog`、`EmptyState`、`SkeletonCard`、`ToastContainer`。

**组合式函数（`src/composables/`）**：`useToast`（轻提示）、`useSkillActions`、`useSkillAgentStatus`、`useSkillProjectStatus`（v0.4 项目六态纯函数集：`getProjectStatuses`/`actionsFor`/`projectSourceFor`，与 agent 矩阵平行、不混入批量意图）、`skillActionRegistry`（动作注册表）、`useBatchActions`(意图驱动批量)、`useSmartViews`（侧边栏视图注册表）、`useEscapeKey`（Esc 栈式管理：后开先关）。

**i18n / 类型**：`src/i18n.ts` + `src/locales/{zh,en,zh-TW}.json`（所有 UI 文案入 i18n）；`src/types/index.ts` 为共享 TS 接口。

---

### 后端（Rust + Tauri 2，`src-tauri/src/`）

**技术栈**：Tauri 2、serde / serde_yaml（SKILL.md 解析）、sha2（目录哈希）、uuid（历史 ID）、thiserror 风格 `VibeError`、tracing + tracing-appender（日志写入 `%LOCALAPPDATA%/qs-vibe-mg/logs/app.log`，不进仓库）、dirs。

**命令注册（`lib.rs`）**：42 个 `#[tauri::command]`，分 5 个模块（`invoke_handler!` 中注册；历史遗留的冗余命令——`install_skill`、镜像同步四命令、`add_custom_agent`、`undo`/`redo`、`batch_link`/`batch_unlink`、`remove_project_copy` 命令壳、`detect_issues`——已于过度设计清理中删除，只留实际有调用方的实现）。`init_logger()` 用按天滚动的文件日志。

**命令模块（`commands/`）**
- `skills.rs`：
  - `list_skills` —— 递归扫描 `~/.vibe-skills/`（vibe-lib）、所有 agent 技能目录、项目根（`project:` 来源）、插件市场（claude-plugin / codex-plugin 缓存），按文件夹名去重合并为 `Skill`；检测冲突（多来源内容哈希不同）、断链（symlink 目标不存在）、重复（同名不同 SKILL.md 或 plugin+本地并存）；使用哈希缓存避免重复读取。
  - `preview_skill` / `preview_skill_at_path`（路径沙箱：仅允许读取 vibe/agent/项目根内文件）。
  - `check_skill_update` / `check_all_skill_updates` —— 对 git 来源按技能**子树 tree 哈希**比对（`git rev-parse --verify HEAD:<子路径>` vs `origin/<branch>:<子路径>`，见 `git_subtree_prefix`/`git_subtree_rev`；带 30s fetch 超时）。不按仓库级 commit 比对：monorepo 源仓库里别处的提交（wps-docs / aws-i18n-tools…）会把无关技能误报成「有更新」，点更新只是把整仓库拉平。
  - `install_skill_from_source` —— 支持 folder / git / command 三种来源（旧 `install_skill` 已删除）；安装前对来源做 git URL scheme 白名单与 frontmatter `name` 纯名校验；`reference=true` 以 symlink 引用源码，否则复制；写入 `SkillOrigin` 溯源。安装链内部统一走 `InstallOptions{reference,project_target,overwrite,expected_skill_id}` 结构体。
  - **补标来源（v0.4 增量）——同一安装链的 `overwrite` 分支**：库内已存在同名条目且 `overwrite=true` 时，先 `snapshot_pre_update` 快照到 `.trash/pre-update/` 再**原地清空复制**（路径/inode 不变 → 各 agent 链接不悬空），写溯源并记 `HistoryAction::Update`（mode=`bind`，可撤销回绑定前），同时清除 `.vibe-update-checks.json` 里该技能的陈旧结果。护栏：`expected_skill_id` 与来源解析名不一致即中止（防「绑定 A 却新建 B」）；库条目已是链接时拒绝复制式覆盖（等于写进别人的源树），只允许引用装引用的改链（溯源落 sidecar）；来源目录就是库条目自身时拒绝；项目直装不接受 overwrite。git 来源绑定按 `expected_skill_id` 定位仓库内子目录（monorepo 不会绑错技能），`find_skill_by_name` 同时接受目录名匹配。
  - **来源口径修正**：git / folder 安装的 `origin.source_path` 现在落在**真正被安装的技能子目录**（install_root）而不是用户选的仓库根——写根目录会让更新把整个仓库（README/docs/…）复制进库条目（实机曾造成 `diagram-design` 库内 = 仓库根清单），并使子树哈希退化成整仓库比对。skills CLI 命令（`npx skills add <仓库> [--skill x]`）的真实上游是 git 仓库而非 npm 上的 CLI 包，能确定技能名（有 --skill 或绑定入口给了 expected）就改走 git 溯源；真 npm 包来源则在安装/绑定时用 `npm view <pkg>` 播一次 `version` 基线（`build_command_origin` 从不写 version，不播则 `check_npm_package_update` 因 current 为空恒 available=false）。
  - `update_skill` —— git 来源 `git pull --ff-only --no-rebase`（显式 merge 模式：源仓库若配置 `pull.rebase`，git 会丢弃 `--ff-only` 改跑 rebase，而 rebase 要求整仓库干净，monorepo 别处的脏文件会让更新恒失败；冲突时要求 force），未提交检查按 `git status --porcelain -- .` 限定在技能自身子树（monorepo 源仓库别处的脏文件不阻塞更新），命令来源执行 `update_command`；更新前快照到 `.trash/pre-update/` 并记录 `Update` 历史（undo 可回滚更新前内容）。
  - `delete_library_skill` —— 先快照到 `.trash/` 再删除，并清理各 agent 上的链接。
  - `load_update_checks`（读取上次落盘的更新检测结果；异常修复入口 `IssueRepairPanel` 直接按前端过滤工作，旧 `detect_issues` 命令已删除）。
- `project.rs`（v0.4 项目作用域，核心新增）：`list_project_targets`（config.project_roots × **启用 agent 派生的项目子目录** 只读派生，不进配置/agents；派生集＝`enabled && project_subdir=Some` 的 agent 目录 ∪ 通用裸 `skills`，见下）；`sync_library_to_project`（copy-first 分发/更新：mode 默认取 `project_deploy_mode_default`，项目 symlink 禁 junction 回退，漂移需 force、先快照 `.trash/project-deploys/`，幂等显式返回）；`adopt_project_skill_to_library`（并入库默认保留项目文件；link_mode=并入并转链单一历史变体；库位为链接时拒绝 force 覆盖——reference 安装保护）；`detach_project_link`（摘链回独立副本）；`batch_project_link_action`（deploy/import/detach/remove 单技能×多目标，无 force；remove 走内部的 `remove_project_copy_sync`，无独立命令壳）。历史条目以 `target_root`/`target_subdir` 结构化字段承载项目目标（agent_id 保持 agent 专用）。
- `sync.rs`（符号链接管理，核心）：
  - 链接方向 **vibe→agent**：`create_link` / `remove_link` 在 `agent_dir/{skill}` 创建/移除指向 `~/.vibe-skills/{skill}` 的链接；`detach_keep_local_copy` 断开链接但保留本地副本；`remove_agent_skill_copy` 删除 agent 本地副本（进 trash）。
  - 镜像方向 **agent→vibe**（v0.2 遗留，已删除）：`sync_agent_to_vibe` / `sync_category_to_vibe` / `remove_sync` / `remove_sync_skills` 曾在 `~/.vibe-skills/{agent_id}/` 下建镜像 symlink，前端零调用且不进 undo 链，已于过度设计清理中整体删除。
  - **v0.4 LinkTarget 收敛**：`link_skill`/`unlink_skill`/`resolve_target_skill_path`（原 resolve_agent_skill_path）/`sync_to_vibe_impl`/`relink_impl`/`replace_with_library_impl` 的参数从 `&Agent` 收敛为 `&LinkTarget{skills_dir,id,scope}`（`models/sync.rs`）；项目目标经 `utils/target.rs` 沙箱后复用同一实现；`detach_keep_local_copy`/`remove_agent_skill_copy` 保持 agent 专属语义。
  - 单技能整理：`sync_to_vibe`（把 agent 副本并入库并改指库的 symlink，批量路径 force=false 诚实失败）、`relink`、`replace_with_library`；`batch_skill_action`（同一 skill 对多 agent 批量操作，每个 agent 记独立历史；旧 `batch_link`/`batch_unlink` 命令已删除，前端批量全走本命令）。
- `agents.rs`：`list_agents` / `add_custom_agent_with_options` / `update_agent` / `remove_custom_agent`。
- `history.rs`：`get_history` / `undo_by_id` / `redo_by_id` / `clear_history`。
- `config.rs`：`get_config` / `suggest_project_roots` / `update_config` / `set_vibe_skills_path`。

**数据模型（`models/`）**：`skill.rs`（`Skill`（v0.4 增 `project_deployments`）、`SkillSource`）、`agent.rs`（`Agent`）、`history.rs`（`HistoryAction`；v0.4 增 InstallToProject/UpdateProjectCopy/ImportProjectLinked/Unknown + 条目字段 target_root/target_subdir）、`origin.rs`（`SkillOrigin` 溯源记录）、`sync.rs`（`SyncResult`；v0.4 增 `LinkTarget`/`SyncTarget`/`ProjectTarget`/`OpReport`/`ProjectTargetRef`）。

**项目作用域关键语义（v0.4）**：copy-first——分发默认复制副本（git 友好）、漂移按哈希检测（`hash.rs` 忽略 `.git`/`.vibe-origin*` 是幂等地基，注释钉死）；并入库默认保留项目文件；**项目目录内不写任何 vibe 状态文件**（溯源只在库内与历史）；`list_skills` 的 `has_conflict` 口径剔除 project 来源（D7：项目漂移走项目状态面六态：未部署/副本一致/副本已漂移/仅项目存在/已转为链接/链接已失效）；项目 symlink 会被扫描（is_symlink 来源）；前端上下文切换器（全局｜项目）为纯前端层（`app store.scopeContext` + `ProjectWorkspace.vue`）。

**解析（`parsers/`）**：`skill_md.rs` 解析 SKILL.md 的 YAML frontmatter（`name`、`description`，可选 `license`/`compatibility`/`metadata`）。

**工具（`utils/`）**
- `path.rs`：`~` 展开、`vibe_skills_dir()`（测试注入点 env `QS_VIBE_SKILLS_DIR`）；`validate_skill_id`（skill_id 纯名段校验，所有路径拼接命令与 undo 回放必须前置调用）、`validate_git_url`（scheme 白名单 + 拒绝 `ext::` 传输器）、`validate_relative_segment`；项目子目录常量：`GENERIC_PROJECT_SKILL_SUBDIR`（通用裸 `skills`）+ `LEGACY_PROJECT_SKILL_SUBDIRS`（仅沙箱兼容——含 `.github/skills`，不再主动扫描/暴露为分发目标，保证存量历史条目 undo 不破坏）。
- `config.rs`：读写 `.vibe-config.json`；从配置构建 agents；`scan_linked_skills`、`project_skill_roots`、`suggest_project_roots`（带缓存与 `invalidate_agents_cache`）；**项目子目录派生双集合**：`enabled_project_skill_subdirs`（扫描/目标枚举/分发落位用，启用即参与）与 `project_skill_subdir_sandbox`（命令校验与 undo 回放沙箱用 ⊇ 全部 agent 声明 ∪ 通用 ∪ 遗留清单——agent 禁用/删除不破坏历史回放）；`AgentConfig.project_subdir: Option<String>` 声明各 agent 的项目级技能目录（内置映射：claude-code→.claude/skills、codex→.codex/skills、agents-shared→.agents/skills、gemini-cli→.gemini/skills、qwen-code→.qwen/skills、cursor→.cursor/skills；hermes/pi-agent/opencode/mimocode=None 无公开约定；自定义 agent 可直接编辑 .vibe-config.json 声明）。
- `fs.rs`：跨平台 symlink（`create_symlink_with_report`、`remove_symlink`、`is_link`、`read_link_target`、`copy_dir_all`/`copy_skill_dir_all`、`clear_skill_dir_contents`、`detach_link_keep_copy`、`is_path_within` 路径守卫）。
- `hash.rs`：目录 SHA-256 哈希 + 哈希缓存（`.hash-cache`，性能优化，避免重复读文件）。
- `origin.rs`：来源溯源——`SkillOrigin` 的 probe/read/write，`GitProbe`（remote_url/commit/branch），`trust_level`/`update_status` 推断，`build_*_origin`，git fetch/pull 命令，`normalize_source_method`（git / local-folder / npm / npx / marketplace）。
- `history.rs`：`record_action`（含 with_source 变体；v0.4 `record_action_for_project` 携带 target_root/target_subdir）、undo/redo 实现（`resolve_target` 优先结构化字段、遗留 `project:` 前缀兼底反解；`validate_entry_paths` 绝对路径经目标沙箱放行——修复现网绝对路径 Link/Unlink undo 必报错 bug；新回放分支 InstallToProject/UpdateProjectCopy/ImportProjectLinked + `Unknown` 容错变体）。
- `target.rs`（v0.4 新增）：项目同步目标解析层——`configured_project_roots`、`resolve_project_target`（root ∈ 配置 + subdir ∈ 白名单 + normalize/expand 精确匹配）、`is_within_any_configured_project`（回放沙箱，尽力 canonical）、遗留 `project:{root}` 反解。
- `datetime.rs`：ISO 8601 / chrono 格式化。

**错误**：`errors.rs` 的 `VibeError` 枚举，自定义 `Serialize` 实现序列化为字符串传给前端。

---

### 跨切面：数据流与关键概念

1. **技能扫描与合并**：后端把 vibe 库、各 agent 目录、项目根、插件市场统一扫描，按文件夹名去重为单个 `Skill`，其 `sources: Vec<SkillSource>` 记录每个出现位置（from / 是否 symlink / 内容哈希 / 溯源）。前端据此做去重、冲突检测与 Agent 矩阵。
2. **两种（实为多种）链接方向**：
   - **Link（库→agent）**：`create_link` 在 agent 目录建立指向库的 symlink。
   - **Sync（agent→库）**：已随镜像同步遗留代码一并删除（见上）；现有整理类 `sync_to_vibe` 承担并入职责。
   - **整理类**：`sync_to_vibe`（并入库 + 重定向为库 symlink，实现单一事实来源）、`relink`、`replace_with_library`、`detach_keep_local_copy`。
3. **来源溯源（provenance）**：每个 skill 安装/更新时写入 `SkillOrigin`（`.vibe-origin.json` 或 sidecar `.vibe-origin/{name}.json`），记录 method、url、commit、branch、source_path、update_command、trust_level。由此支持更新检测（git 远程 diff）与自动更新。来源方法：`git` / `local-folder` / `npm` / `npx` / `marketplace`（插件）。
4. **异常检测**：冲突（多非插件来源内容哈希不同）、断链（symlink 目标缺失）、重复（同名不同 name 或 plugin+本地并存）。`list_skills` 扫描口径产出 `has_conflict`/`has_dangling` 标记，前端 `IssueRepairPanel` 按标记过滤并给出修复动作（旧 `detect_issues` 命令已删除）。
5. **撤销/重做**：每个变更命令记录 `HistoryAction` 到 `.vibe-history.json`；删除先快照 `.trash/`，撤销/重做按 id 通过 trash 快照 + symlink 操作精确回放。
6. **无数据库**：配置 `.vibe-config.json`、历史 `.vibe-history.json`、各 skill 溯源文件、trash `.trash/` 均在用户目录。

### 支持的 agent 与来源

默认路径：`~/.claude/skills/`、`~/.hermes/skills/`（Windows：`%LOCALAPPDATA%\hermes\skills`）、`~/.pi/agent/skills/`、`~/.config/opencode/skills/`、`~/.codex/skills/`、`~/.config/mimocode/skills/`、`~/.agents/skills/`。此外还扫描**项目根**下由启用 agent 派生的技能子目录（`AgentConfig.project_subdir` 声明，见「配置」节；v0.4 起不再硬编码清单，`.github/skills` 已移除）+ 通用裸 `skills`，以及 **Claude / Codex 插件市场缓存**（`~/.claude/plugins/cache`、`~/.codex/plugins/cache`）。

#### 插件市场缓存结构（校准于官方文档与实机数据）

两家 CLI 的缓存层级一致：`plugins/cache/{marketplace}/{plugin}/{version}/skills/[{group}/]{skill}/SKILL.md`。注意：

- **多版本并存是常态**：插件更新后旧版本目录保留一段时间（Claude 会被打上 `.orphaned_at` 标记、约 14 天后由官方清扫；Codex 可能出现 `latest`/`local` 等文本版本名，以及 `plugin-install-*` 临时安装目录）。
- **只扫描活跃版本**：Claude 侧优先读取 `~/.claude/plugins/installed_plugins.json` 的 `installPath`（该文件官方未记载，仅作机会性使用）；无记录或记录失效时跳过孤儿/临时目录取「数值段最高」的版本目录。这是避免同一技能在多个版本下重复展示的关键。
- **启用状态键格式为 `{plugin}@{marketplace}`**：Claude 读 `~/.claude/settings.json` 的 `enabledPlugins`；Codex 读 `~/.codex/config.toml` 的 `[plugins."name@marketplace"]`。查找时必须用真实插件名精确匹配（市场名 ≠ 插件名，如 `ruflo-core@ruflo`）。
- **更新检测基于路径重解析**：认领（adopt）写入的 `origin.source_path` 指向当时的版本目录，会随后续插件更新失效；`check_plugin_update` / `update_plugin_skill` 每次先经 `resolve_current_plugin_skill_path` 解析当前活跃路径再比对哈希/复制，插件被卸载时返回明确错误。
- **市场批量更新按溯源派发**：`update_plugin_skills_from_marketplace` 以 `list_plugin_skills_sync()`（即插件页口径，`/cache/{marketplace}/` 路径段命中）枚举已认领行，再按该行库内技能的溯源 method 派发：marketplace → `update_plugin_skill`（从缓存复制），其余（git/命令）→ `apply_skill_update`（不传 force）。旧实现仅挑 method==marketplace 的项，导致从 monorepo git 源引用安装的技能（如 java-thread-audit）被静默跳过，点完仍显示「有更新」。
- **`skills` 下可再分功能组**（实机：`mattpocock-skills/1.2.0/skills/engineering/code-review`）：扫描递归，`resolve_current_plugin_skill_path` 重解析活跃版本时必须保留 skills 之后的整段相对子路径，否则「扫描说存在、认领说不存在」；同理版本名也不能按固定层数上溯（用 `plugin_version_dir_name`）。
- **SkillSource 插件身份字段**：marketplace 来源携带 `plugin_vendor`（claude/codex）/`plugin_marketplace`/`plugin_name`/`plugin_version`，供前端按真实插件分组与版本展示。
- **更新前的版本方向门控（P0）**：插件缓存是唯一内容源，且只在插件**版本号变化**时被官方重建。因此 `check_plugin_update` 与 `update_plugin_skill` 先用「缓存版本目录版本 vs 库内 `SkillOrigin.version`」判定：缓存版本更低 → 判为降级并跳过；版本相同但内容不同 → 判为「方向不明」，既不报「有更新」（`available=false`）也在清空库内内容前中止更新（`error` 字段带原因 + 可复制的官方 CLI 重建命令，见 `plugin_cache_rebuild_hint`）。版本号相同的脏值（如 `version: "skills"`）由 `recorded_plugin_version` 过滤，不参与比较。改动这里的语义前先看 `update_plugin_skills_from_marketplace_sync` 的注释：把 `available` 改回「缓存陈旧即 true」会复活「显示有更新、点更新 0 条」的旧坑。
- **缓存陈旧时的更新出路（v0.4.0）**：缓存只在插件版本号变化时被重建，因此「市场已更新但版本号未变」时缓存永远停在旧内容——这种僵局不能靠官方 CLI 重建缓存解开。故引入**市场克隆**作为第三个内容源：`marketplace_clone_root` 定位 `{CLAUDE_CONFIG_DIR|~/.claude}/plugins/marketplaces/{marketplace}`（优先 `known_marketplaces.json` 的 `installLocation`，Codex 侧用 `CODEX_HOME`）；`check_plugin_update` 在「库内 == 克隆」时不报更新、克隆与库内不同则报有更新；`update_plugin_skill` 在缓存门控拦截时**回退为从克隆复制**（`origin.source_path` 保持 `/cache/{marketplace}/{plugin}/…` 形态供身份解析，只刷新 version），克隆也不存在才报错。配套命令 `sync_plugin_marketplace` 对克隆执行 `git pull --ff-only --no-rebase`（前端已并入一键「更新市场」流程的第一步，不再单独暴露按钮），拉完重跑该市场检测。
- **应用内一键更新市场（v0.4.0）**：`upgrade_marketplace_plugins(marketplace)` 调官方 CLI 升级该市场已安装插件（Claude `claude plugin marketplace update` + `plugin update`；Codex `codex plugin marketplace upgrade` + `plugin add`），返回 `MarketplaceUpgradeReport{marketplace, steps[], upgraded_plugins[], cli_missing[]}`；找不到 CLI 可执行文件的厂商记入 `cli_missing`（该厂商插件缓存不会被升级，五步流程第①步已拉取的市场克隆仍可把新内容更新进库），不阻断其余厂商。前端插件页市场组头「更新市场」（primary，**所有市场都有**，含 0 已认领技能的市场）与「检查更新」（次要，仅市场内有已认领技能时显示），二者与工具栏「更新全部市场」（串行遍历所有插件市场）共用同一五步：`sync_plugin_marketplace` 拉取市场克隆（失败只记原因继续）→ `upgrade_marketplace_plugins` 升级插件 → 重扫缓存 → 强制重查 → `update_plugin_skills_from_marketplace` 更新库内已认领技能，结束后一条 toast 汇总（CLI 缺失/步骤失败用 warning 并附首个原因）。行内「更新」是单技能 `update_skill(id, true)`，不再按市场连带更新。
- **插件页加载与检测口径（v0.4.0）**：首屏只拉列表（`list_plugin_skills`）即渲染，已认领插件的更新检查转后台并发跑（`checkPluginUpdates` 用 `Promise.all`，带 TTL 缓存），期间显示「正在检查更新…」；五步流程里同一批检查只做一次（第③步只重扫列表，第④步唯一一次强制检测）。`sync_plugin_marketplace` 结果按 `PluginMarketplaceSync.status` 判定（仅 `failed` 算失败，`skipped`（本地来源市场/无克隆）与 `up_to_date` 都不算），不再用 message 文本嗅探。
- **哈希忽略 `__pycache__`**：Python 字节码缓存是运行时产物，会造成「有更新」误报与项目「副本已漂移」误报，故 `utils/hash.rs` 的忽略名单在 `.git`/`.vibe-origin*` 之外一并忽略 `__pycache__`（非源码内容不参与哈希；项目漂移判定因此更稳）。
- 官方文档参考：[Claude Code Plugins](https://code.claude.com/docs/en/plugins-reference)、[Codex Plugins](https://developers.openai.com/codex/plugins)。插件缓存定位为**只读镜像**——本工具只做哈希对比提示，不代写其状态文件。

## Conventions

- **语言**：UI 文案必须 i18n 兼容，新增 key 须同步写入 `zh.json`/`en.json`/`zh-TW.json` 三份。
- **Rust 错误**：使用 `VibeError` 枚举，新增变体后在 `errors.rs` 增补，自动序列化为字符串传给前端。
- **前端状态**：所有后端调用经 Pinia store，组件不直接 `invoke()`。
- **SKILL.md 格式**：`---` 分隔的 YAML frontmatter，含 `name`、`description`，可选 `license`/`compatibility`/`metadata`。
- **包管理器**：仅用 pnpm（不用 npm/yarn）。
- **CSS**：Tailwind CSS 4 via `@tailwindcss/vite`，用工具类 + CSS 变量（`--c-text`、`--c-primary` 等）做主题，无独立 CSS 文件（除 `style.css`）。
- **Rust 测试**：内联 `#[cfg(test)] mod tests`（无独立测试目录）。现有测试覆盖：`utils/path.rs`、`utils/fs.rs`、`utils/datetime.rs`、`parsers/skill_md.rs`、`commands/skills.rs`。
- **Windows symlink**：开发者模式或管理员；Rust 命令前设 `RUSTUP_HOME`/`CARGO_HOME`。

## Version Roadmap

- **v0.4**（Current, package.json 0.4.0）：项目级 Skill 管理与同步（项目作用域 copy-first、上下文切换器、插件认领到项目、历史项目目标；项目子目录按启用 agent 派生）；插件市场更新在缓存陈旧时回退到市场克隆（`sync_plugin_marketplace`）；应用内一键更新市场（`upgrade_marketplace_plugins`：官方 CLI 升级插件 + 拉取克隆 + 更新已认领技能，CLI 缺失回退克隆）。
- **v0.1**（Full）：安装/删除、预览、批量操作、撤销/重做、i18n、主题、设置、自定义 agent —— 已完成。
- **v0.2**（Full）：来源溯源（git/命令/插件市场）、更新检测与自动更新、异常检测与一键修复、Plugin Skills 分组 —— 已完成。
- **v0.3**（Full）：package.json 0.3.1。
