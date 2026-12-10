# pi 1.8.x / 1.9.x 兼容约定

PiX 继续通过 `pi --mode rpc` 和已安装 pi 的 SDK 对接，不固定或复制 pi 的模型运行时。本文记录 1.7.0 适配基线之后 pi 1.8.0（2026-12-03）、1.9.0（2026-12-09）的变化与 PiX 立场；1.8 的会话目录与 MCP 协议先由 `0fec2d8` 落地，其余在本文补记。1.5.x / 1.6.x–1.7.0 约定见 `pi-1.5-compatibility.md`、`pi-1.6-1.7-compatibility.md`。

## RPC 协议面

1.7.0 → 1.9.0 的 RPC 层**没有变化**：`dist/modes/rpc/` 下 rpc-mode、rpc-client、rpc-types、jsonl 四个实现文件逐字节相同，`docs/rpc-commands.md`、`rpc.md`、`rpc-extension-ui.md` 内容也相同；事件联合类型（`agent_end`、`agent_settled`、`entry_appended`、`extension_error` 等）未增删。

实测 1.9.0（临时 `PI_CODING_AGENT_DIR` 起 `pi --mode rpc`）确认：

- `get_state` 字段与 `SessionState` 一致，无新增或改名。
- `get_available_models` 响应结构不变（仍是 `{ models }`）。
- 两个空闲会话同 tick 连发 `prompt` 时，第二个不再报 `Agent is already processing a prompt`，而是带 `streamingBehavior` 排队并返回 `disposition: "queued"`。PiX 早已按 `handled`/`queued`/`started` 三态处理，无需改动。

结论：不新增 RPC 命令白名单条目，也不改协议类型。

## 会话目录与 fork/clone

1.8.0（破坏性）：`SessionManager.open(path)` 不传 `sessionDir` 时，`/new`、`/fork`、`/clone` 写回 **会话 cwd 的默认目录**，不再写到被打开文件所在目录；打开会话也不再预先创建目录（首个会话文件写入时才创建）。`switch_session` 同时改为保留当前 cwd。

PiX 立场（已落地）：启动时显式传 `--session <path>`，需要固定目录时再传 `--session-dir`；fork/clone 之后以 RPC `get_state.sessionFile` 为准重定位（`sessions/locations.rs` 负责默认目录、`PI_CODING_AGENT_SESSION_DIR` 与项目路径推导）。不复制 pi 的目录判定。

## MCP

- **2026-07-28 无状态修订**（1.8.0）：server 定义新增 `protocol: "auto" | "2026-07-28"`，另有 `pi mcp list` 不再逐次枚举 resources。PiX 自研握手（`mcp/http.rs`、`mcp/stdio.rs`）按 `auto`（先 `initialize`，服务器拒绝时经 `server/discover` 回退）和强制 `2026-07-28` 两种模式实现，与 pi 行为一致；表单提供该字段。
- **`mcp.json` 官方 schema**（1.8.0）：新建文件的模板带 `"$schema": "https://pi.dev/schemas/mcp.schema.json"`；文件按文本保存，未建模字段原样保留。
- **`auth: { provider }`**（1.8.0）：让 pi 把某个 provider 的凭据作为 `Authorization: Bearer` 发给服务器。pi 用 `getApiKeyForProvider`（OAuth provider 解析为访问令牌），只在用户级 `mcp.json` 允许，且 url 必须是 HTTPS（localhost / 127.0.0.1 / [::1] 除外）。PiX 立场：
  - 表单支持填写 provider id（全局作用域可编辑；项目级只保留原字段并提示 pi 不支持，保存其余改动不受影响）。启用时按 pi 的规则要求 https（localhost / 127.0.0.1 / [::1] 除外），否则阻止保存。
  - 自研握手在发请求前按同一规则解析凭据：先 `pi auth print-api-key --provider <id>`，OAuth provider 被该命令拒绝时回退 `pi auth print-bearer-token --provider <id>`；解析失败时把 pi 的错误文本带进「检查连接」的报错，并提示先 `/login <provider>`。凭据只留在 Rust 进程内存，不写日志、不进状态响应。
  - `pi mcp list --json` 新增的 `authProvider` 字段透传给界面，服务器卡片显示凭据来源。
  - 若用户同时配置了 `headers.Authorization` 与 `auth`，PiX 沿用显式请求头，不再叠加第二个 `Authorization`；pi 自身两者都会发送，这一分歧只影响这种自相矛盾的配置。
- **Windows 命令引号**（1.8.0 随 cross-spawn 7.1.2）：`command` 内嵌参数不再被拆分（如 `"npx -y foo"` 会整体当作一个命令而失败）。PiX 的自研启动器一直以来就是 `command` 与 `args` 分开传参（`mcp/process.rs`），与 pi 新版一致，无需迁移。

## usage 条目

1.8.0 起扩展可用 `pi.appendUsage()` 写入 `type:"usage"` 会话条目（`kind`/可选 `note` 标明来源，例如子代理用量）。PiX 的会话统计按条目里的 `usage`（缺失时取条目自身）累计 tokens 与费用，未知 `kind` 静默，且 `usage` 条目不计入消息数；实时摄取对 `type:"usage"` 直接忽略，不渲染为对话内容。`note` 不展示，避免把任意来源文本塞进对话。

## codemode 提示段（1.9.0）

1.9.0 把可调用工具清单从 `codemode` 描述移进独立系统提示段，脚本改用 `api()` 查询签名，`codemode.inlineBudget` 默认值改为 0。PiX 不复刻系统提示词，只维护 MCP 页的「加载占用（估算）」：它估算的是「若该服务器工具被直接声明」的成本，仍然有效；说明文字按新结构（提示段一行一个命名空间 + `api()` 查询）更新，不声称 codemode 会原样内联工具声明。

## 模型 rank / label（1.9.0）

`/model`、`/scoped-models` 与 `--list-models` 会显示并排序 `label`/`rank`。RPC 的 `Model` 对象只在 provider 自己把这两个字段写进模型时才会带回：llama.cpp 扩展会写（`preset`、`hf cache`、`draft for <preset>`），**`models.json` 里手写的 `rank`/`label` 在 1.9.0 不会进入 `get_available_models`**（实测）。

PiX 立场：`Model` 增加可选的 `label`/`rank`，模型选择器在收到时显示标签并按 `rank`（缺省 0）稳定排序；没有字段的旧版 pi 行为不变。模型编辑表单继续把未建模字段（含 `label`/`rank`）留在高级 JSON 里原样保存，不新增结构化控件。

## 其余更新与立场

- `pi.getAllTools().outputSchema`（1.9.0）：仅扩展 API，RPC 没有工具清单命令，PiX 不展示工具 schema，无需支持。
- Google AI Ultra 登录（1.9.0，provider `google-ai-ultra`）与新 decision models：目录驱动，登录在终端 pi 完成，新模型自动出现在 `get_available_models`。
- `openrouter-images` 改名 `openrouter-chat-images`（1.8.0 破坏性）：PiX 只结构化编辑 chat API 类型，不管理 image API，无需迁移。
- `getShellConfig()` 在 Windows Git Bash 上改用环境变量传命令（1.8.0 破坏性）：扩展 API，PiX 不消费。
- `pi update` 的项目 `autoload: false` 包处理、MCP stdio 包装进程清理、OAuth 回调 400、keybindings 非法告警：由 pi 承担或属 TUI 路径，PiX 只透传 `pi update` 文本。

## 已知 RPC 限制

`get_available_models` 返回的模型没有类型字段，image/classifier 模型与 chat 模型混在同一列表（实测 1.9.0：`api` 为 `openrouter-images` 的条目也会返回）。这不是 1.8/1.9 引入，但新版目录扩容放大了影响。PiX 暂不按类型过滤（无可靠判据），选中后由 pi 报错；如需根治，应向 pi 请求在模型对象上暴露 `type`。

## 验证

- RPC 实测：用临时 `PI_CODING_AGENT_DIR` 起 `pi --mode rpc`，发 `get_state` / `get_available_models` / `mcp list --json`，不触碰用户配置。
- `pnpm run test:web:all`：MCP 表单往返、模型分组排序、会话条目摄取。
- `pnpm test`：Rust 侧 MCP 凭据解析与握手模式单测。
- 设置 `PI_TEST_SDK` 为已安装 pi 的 `dist` 绝对目录后，可跑 `tests/pi-data.test.ts`、`tests/pi-schema.test.ts` 验证真实 SDK 行为。
