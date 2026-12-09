# pi 1.6.x / 1.7.0 兼容约定

PiX 继续通过 `pi --mode rpc` 和已安装 pi 的 SDK 对接，不固定或复制 pi 的模型运行时。本文记录 1.5.2 适配基线之后 pi 1.6.0（2026-11-20）、1.6.1（2026-11-25）、1.7.0（2026-11-27）的变化与 PiX 立场；1.5.x 约定见 `pi-1.5-compatibility.md`。

## RPC 事件与会话文件

- 1.6.0 起 `new_session`/`switch_session`/`fork`/`clone` 的扩展 `session_start`、`resources_discover` 只运行一次，且 RPC 客户端会收到这些处理器追加的 `entry_appended` 事件。PiX 的摄取对未知/扩展条目静默（`uiEntryFromAppendedEntry`），文件变更产物继续走 merger；`entry_appended` 同时重读会话文件 mtime，watcher 不会把 pi 自己的写入误判为外部修改而重建 worker。若扩展在 init 同步之后异步追加条目，同样被这次重同步覆盖。
- 扩展报错在 RPC 模式下以 `extension_error` 事件上报；PiX 记录日志并解析 `builtin:` 前缀，不渲染为对话内容。

## 思考等级

GPT-6.2 Astra / Sol（1.6.0 起 `openai`、`azure`、`openai-codex` 的默认模型）拒绝 `none`/`minimal` reasoning effort，pi 用 `thinkingLevelMap: { off: null, minimal: null, ... }` 表达。PiX 的 `supportedThinkingLevels`/`clampThinkingLevel` 与 pi 的 `getSupportedThinkingLevels`/`clampThinkingLevel` 行为一致：null 编码的等级从离线推导与钳制中排除；运行时可用等级以 `get_available_thinking_levels` 为准，循环切换交给 pi 的 `cycle_thinking_level`。回归测试钉住 GPT-6.2 编码不提供 `off`/`minimal`。

## 设置

- 1.6.1 把 `showCacheMissNotices` 拆成 `notices.cacheMisses`/`cacheWarming`/`compactionCosts`/`reasoningDrops`，SDK 移除 `get/setShowCacheMissNotices()`。PiX 从未管理该字段，无需迁移；PiX 读写的其余字段（`selfUpdateCommand`、`collapseChangelog`、`sessionShareDestination`、`cacheWarming`、`retry`、`compaction.enabled`、`followUpMode`）在 1.7.0 仍有效。
- 1.7.0 移除安装遥测：`enableInstallTelemetry` 设置、`PI_TELEMETRY` 环境变量。PiX 只在 SSH 部署的本地打包验证测试里设置过 `PI_TELEMETRY=off`，已移除（`PI_OFFLINE=1` 继续阻止该测试访问网络）。

## RPC 语义与诊断

- `get_last_assistant_text` 现在跳过 Esc 中断、provider 报错之后的消息。PiX 未调用该命令（仅在 RPC 白名单中放行），无功能影响。
- `enabledModels` 警告不再随每次会话操作重复写 stderr；会话替换诊断（含 1.7.0 起无效 `models.json` 的 warning）与模型恢复失败提示改为各模式一次性上报。PiX 的 stderr 本地日志直接受益，无需解析。
- RPC 大行解析不再逐 chunk 重扫未完成行，带图片等大消息的投递从 O(n²) 降为线性。
- Windows 上 RPC 模式退出时会随 pi 结束运行中的 bash 子进程（SIGHUP/taskkill），PiX 不再需要兜底。

## 终端恢复（OSC 7577）与 --agent-dir

1.7.0 的 program resume 只面向交互终端：pi 上报 `pi --session <id>`（配置目录非默认时附 `--agent-dir`）并从所有子进程环境移除 `OSC7577_TOKEN`。PiX 以 `--mode rpc` 运行 pi，不参与该协议；`trust.rs` 读取 `PI_CODING_AGENT_DIR` 定位 agent 目录的方式不受影响。

## 模型目录

1.6.0–1.7.0 的默认模型更替（GPT-6.2 Sol、`mistral-medium-latest`、`@cf/zai-org/glm-5.3`、ant-ling `Ling-3.1-flash`、Qwen `qwen4-max`）由 pi 目录驱动。模型高级配置继续只结构化编辑已知字段，其余 JSON 原样保留，避免升级 pi 后保存丢失新配置（1.5 文档的约定延续）。

## 验证

`pnpm run test:web:all` 覆盖客户端行为；设置 `PI_TEST_SDK` 为已安装 pi 的 `dist` 绝对目录后，可运行 `tests/pi-data.test.ts` 和 `tests/pi-schema.test.ts` 验证真实 SDK 的设置合并、参数转换及验证错误。测试使用临时目录，不访问模型服务或用户配置。
