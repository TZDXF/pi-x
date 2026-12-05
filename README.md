# PiX

**pi coding agent 的桌面客户端**。PiX 使用 [Tauri 2](https://v2.tauri.app/) + Vue 3 + TypeScript 构建原生桌面体验，并通过 pi 官方 RPC 模式驱动 [pi coding agent](https://github.com/badlogic/pi-mono)；扩展、技能、提示词、MCP、凭据与终端 Pi 保持一致。

## 功能亮点

### 智能对话

- **完整 Pi 会话体验**：通过 `pi --mode rpc` 的 JSONL stdio 与 Pi 通信，文本、思考过程、工具调用与输出全部流式渲染。
- **工具运行可视化**：工具卡片展示运行中、输出、完成、失败等状态；命令类工具可展开为终端风格输出并复制。
- **模型与思考强度**：对话中直接切换供应商、模型和思考等级；选择会作为界面偏好保留。
- **消息队列与转向**：生成中可选择把新提问加入队列，或立即调整当前方向；队列可排序、编辑、立即执行或删除。
- **延迟发送**：支持为提问设置延迟时间，到期待会话空闲后发送；期间可继续编辑、暂停或恢复队列。
- **富输入**：粘贴 / 拖拽 / 选择图片发送；输入 `@` 搜索会话、项目文件并插入引用；输入 `/` 使用内置命令、扩展命令、提示词模板和技能命令。
- **上下文统计与压缩**：状态栏显示模型、上下文用量和队列状态，支持压缩上下文与新建会话。
- **会话分支**：从任意历史用户提示词重新开始，必要时免重启切换 Pi 会话。
- **扩展 UI**：Pi 扩展请求的 select、confirm、input、editor 对话框会在 PiX 中原生呈现，并回传给扩展。

### 会话与项目管理

- **项目工作区**：维护最近项目列表，快速搜索、切换项目；首次打开时复用 Pi 的项目信任确认。
- **无项目任务**：不需要先选择文件夹即可开始对话；默认工作目录为 `~/.pix/workspace`，可在设置中修改。
- **Git 工作区辅助**：查看当前分支，创建分支或 Git worktree，并直接切换到新工作区。
- **会话管理**：按项目浏览、搜索、切换和复制会话，可归档会话；设置 → 归档中可恢复或永久删除已归档会话。
- **自动标题**：桌面端可在首次发送消息后异步生成会话标题，可选择专用供应商 / 模型；手动标题不会被覆盖。
- **会话导出**：导出 HTML；桌面端可选择目录并打开，远程端可直接下载。
- **系统通知**：轮次完成、等待输入时可发送系统通知，支持提示音设置。

### 代码工作台

右侧工作台以多标签组织审查、文件、终端和浏览器预览。

- **代码审查**：查看会话内成功文件修改的累计增删、文件列表与真实行号；支持逐行 / 并排差异、行内差异、树形或平铺导航。
- **文件撤销**：按工具调用记录 `write` / `edit` 修改前后的完整内容，展示每轮净变化；预览并校验文件后，可撤销本轮已记录的修改。无需 Git 仓库，不创建 Git 快照；Bash 拉取、终端与外部修改不参与统计。缺少完整记录的旧会话仅供审查，不提供猜测式撤销。
- **文件浏览与预览**：浏览项目文件，预览文本、Markdown、图片等类型；可选中代码行添加批注，并随下一条消息发送给 AI。
- **内置终端**：在桌面端打开多个终端标签，保留输出并支持复制；可从快捷键快速新建。
- **浏览器预览**：通过桌面端代理预览网页，支持画笔和元素检查标注、控制台查看、导出标注，并把结构化反馈插入聊天。
- **文件打开方式**：可为审查面板配置系统默认应用或自定义 IDE 打开文件。

### 配置、扩展与自动化

- **可视化 Pi 配置**：管理供应商与模型、Pi 路径与检测结果、agent 配置、包安装和托管技能；配置写入 Pi 的既有配置体系。
- **技能托管**：将完整技能保存在 `~/.pix/skills`，支持导入、启用、禁用和删除；启用列表同步到 Pi 设置。
- **快捷键**：内置全局、聊天、输入框和工作台快捷键，可自定义绑定、检测冲突并恢复默认。界面缩放使用 `Ctrl` / `Cmd` + `-`（缩小）、`=` / `+`（放大）、`0`（回到 100%），级别写入配置并在重启后恢复。
- **通用偏好**：亮色 / 暗色 / 跟随系统主题、中英文界面、生成中的发送策略、Pi 临时错误自动重试次数等。
- **定时任务**：创建、编辑、暂停或删除周期任务，支持每小时、每天、工作日、每周、每月和自定义 Cron；可指定项目、模型、思考强度和项目信任策略。每次运行（定时或手动）都会记录开始时间、时长、状态与错误，可在任务卡片展开运行历史并跳转对应会话。PiX 运行时在本机调度，不提供系统级唤醒。
- **应用与 Pi 更新**：应用内检查并安装 PiX 正式版或预览版更新，也可触发 Pi 更新。
- **用量统计**：设置 → 用量统计按时间范围与项目汇总本地会话的 token 用量与费用，提供每日趋势、按项目/按模型汇总与会话明细；数据来自 pi 会话文件，终端 pi 与定时任务产生的会话同样计入。
- **桌面集成**：自定义标题栏、关闭最小化到托盘、后台继续运行、托盘菜单退出。

### 局域网访问

在桌面端 **设置 → 局域网访问** 开启后，同一局域网设备可扫码或输入访问密码使用 PiX 网页界面。

- 网页复用桌面端 Pi 进程，支持项目、会话、聊天、实时事件和归档会话管理。
- 可设置监听端口和至少 8 个字符的访问密码；未设置密码时访问链接本身包含访问凭据。
- HTTP 未加密：仅在可信局域网使用，不要公开链接、二维码或映射端口到公网。
- 重新开启服务会使旧入口失效；关闭监听不会中断已提交给 Pi 的任务。

## 架构概览

```text
┌─────────────────────────────────────────────┐
│                 PiX 桌面窗口                │
│                                             │
│   Vue 3 前端：聊天、工作台、设置、远程页面  │
│              │ Tauri command / event        │
│   Rust 壳：RPC、会话、Git、终端、远程服务   │
└──────────────┬──────────────────────────────┘
               │ stdin / stdout JSONL
               ▼
          pi --mode rpc 子进程
```

- `src/components/`：聊天、会话、工作台、浏览器、设置和 vendored UI 组件。
- `src/api/`、`src/stores/`、`src/composables/`：RPC 传输、协议类型、会话与界面状态。
- `src-tauri/src/`：Pi 进程与 RPC、信任、会话、文件撤销、Git、终端、定时任务、技能、远程访问和更新。
- `tests/`：Node 单元测试与浏览器回归脚本；Rust 测试位于后端源码中。

## 开发

### 前置要求

- Node.js ≥ 22、Rust ≥ 1.90、pnpm。
- 已安装 pi coding agent：

```bash
npm install -g --ignore-scripts @earendil-works/pi-coding-agent
```

- 模型凭据沿用 Pi 配置，例如 `~/.pi/agent/auth.json` 或环境变量。当前 PiX 不代管订阅 OAuth 登录。
- 会话目录沿用 Pi 的 `PI_CODING_AGENT_SESSION_DIR` 和全局／项目 `settings.json` 中的 `sessionDir`，相对路径以项目工作目录为基准。PiX 不搬迁已有会话。
- 使用 Pi 1.8 的 MCP 无状态协议时，可在 MCP 服务器编辑器中选择 `2026-07-28`；默认由 Pi 自动协商。

### 常用命令

| 命令                             | 说明                                    |
| -------------------------------- | --------------------------------------- |
| `pnpm install --frozen-lockfile` | 安装依赖                                |
| `pnpm run dev:desktop`           | 桌面开发，前端热更新                    |
| `pnpm run dev`                   | 仅浏览器预览，不启动 Pi 进程            |
| `pnpm run dev:desktop:remote`    | 构建前端并启用远程访问开发模式          |
| `pnpm run check`                 | oxlint、类型检查、前端构建与 Rust check |
| `pnpm run check:quick`           | 仅 oxlint 与增量类型检查，适合前端迭代  |
| `pnpm run test:web`              | Vitest 单元测试                         |
| `pnpm run test:e2e`              | Playwright E2E 测试                     |
| `pnpm test`                      | Rust 单元测试                           |
| `pnpm run bench:rust`            | Rust 冷/热/单文件增量耗时与占用         |
| `pnpm run package`               | 构建包含远程访问的桌面安装包            |

Rust 代码修改后需重启 `dev:desktop`；前端修改使用热更新。远程页面使用编译时前端快照，不走 Vite HMR。

日常前端迭代可运行 `pnpm run check:quick` 和 `pnpm run test:web`（仅运行相对 HEAD 变动及其关联的测试）。完整的 `pnpm run check` 会并行执行独立检查，等待前端构建与默认 Rust 检查成功后再检查 `remote-access`，并输出各项耗时；提交前仍需运行完整检查及测试。

类型检查缓存保存在 `node_modules/.cache/vue-tsc/`，后续运行会复用结果并检查变动。首次运行或删除缓存后需要完整检查，缓存不会提交到仓库。内存紧张或同时运行其他构建时，可使用 `pnpm run check --serial` 串行检查，减少资源争抢。

### Rust 构建耗时与占用

`src-tauri/Cargo.toml` 的 dev/test profile 关闭依赖的 debuginfo，本 crate 只保留行号表（`debug = "line-tables-only"`），以降低中间产物占用与增量链接耗时；release profile 不受影响。`.lib` / `.dll` 只在移动端目标需要，因此 `crate-type` 只保留 `rlib`。

需要依赖内部的源码行或变量单步调试时，无需改回默认值，用 `--config` 覆盖即可：

```bash
cargo build --manifest-path src-tauri/Cargo.toml --config 'profile.dev.debug=2' --config 'profile.dev.package."*".debug=2'
```

PowerShell 5.1 会去掉 `--config` 值内部的引号，第二个参数需转义内部双引号（PowerShell 7 两种写法都可用）：

```powershell
cargo build --manifest-path src-tauri/Cargo.toml --config 'profile.dev.debug=2' --config 'profile.dev.package.\"*\".debug=2'
```

改动 profile 或 crate-type 前后用同一环境对比：

```bash
pnpm run bench:rust                              # 冷构建：脚本用 mkdtemp 新建唯一临时目录，结束即删除
pnpm run bench:rust -- --keep                    # 同上，但保留临时目录便于事后检查
pnpm run bench:rust -- --target-dir ../bench-out --skip-cold   # 只读复用已有产物（不删除、不写入）
```

脚本打印 cargo/rustc 版本，并报告冷构建、热构建、单文件增量（touch `src/paths.rs`）与构建目录占用（硬链接按 inode 去重、bigint 计算）。做前后对比时两轮用同一命令与同一工具链，并各自先预热一次再跑正式冷构建，避免磁盘缓存影响结果。

### 基准脚本的 target 目录安全约定

`bench:rust` 把「能删什么」收紧到唯一来源：**本进程自己 `mkdtemp` 出来的目录**。

- 冷构建不接受 `--target-dir`。默认在 `os.tmpdir()` 用 `mkdtemp` 新建随机名目录，创建后立即用一笔 `lstat` 确认为「目录、非符号链接/junction」，并用同一笔 stat 的 `dev`+`ino` 作为登记身份（不再经 realpath，避免创建与登记之间被换向）。登记后、首次使用前再比对一次身份，不一致就放弃使用。
- 删除前复核路径未变、非链接、身份一致、路径策略通过；真正删除前把目录原子重命名到带 `randomUUID()` 的私有临时名，按新路径复核同一身份后才删除。重命名后路径由本次调用独占，外部无法预先替换。
- 外部目录只有只读复用能力：`--target-dir` 必须配合 `--skip-cold`，脚本对它不删除、不创建、不写入，也永不登记为可删对象。复用前仍做保护规则校验。
- 保护规则按整棵源码树判断：磁盘根、仓库根及其祖先、仓库内部（不限名单子目录）全部拒绝。`\\localhost\C$\` 与 `\\?\UNC\localhost\C$\`、`\\?\C:\` 等别名写法会先归一到本地盘符再比较；无法确定归属的远端 UNC 直接拒绝。
- 全程不写任何标记文件，因此伪造标记不构成删除授权。

### E2E 测试

- 首次执行前运行 `pnpm run test:e2e:install` 安装 Playwright 管理的 Chromium。
- `pnpm run test:e2e` 运行 `e2e/*.spec.ts`，每个 spec 使用独立 Vite harness 和确定性 mock。
- 如需继续使用本机 Edge，设置 `PI_BROWSER_CHANNEL=msedge`；默认使用 Playwright Chromium。
- 报告与失败轨迹位于 `temp/playwright/`，两者均已忽略提交。

## 数据与平台

- Pi 数据由 Pi 管理，默认在 `~/.pi/agent`，尊重 `PI_CODING_AGENT_DIR`；模型、凭据、信任、会话和扩展与终端 Pi 共用。
- `~/.pix/workspace.json` 保存项目列表、置顶、项目分组、移除标记和会话手动排序，桌面端与 Web 端共用并实时同步；不迁移旧的浏览器本地项目数据。
- `.pix` 保存 PiX 自有设置、无项目任务目录和托管技能；会话标题使用 Pi 原生 `session_info`，不复制会话数据到私有格式。
- PiX 主要在 Windows 上开发与验证；macOS 和 Linux 理论可用，尚未系统测试。macOS 上的检查范围与本地等效命令见 [docs/macos-testing.md](docs/macos-testing.md)。
- 推送和 PR 由 GitHub Actions 执行 lint、类型检查、前端构建、单元测试、E2E 测试与 Rust 检查；其中 macOS job 在 GitHub 托管的 `macos-latest` runner 上跑前端构建与默认 feature 的 Rust 检查与测试。Release workflow 支持 Windows / macOS / Linux 产物和签名更新。

## 发布

- 在 `main` 分支创建并推送语义化版本 tag（例如 `v0.1.0`）触发正式 Release；版本号会同步到应用配置。
- 每日北京时间 00:00 检查 `dev` 分支，有新提交时构建 `preview-v*` Prerelease；也可在 Actions 中手动触发并选择跳过更新检测。
- 更新签名公钥位于 `src-tauri/tauri.conf.json`；CI 需要配置 `TAURI_SIGNING_PRIVATE_KEY`，如私钥有口令还需配置 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。
