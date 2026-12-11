# 开发指南

面向要改 PiX 代码的人。使用说明见 [README](../README.md)。pi 兼容性背景见 [pi-1.5-compatibility.md](pi-1.5-compatibility.md)、[pi-1.6-1.7-compatibility.md](pi-1.6-1.7-compatibility.md) 与 [pi-1.8-1.9-compatibility.md](pi-1.8-1.9-compatibility.md)，辅助聊天协议见 [aux-chat-spec.md](aux-chat-spec.md)。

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

## 前置要求

- Node.js ≥ 22、Rust ≥ 1.90、pnpm。
- 已安装 pi coding agent：

```bash
npm install -g --ignore-scripts @earendil-works/pi-coding-agent
```

- 模型凭据沿用 Pi 配置，例如 `~/.pi/agent/auth.json` 或环境变量。当前 PiX 不代管订阅 OAuth 登录。

## 常用命令

| 命令                             | 说明                                    |
| -------------------------------- | --------------------------------------- |
| `pnpm install --frozen-lockfile` | 安装依赖                                |
| `pnpm run dev:desktop`           | 桌面开发，前端热更新                    |
| `pnpm run dev`                   | 仅浏览器预览，不启动 Pi 进程            |
| `pnpm run dev:desktop:remote`    | 构建前端并启用远程访问开发模式          |
| `pnpm run check`                 | oxlint、类型检查、前端构建与 Rust check |
| `pnpm run check:quick`           | 仅 oxlint 与增量类型检查，适合前端迭代 |
| `pnpm run test:web`              | Vitest 单元测试                         |
| `pnpm run test:e2e`              | Playwright E2E 测试                     |
| `pnpm test`                      | Rust 单元测试                           |
| `pnpm run bench:rust`            | Rust 冷/热/单文件增量耗时与占用         |
| `pnpm run package`               | 构建包含远程访问的桌面安装包            |

Rust 代码修改后需重启 `dev:desktop`；前端修改使用热更新。远程页面使用编译时前端快照，不走 Vite HMR。

日常前端迭代可运行 `pnpm run check:quick` 和 `pnpm run test:web`（仅运行相对 HEAD 变动及其关联的测试）。完整的 `pnpm run check` 会并行执行独立检查，等待前端构建与默认 Rust 检查成功后再检查 `remote-access`，并输出各项耗时；提交前仍需运行完整检查及测试。

类型检查缓存保存在 `node_modules/.cache/vue-tsc/`，后续运行会复用结果并检查变动。首次运行或删除缓存后需要完整检查，缓存不会提交到仓库。内存紧张或同时运行其他构建时，可使用 `pnpm run check --serial` 串行检查，减少资源争抢。

## Rust 构建耗时与占用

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

## E2E 测试

- 首次执行前运行 `pnpm run test:e2e:install` 安装 Playwright 管理的 Chromium。
- `pnpm run test:e2e` 运行 `e2e/*.spec.ts`，每个 spec 使用独立 Vite harness 和确定性 mock。
- 如需继续使用本机 Edge，设置 `PI_BROWSER_CHANNEL=msedge`；默认使用 Playwright Chromium。
- 报告与失败轨迹位于 `temp/playwright/`，两者均已忽略提交。

## pi 定位与桌面启动的 PATH 差异

PiX 不捆绑 Pi，只使用用户已有的 npm 版 Pi（要求包含 `dist/core`，不另建数据目录、不绕过信任校验）。

`pi_locate.rs` 的搜索顺序是：进程继承的 `PATH` → 用户 shell 的 `PATH`（先 `$SHELL -l -i -c`，失败再退 `-l -c`；每次探测 2s 上限，只缓存这一探测结果）→ 常见安装目录（`/opt/homebrew/bin`、`/usr/local/bin`、`~/.local/bin`、`~/.npm-global/bin`、`~/.volta/bin`、`~/.asdf/shims`、nvm/fnm 的版本 bin 等，每次调用重新扫描，运行中新装的 Pi 不需要重启）。原因：从 Finder/Dock 或安装包启动的应用只继承 `/usr/bin:/bin:/usr/sbin:/sbin`，而 `pnpm run dev:desktop` 继承当前 shell 的完整 `PATH`；此外 `dirs::executable_dir()` 在 macOS 返回 `None`，`/usr/local/bin` 与 `/opt/homebrew/bin` 不会被自动覆盖。之所以先试交互登录 shell：macOS 上 nvm、`npm config set prefix` 等通常写在 `.zshrc`，仅登录不交互的 shell 不读它。登录 shell 探测靠一行标记输出（`__pix_login_path__`）定位 `PATH`，profile 的前后输出不会干扰；仅 POSIX shell 的冒号分隔 `PATH` 有效，fish/tcsh/nu 等会退回 fallback 目录（nvm/Homebrew 等仍能命中）。

定位成功后，`pi` 与 `node` 都以绝对路径或合并后的 `PATH` 启动，因此 npm 版 `pi` 的 `#!/usr/bin/env node` shebang 在最小 `PATH` 下也能解析。首次解析与 SDK 定位的结果各记一行诊断日志（`~/.pix/logs/YYYY-MM-DD.log`，`[pi]` 前缀）：

```
[pi] detected path=/…/bin/pi source=path version=1.8.0 searched=24
[pi] sdk ready node=/…/bin/node dist=/…/@earendil-works/pi-coding-agent/dist
```

排查「安装版报未提供可用 SDK、开发版正常」时先看这两行：只有 `searched=` 里没有 npm 全局 bin、或 `sdk unavailable code=piNotFound`，才是真没找到 Pi；`code=piSdkUnavailable` 表示找到的 Pi 不含 `dist/core`。

## 平台支持

PiX 主要在 Windows 上开发与验证；macOS 和 Linux 理论可用，尚未系统测试。macOS 上的检查范围与本地等效命令见 [macos-testing.md](macos-testing.md)，分发与签名流程见 [macos-distribution.md](macos-distribution.md)。

推送和 PR 由 GitHub Actions 执行 lint、类型检查、前端构建、单元测试、E2E 测试与 Rust 检查；其中 macOS job 在 GitHub 托管的 `macos-latest` runner 上跑前端构建与默认 feature 的 Rust 检查与测试。

## 发布

- 在 `main` 分支创建并推送语义化版本 tag（例如 `v0.1.0`）触发正式 Release；tag 必须基于 `main`，版本号会同步到应用配置。
- 每日北京时间 00:00 检查 `dev` 分支，有新提交时构建 `preview-v*` Prerelease；也可在 Actions 中手动触发并选择跳过更新检测。
- 各平台（Windows NSIS / macOS / Linux）先上传到同一个 draft Release，全部成功后统一公开。
- 更新签名公钥位于 `src-tauri/tauri.conf.json`；CI 需要配置 `TAURI_SIGNING_PRIVATE_KEY`，如私钥有口令还需配置 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。
