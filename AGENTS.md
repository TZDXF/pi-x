# Repository Guidelines

## 项目结构与模块组织

PiX 是 pi coding agent 的桌面客户端，采用 Vue 3、TypeScript 与 Tauri 2（Rust），通过 `pi --mode rpc` 的 JSONL 标准输入/输出通信。

- `src/components/`：界面组件，其中 `ui/` 与 `ai-elements/` 为 vendored 上游组件（shadcn-vue / ai-elements），以 fork 模式自行维护；`stores/`：会话与 UI 状态；`composables/`：可复用组合逻辑。
- `src/api/`：RPC 类型与桌面/远程传输；`src/lib/`：业务工具；`src/i18n/`：翻译。
- `src/assets/`、`public/`：前端资源；`src-tauri/src/`：进程管理、信任、终端及 Git 等后端能力。
- `tests/`：Vitest 单元测试；`e2e/`：Playwright TypeScript E2E 与本地 Vite harness。Rust 单元测试位于后端源码中。

## 构建、测试与开发命令

准备 Node.js ≥ 22、Rust ≥ 1.90 及已安装的 pi。统一使用 pnpm 安装依赖，仅维护 `pnpm-lock.yaml`。

- `pnpm install --frozen-lockfile`：按锁文件安装依赖。
- `pnpm run dev:desktop`：桌面开发，支持前端热更新。
- `pnpm run dev`：仅浏览器预览，不启动 pi 进程。
- `pnpm run dev:desktop:remote`：先构建前端，再启用远程访问；远程页面不支持热更新。
- `pnpm run check`：并行执行 oxlint、增量类型检查、前端构建与默认 Rust 检查；构建和默认 Rust 检查均成功后再检查 `remote-access`，输出各项耗时，**不含测试**。
- `pnpm run check:quick`：仅并行执行 oxlint 与增量类型检查，适合前端日常迭代；不替代提交前的完整检查。
- 内存紧张或同时运行其他构建时，可用 `pnpm run check --serial` 保留串行检查。
- `pnpm run lint` / `lint:fix`：oxlint 检查 / 自动修复（配置见 `.oxlintrc.json`）。
- `pnpm run fmt` / `fmt:check`：oxfmt 格式化 / 校验（配置见 `.oxfmtrc.json`）。
- `pnpm run test:web` / `pnpm run test:web:all` / `pnpm run test:web:watch` / `pnpm run test:e2e` / `pnpm test`：分别按增量（仅相对 HEAD 变动的测试）、全量、watch 模式运行 Vitest 单元测试，以及运行 Playwright E2E 与 Rust 单元测试。
- `pnpm run build` / `pnpm run package`：分别生成前端产物 / 含远程访问的桌面安装包。
- `pnpm run bench:rust`：测 Rust 冷构建、热构建、单文件增量耗时与目录占用；改动 profile 或 `crate-type` 前后用同一命令对比。冷构建只在脚本自己 `mkdtemp` 出来的临时目录里跑（创建后立即 `lstat` 校验非链接并用同一笔 stat 的 `dev`+`ino` 登记，登记与首次使用之间再比对一次，删除前原子重命名到私有临时名并复核身份）。外部目录没有冷清理能力：`--target-dir` 必须配 `--skip-cold`，只读复用、不删除不创建不写标记，也永不登记为可删对象。磁盘根、仓库根及其祖先、仓库内部一律拒绝，别名写法先归一再比较，无法归一身份的远端 UNC 直接拒绝。

Rust dev/test profile 关闭了依赖的 debuginfo、本 crate 只留行号表（见 `src-tauri/Cargo.toml`），release 不受影响。需要依赖内部源码行或变量单步调试时，用 `--config 'profile.dev.debug=2' --config 'profile.dev.package."*".debug=2'` 临时覆盖（PowerShell 5.1 下第二个值需写成 `'profile.dev.package.\"*\".debug=2'`），不要把默认值改回完整 debuginfo。

## 代码风格与命名

遵循邻近代码：Vue/TypeScript 通常使用两空格缩进、省略分号；Rust 使用四空格缩进。组件采用 PascalCase（如 `ChatView.vue`），变量与函数使用 camelCase，Rust 模块与函数使用 snake_case。前端内部导入可使用 `@/` 别名。

TypeScript 启用严格检查；使用 `pnpm run lint` 运行 oxlint 校验（默认 correctness 分类，规则迁移自原 ESLint 配置），不进行无关的大规模格式化。格式化使用 oxfmt（printWidth 120、无分号、双引号、箭头函数单参不加括号、LF），尚未整体套用到存量代码，按需对改动的文件执行 `pnpm run fmt`。`src/components/ui/` 与 `src/components/ai-elements/` 是 vendored 进仓库的组件库，本项目以 fork 模式直接修改维护（历史提交亦如此），可按需改动；改动保持小步、贴近原有写法，便于日后与上游同步时对照。oxlint 与 oxfmt 均忽略这两个目录，其代码风格需手动与邻近代码保持一致。遵守 `.gitattributes`：文本默认 LF，Windows 脚本使用 CRLF。用户可见文案必须通过 i18n，并同步 `zh-CN` 与 `en`。

## 测试要求

前端测试使用 Vitest 与 `expect`，文件命名为 `tests/<feature>.test.ts`；不要新增 `node:test` 依赖。修复缺陷时补充回归用例。AI/provider 请求测试通过 `@copilotkit/aimock/vitest` 与 `tests/fixtures/ai/` 做本机确定性模拟，禁止访问真实模型服务。`vitest.config.ts` 关闭了 `isolate`，同一 worker 内所有测试文件共享模块图：对 `@/lib/ssh` 这类被多个用例间接导入的模块只能以展开真实导出的方式 mock（`importOriginal`），否则会污染后续用例（`tests/vitest-module-mocks.test.ts` 会拦下）。非必要不新增或扩展 E2E 测试，优先通过单元测试覆盖变更；仅在关键用户流程或浏览器交互无法由单元测试充分验证时编写 E2E。E2E 使用 `e2e/*.spec.ts` 与 Playwright，不包含在 `test:web` 中；首次运行先执行 `pnpm run test:e2e:install`。E2E 通过本地 Vite harness 与确定性 mock 验证浏览器行为，禁止访问外部服务。

日常迭代运行 `pnpm run test:web`（默认只跑相对 HEAD 变动及其关联的测试；工作区未提交改动多时会退化为接近全量）。提交前运行 `pnpm run check`、`pnpm run test:web:all`、`pnpm run test:e2e` 和 `pnpm test`。当前未配置覆盖率门槛；重点覆盖协议、状态转换及边界条件。

## 提交

沿用历史中的 `feat(scope): 描述`、`fix(scope): 描述`、`refactor(scope): 描述` 等格式；描述可中英文，emoji 非必需。提交保持单一目的。

## 安全与协作

不要提交 API key、个人配置。修改进程调用时使用独立参数，避免拼接 shell 命令；保留项目信任校验。协作时使用中文，勿覆盖工作区已有的无关修改。
