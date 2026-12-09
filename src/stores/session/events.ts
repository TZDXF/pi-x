import { i18n, tBackendError } from "@/i18n"
import { pixLog } from "@/api/piClient"
import { contentImages, contentText } from "@/lib/content"
import { normalizeErrorText, normalizeProviderError } from "@/lib/errorText"
import { builtinExtensionPath } from "@/lib/extensionNames"
import { notifyTurnComplete } from "@/lib/notifications"
import { isAuxRuntimeId } from "@/lib/auxRuntime"
import { setSessionRunStatus, type SessionRunStatus } from "@/stores/sessionRunStatus"
import { useWorkspaceStore } from "@/stores/workspace"
import type { Ref } from "vue"
import type { AssistantMessageEvent, Usage } from "@/api/protocol"
import type {
  Block,
  Entry,
  RetryInfo,
  SessionFlow,
  ErrorBlock,
  TextBlock,
  ThinkingBlock,
  ToolCallBlock,
  ToolRun,
} from "./types"

/** Keep the status code but unwrap JSON error payloads emitted by providers, then
 *  turn HTML error pages into display text and cap the shown length (TZD-145). */
export function formatRetryError(value: unknown): string {
  const raw = typeof value === "string" ? value.trim() : ""
  if (!raw) return ""
  // Providers emit both "404: {json}" and "404 {json}" separators.
  const match = raw.match(/^(\d{3})\s*:?\s*(\{[\s\S]*\})$/)
  const status = match?.[1]
  const json = match?.[2] ?? raw
  try {
    const parsed = JSON.parse(json)
    const inner = typeof parsed?.error?.message === "string" ? parsed.error.message : parsed?.message
    if (typeof inner === "string" && inner.trim()) return normalizeProviderError(inner, status)
  } catch {
    /* keep the original provider error */
  }
  return normalizeErrorText(raw)
}

/** Shared plain-text error record for live failures and history. */
export function errorBlock(message: string): ErrorBlock {
  return { type: "error", text: formatRetryError(message) || i18n.global.t("chat.retryUnknownError") }
}

export function applyDelta(blocks: Block[], delta: AssistantMessageEvent) {
  const i = delta.contentIndex
  switch (delta.type) {
    case "text_start":
      blocks[i] = { type: "text", text: "" }
      break
    case "text_delta": {
      const b = ensure(blocks, i, "text") as TextBlock
      b.text += delta.delta
      break
    }
    case "text_end":
      if (delta.content !== undefined) blocks[i] = { type: "text", text: delta.content }
      break
    case "thinking_start":
      blocks[i] = { type: "thinking", text: "", streaming: true }
      break
    case "thinking_delta": {
      const b = ensure(blocks, i, "thinking") as ThinkingBlock
      b.text += delta.delta
      break
    }
    case "thinking_end": {
      const b = ensure(blocks, i, "thinking") as ThinkingBlock
      if (delta.thinking !== undefined) b.text = delta.thinking
      b.streaming = false
      break
    }
    case "toolcall_start":
      blocks[i] = { type: "toolCall", callId: delta.id, name: delta.toolName, argsText: "" }
      break
    case "toolcall_delta": {
      const b = ensure(blocks, i, "toolCall") as ToolCallBlock
      b.argsText += delta.delta
      break
    }
    case "toolcall_end": {
      const call = delta.toolCall
      blocks[i] = {
        type: "toolCall",
        callId: call.id,
        name: call.name,
        argsText: typeof call.arguments === "string" ? call.arguments : JSON.stringify(call.arguments ?? {}, null, 2),
      }
      break
    }
  }
}

function ensure(blocks: Block[], i: number, type: Block["type"]): Block {
  if (!blocks[i] || blocks[i].type !== type) {
    blocks[i] =
      type === "text"
        ? { type: "text", text: "" }
        : type === "thinking"
          ? { type: "thinking", text: "", streaming: true }
          : { type: "toolCall", callId: "unknown", name: "unknown", argsText: "" }
  }
  return blocks[i]
}

export function blocksFromMessage(msg: any): Block[] {
  const out: Block[] = []
  for (const c of msg.content ?? []) {
    if (c.type === "text" && c.text) out.push({ type: "text", text: c.text })
    else if (c.type === "thinking" && c.thinking) out.push({ type: "thinking", text: c.thinking, streaming: false })
    else if (c.type === "toolCall")
      out.push({
        type: "toolCall",
        callId: c.id,
        name: c.name,
        argsText: typeof c.arguments === "string" ? c.arguments : JSON.stringify(c.arguments ?? {}, null, 2),
      })
  }
  return out
}

function safeJson(v: unknown): string {
  try {
    return JSON.stringify(v ?? {}, null, 2)
  } catch {
    return String(v)
  }
}

// ---- session entry ingestion (entry_appended) ----

/** Entry types pi already reports through dedicated events or that are pure
 *  bookkeeping; they must never surface as conversation noise. */
const IGNORED_ENTRY_TYPES = new Set([
  "session",
  "message",
  "compaction",
  "thinking_level_change",
  "branch_summary",
  "label",
  "session_info",
  "usage",
  "custom_message",
])
/**
 * Map one raw session entry delivered by RPC `entry_appended` to a UI entry;
 * null means "skip silently". `context_edit` becomes a light marker,
 * `model_change` becomes a conversation divider, extension entries (custom
 * and unknown types) never render, and everything else is ignored without
 * breaking the conversation flow.
 */
export function uiEntryFromAppendedEntry(raw: any, id: number, timestamp: number): Entry | null {
  if (!raw || typeof raw !== "object" || typeof raw.type !== "string") return null
  if (raw.type === "context_edit")
    return {
      kind: "context_edit",
      id,
      targetId: typeof raw.targetId === "string" ? raw.targetId : "",
      replaced: raw.replacement != null,
      timestamp,
      live: true,
    }
  if (raw.type === "model_change")
    return {
      kind: "model_change",
      id,
      provider: typeof raw.provider === "string" ? raw.provider : "",
      modelId: typeof raw.modelId === "string" ? raw.modelId : "",
      timestamp,
      live: true,
    }
  if (IGNORED_ENTRY_TYPES.has(raw.type)) return null
  // Extension entries (custom and unknown types) stay out of the
  // conversation: they duplicate tool output or carry internal state that
  // only their own extension reads back.
  return null
}

/** Reactive state and store callbacks the event handler needs. */
export interface EventContext {
  runtimeId: string
  onUserMessage: (message: any) => void
  entries: Ref<Entry[]>
  runs: Ref<Record<string, ToolRun>>
  partialBlocks: Ref<Block[] | null>
  isStreaming: Ref<boolean>
  isCompacting: Ref<boolean>
  compactionError: Ref<string | null>
  retryInfo: Ref<RetryInfo | null>
  steering: Ref<string[]>
  followUp: Ref<string[]>
  lastUsage: Ref<Usage | null>
  streamingTurnId: Ref<number | null>
  sessionFile: Ref<string | null>
  cwd: Ref<string>
  flow: SessionFlow
  nextId: () => number
  refreshStats: () => Promise<void>
  refreshState: () => Promise<void>
  syncSessionFile: () => Promise<void>
  dispatchQueuedPrompt: () => void
  /** Extension custom entry (e.g. exact file before/after artifact). */
  customEntryAppended: (entry: any) => void
}

// ---- event ingestion ----
export function createEventHandler(ctx: EventContext) {
  const {
    runtimeId,
    onUserMessage,
    entries,
    runs,
    partialBlocks,
    isStreaming,
    isCompacting,
    compactionError,
    retryInfo,
    steering,
    followUp,
    lastUsage,
    streamingTurnId,
    sessionFile,
    cwd,
    flow,
    nextId,
    refreshStats,
    refreshState,
    syncSessionFile,
    dispatchQueuedPrompt,
    customEntryAppended,
  } = ctx

  function handleEvent(ev: Record<string, any>) {
    const runMetadata =
      typeof ev.pixRunId === "string" &&
      ev.pixRunId &&
      typeof ev.pixRunUpdatedAt === "number" &&
      Number.isFinite(ev.pixRunUpdatedAt)
        ? { runId: ev.pixRunId, updatedAt: ev.pixRunUpdatedAt }
        : undefined
    const setRunStatus = (status: SessionRunStatus | null) => {
      if (runMetadata) setSessionRunStatus(sessionFile.value, status, cwd.value, runMetadata)
      else setSessionRunStatus(sessionFile.value, status, cwd.value)
    }
    switch (ev.type) {
      case "scheduled_session_created":
        // This prompt is submitted by PiX's scheduler rather than the composer.
        entries.value.push({ kind: "user", id: nextId(), text: ev.prompt, timestamp: Date.now() })
        isStreaming.value = true
        flow.awaitingAgentStart = true
        setRunStatus("running")
        break

      case "scheduled_session_failed":
        // Preflight can reject a prompt without ever emitting agent_start/settled.
        if (flow.awaitingAgentStart) {
          flow.awaitingAgentStart = false
          flow.turnFailed = true
          flow.lastErrorMessage = tBackendError(ev.error)
          handleEvent({ ...ev, type: "agent_settled" })
        }
        break

      case "agent_start":
        compactionError.value = null
        flow.awaitingAgentStart = false
        flow.agentStartedAt = Date.now()
        streamingTurnId.value = null
        isStreaming.value = true
        flow.turnFailed = false
        flow.turnAborted = false
        flow.lastErrorMessage = null
        setRunStatus("running")
        break

      case "agent_end":
        // agent_end only ends one low-level run; auto-retry, overflow
        // compaction and queued continuations may still follow (pi flags
        // willRetry on the event). pi always emits agent_settled once it will
        // not continue on its own — finalize there, never here. Treating
        // agent_end as final also flips isStreaming off mid-run, which lets
        // the session-file watcher rebuild (kill) the still-working process.
        break

      case "agent_settled": {
        // A dispatched prompt reserves the next run; this settled belongs to
        // the previous one and must not drain another queued prompt.
        if (flow.awaitingAgentStart && !flow.stopping) break
        // A duplicate settled (pi emits one per prompt, pi-x used to
        // synthesize more) must not notify or drain the queue a second time.
        if (!isStreaming.value && !flow.stopping) {
          pixLog("settled: ignored (not streaming)", runtimeId)
          break
        }
        // The runtime can abort before producing an assistant message (e.g.
        // from an extension), so its terminal flag is authoritative too.
        flow.turnAborted ||= ev.aborted === true
        retryInfo.value = null
        flow.awaitingAgentStart = false
        // Settled is the terminal boundary even if a message_end was missed.
        // Never let its transient tools/thinking keep the completed turn live.
        partialBlocks.value = null
        streamingTurnId.value = null
        isStreaming.value = false
        const finalStatus = flow.turnAborted || flow.stopping ? null : flow.turnFailed ? "error" : "completed"
        pixLog(
          `settled: finalize status=${finalStatus ?? "none"} notify=${!flow.turnAborted && !flow.stopping} failed=${flow.turnFailed} aborted=${flow.turnAborted}`,
          runtimeId,
        )
        setRunStatus(finalStatus)
        // Error messages carry an empty content array, so a finally-failed run
        // would otherwise leave no trace in the conversation. Transient errors
        // that a retry recovered from never reach this point.
        if (finalStatus === "error") {
          entries.value.push({
            kind: "assistant",
            id: nextId(),
            blocks: [errorBlock(flow.lastErrorMessage ?? "")],
            failed: true,
            timestamp: Date.now(),
            live: true,
          })
        }
        // aux 的完成通知一律静默（§5）：它是附属面板，不该弹系统通知或去改窗口标题。
        if (!flow.turnAborted && !flow.stopping && !isAuxRuntimeId(runtimeId)) {
          const workspace = useWorkspaceStore()
          const file = sessionFile.value
          const row = file ? workspace.histories[cwd.value]?.find(s => s.file === file) : undefined
          const project = cwd.value ? workspace.projectName(cwd.value) : ""
          const name = row?.title || row?.preview || ""
          notifyTurnComplete(name ? `${project} · ${name}` : project, flow.turnFailed, {
            runtimeId,
            sessionFile: file,
            cwd: cwd.value,
          })
        }
        void refreshStats()
        void refreshState()
        // Our own worker just flushed the file; sync so watcher events for
        // this write are not mistaken for external edits.
        void syncSessionFile()
        if (!flow.stopping && !flow.queuePaused) dispatchQueuedPrompt()
        break
      }

      case "message_start": {
        const msg = ev.message
        if (msg?.role === "user") onUserMessage(msg)
        if (msg?.role === "assistant") {
          streamingTurnId.value ??= nextId()
          partialBlocks.value = []
        }
        break
      }

      case "message_update": {
        const usage = ev.usage
        if (usage && usage.totalTokens) lastUsage.value = usage
        const delta = ev.assistantMessageEvent as AssistantMessageEvent | undefined
        if (!delta) break
        // Streaming content proves the retried request has recovered; keep the
        // banner only while nothing is coming back (pi may not report
        // auto_retry_end until the first message ends, if at all).
        retryInfo.value = null
        if (!partialBlocks.value) {
          // A newly attached view can miss message_start. pi includes the
          // complete current message with each update, so recover the prefix
          // instead of dropping every later delta until message_end.
          if (!isStreaming.value) break
          streamingTurnId.value ??= nextId()
          if (ev.message?.role === "assistant" && Array.isArray(ev.message.content)) {
            // Keep content indexes, including empty blocks, aligned with deltas.
            partialBlocks.value = ev.message.content.map((content: any, index: number) => {
              if (content.type === "thinking")
                return {
                  type: "thinking",
                  text: content.thinking ?? "",
                  streaming:
                    index === delta.contentIndex &&
                    (delta.type === "thinking_start" || delta.type === "thinking_delta"),
                }
              return blocksFromMessage({ content: [content] })[0] ?? { type: "text", text: "" }
            })
            // The snapshot already includes this update; never append it twice.
            break
          }
          partialBlocks.value = []
        }
        applyDelta(partialBlocks.value, delta)
        break
      }

      case "message_end": {
        const msg = ev.message
        if (msg?.role === "assistant") {
          // A successful response means the retried request recovered, even if
          // the runtime's matching auto_retry_end event is delayed.
          if (msg.stopReason !== "error" && msg.stopReason !== "aborted") {
            retryInfo.value = null
            flow.turnFailed = false
            flow.lastErrorMessage = null
          }
          if (msg.stopReason === "error") {
            flow.turnFailed = true
            flow.lastErrorMessage = msg.errorMessage ?? null
          }
          if (msg.stopReason === "aborted") flow.turnAborted = true
          // authoritative replace
          const blocks = blocksFromMessage(msg)
          // Failed attempts persist with empty content and history replay drops
          // them; pushing an empty live entry would only split the turn into
          // extra bubbles (final failures are surfaced at agent_settled).
          if (blocks.length)
            entries.value.push({
              kind: "assistant",
              id: streamingTurnId.value ?? nextId(),
              blocks,
              failed: msg.stopReason === "error",
              live: true,
              startedAt: flow.agentStartedAt,
              completedAt: Date.now(),
              model: msg.model,
              responseModel: msg.responseModel,
              usage: msg.usage,
            })
          if (msg.usage) lastUsage.value = msg.usage
        }
        // user / toolResult messages are rendered from local state + tool runs
        partialBlocks.value = null
        streamingTurnId.value = null
        break
      }

      case "tool_execution_start": {
        runs.value[ev.toolCallId] = {
          id: ev.toolCallId,
          name: ev.toolName,
          argsText: safeJson(ev.args),
          outputText: "",
          state: "input-available",
          startedAt: Date.now(),
        }
        break
      }

      case "tool_execution_update": {
        const run = runs.value[ev.toolCallId]
        if (run && ev.partialResult) {
          // partialResult is the accumulated output so far (per rpc.md)
          run.outputText = contentText(ev.partialResult.content)
          run.outputImages = contentImages(ev.partialResult.content)
        }
        break
      }

      case "tool_execution_end": {
        const run = runs.value[ev.toolCallId]
        if (run) {
          run.outputText = ev.result ? contentText(ev.result.content) : run.outputText
          if (ev.result) run.outputImages = contentImages(ev.result.content)
          run.state = ev.isError ? "output-error" : "output-available"
          run.completedAt = Date.now()
          if (typeof ev.durationMs === "number" && Number.isFinite(ev.durationMs) && ev.durationMs >= 0)
            run.durationMs = ev.durationMs
        }
        break
      }

      case "queue_update":
        steering.value = ev.steering ?? []
        followUp.value = ev.followUp ?? []
        break

      case "entry_appended": {
        // pi emits this for every session entry appended by extensions or
        // internal subsystems (context edits, cache warming, bug reports...).
        // File-change artifacts keep flowing to their merger; only what the
        // conversation should show is materialized as a UI entry.
        customEntryAppended(ev.entry)
        const entry = uiEntryFromAppendedEntry(ev.entry, nextId(), Date.now())
        if (entry) entries.value.push(entry)
        // pi 1.6.0+ also delivers entries appended by `session_start` handlers
        // on new_session/switch/fork, possibly after our init already synced
        // the file's mtime. The write was pi's own, so re-sync here or the
        // watcher mistakes it for an external edit and rebuilds the worker.
        void syncSessionFile()
        break
      }

      case "compaction_start":
        compactionError.value = null
        isCompacting.value = true
        break

      case "compaction_end": {
        isCompacting.value = false
        compactionError.value = ev.errorMessage ? formatRetryError(ev.errorMessage) : null
        // Keep a visible marker at the position where history was collapsed.
        if (ev.result?.summary)
          entries.value.push({
            kind: "compaction",
            id: nextId(),
            summary: String(ev.result.summary),
            tokensBefore: Number(ev.result.tokensBefore) || undefined,
            tokensAfter: Number(ev.result.estimatedTokensAfter) || undefined,
            timestamp: Date.now(),
            live: true,
          })
        void refreshStats()
        // Pi flushed the compaction entry to the session file; sync our mtime
        // so the watcher does not mistake it for an external edit and rebuild.
        void syncSessionFile()
        if (!flow.stopping && !flow.queuePaused) dispatchQueuedPrompt()
        break
      }

      case "auto_retry_start":
        isStreaming.value = true
        setRunStatus("running")
        retryInfo.value = {
          attempt: Number(ev.attempt) || 1,
          maxAttempts: Number(ev.maxAttempts) || Number(ev.attempt) || 1,
          errorMessage: formatRetryError(ev.errorMessage),
        }
        break

      case "auto_retry_end": {
        if (ev.success) retryInfo.value = null
        else if (retryInfo.value) {
          retryInfo.value = {
            ...retryInfo.value,
            errorMessage: formatRetryError(ev.finalError ?? retryInfo.value.errorMessage),
          }
        }
        // A recovered provider error must not leave the turn marked failed.
        flow.turnFailed = !ev.success
        if (!ev.success) void refreshState()
        // Do NOT synthesize agent_settled here: pi emits auto_retry_end at
        // the first healthy assistant message, which is usually mid-run, and
        // always follows with the real agent_settled when the run is done.
        break
      }

      case "extension_error": {
        // Built-in extensions report a `builtin:<name>` pseudo-path; older pi
        // versions used `<builtin:name>` / `<inline:name>`.
        const path = typeof ev.extensionPath === "string" ? ev.extensionPath : ""
        console.warn("[pi] extension error:", path && builtinExtensionPath(path), ev.error)
        break
      }
    }
  }

  return handleEvent
}
