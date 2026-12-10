import { test, expect } from "vitest"
import { readFileSync } from "node:fs"
import ts from "typescript"

// mcpConfig.ts is dependency-free; transpile like paths.test.ts so the module
// runs in plain node without the @/ alias.
const source = readFileSync(new URL("../src/lib/mcpConfig.ts", import.meta.url), "utf8")
const js = ts.transpile(source, { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ES2022 })
const mcpConfig = await import(`data:text/javascript;base64,${Buffer.from(js).toString("base64")}`)
const { validateMcpJson, mcpConfigTemplate, mcpStateLabelKey, MCP_SERVER_STATES, MCP_SCHEMA_URL, MCP_PROTOCOLS } =
  mcpConfig

test("valid mcp.json documents pass validation", () => {
  const valid = validateMcpJson('{ "mcpServers": { "fs": { "command": "npx" } } }')
  expect(valid.ok).toBe(true)
  if (valid.ok) expect(valid.value.mcpServers.fs.command).toBe("npx")
})

test("unknown top-level fields survive validation", () => {
  const text = '{ "mcpServers": {}, "autoEnableCodemode": false, "future": { "a": 1 } }'
  const valid = validateMcpJson(text)
  expect(valid.ok).toBe(true)
  if (valid.ok) expect(valid.value.future).toEqual({ a: 1 })
})

test("empty content is rejected", () => {
  const invalid = validateMcpJson("   \n  ")
  expect(invalid.ok).toBe(false)
  if (!invalid.ok) expect(invalid.error.kind).toBe("empty")
})

test("syntax errors report kind parse with a message", () => {
  const invalid = validateMcpJson('{ "mcpServers": { }')
  expect(invalid.ok).toBe(false)
  if (!invalid.ok) {
    expect(invalid.error.kind).toBe("parse")
    expect(invalid.error.message).toBeTruthy()
  }
})

test("parse errors map the reported position to line and column", () => {
  // V8 reports the unexpected token "2" at position 11: one newline plus
  // nine characters before it -> line 2, column 10.
  const text = '{\n  "a": 1 2\n}'
  const invalid = validateMcpJson(text)
  expect(invalid.ok).toBe(false)
  if (!invalid.ok) {
    expect(invalid.error.kind).toBe("parse")
    expect(invalid.error.line).toBe(2)
    expect(invalid.error.column).toBe(10)
  }
})

test("non-object documents are rejected", () => {
  for (const text of ["[]", '"str"', "42", "null"]) {
    const invalid = validateMcpJson(text)
    expect(invalid.ok, text).toBe(false)
    if (!invalid.ok) expect(invalid.error.kind).toBe("topLevel")
  }
})

test("mcpServers must be an object when present", () => {
  const invalid = validateMcpJson('{ "mcpServers": ["broken"] }')
  expect(invalid.ok).toBe(false)
  if (!invalid.ok) expect(invalid.error.kind).toBe("mcpServers")
})

test("template is a valid document with pi 1.8's official schema", () => {
  const text = mcpConfigTemplate()
  const valid = validateMcpJson(text)
  expect(valid.ok).toBe(true)
  expect(JSON.parse(text)).toEqual({
    $schema: "https://pi.dev/schemas/mcp.schema.json",
    mcpServers: {},
  })
  expect(MCP_SCHEMA_URL).toBe("https://pi.dev/schemas/mcp.schema.json")
})

test("protocol modes match pi 1.8", () => {
  expect([...MCP_PROTOCOLS]).toEqual(["auto", "2026-07-28"])
})

test("known server states map to i18n keys without raw value", () => {
  for (const state of MCP_SERVER_STATES) {
    expect(mcpStateLabelKey(state)).toEqual({ key: `mcpConfig.state.${state}` })
  }
})

test("unknown server states fall back to the raw value", () => {
  expect(mcpStateLabelKey("warp-drive")).toEqual({ key: "mcpConfig.stateUnknown", raw: "warp-drive" })
})

const {
  mcpServerNameValid,
  mcpEntryTransport,
  mcpServerEntries,
  mcpFormFromDef,
  applyMcpForm,
  mcpAuthProvider,
  mcpFormError,
  upsertMcpServer,
  removeMcpServer,
  serializeMcpDoc,
  parseMcpEntryJson,
} = mcpConfig

test("server names follow pi's character rules", () => {
  expect(mcpServerNameValid("fs-server_1")).toBe(true)
  for (const bad of ["", "a b", "中文", "a.b"]) expect(mcpServerNameValid(bad)).toBe(false)
})

test("entry transport is inferred from shape and type field", () => {
  expect(mcpEntryTransport({ command: "npx" })).toBe("stdio")
  expect(mcpEntryTransport({ url: "https://x/mcp" })).toBe("http")
  expect(mcpEntryTransport({ type: "streamable-http", url: "https://x/mcp" })).toBe("http")
  expect(mcpEntryTransport({ type: "sse", url: "https://x/sse" })).toBe("unknown")
  expect(mcpEntryTransport({ type: "http", command: "npx" })).toBe("unknown")
  expect(mcpEntryTransport({ args: [] })).toBe("unknown")
  expect(mcpEntryTransport("text")).toBe("unknown")
})

test("form round trip preserves unknown def fields", () => {
  const def = {
    command: "npx",
    args: ["-y", "pkg"],
    env: { A: "1" },
    timeout: 30,
    exposure: "direct",
    protocol: "auto",
  }
  const form = mcpFormFromDef(def)
  expect(form.transport).toBe("stdio")
  const next = applyMcpForm(def, { ...form, args: ["-y", "pkg2"] })
  expect(next.args).toEqual(["-y", "pkg2"])
  expect(next.timeout).toBe(30)
  expect(next.exposure).toBe("direct")
  expect(next.env).toEqual({ A: "1" })
  expect(next.protocol).toBe("auto")
})

test("form protocol defaults to auto, can force 2026-07-28, and preserves other fields", () => {
  expect(mcpFormFromDef({ command: "npx" }).protocol).toBe("auto")
  expect(mcpFormFromDef({ command: "npx", protocol: "auto" }).protocol).toBe("auto")
  expect(mcpFormFromDef({ command: "npx", protocol: "2026-07-28" }).protocol).toBe("2026-07-28")

  const base = { command: "npx", timeout: 30, oauth: { clientId: "x" } }
  const forced = applyMcpForm(base, { ...mcpFormFromDef(base), protocol: "2026-07-28" })
  expect(forced.protocol).toBe("2026-07-28")
  expect(forced.timeout).toBe(30)
  expect(forced.oauth).toEqual({ clientId: "x" })

  // Auto is Pi's default when the key is absent; an explicit auto is kept.
  const absent = applyMcpForm({ command: "npx" }, mcpFormFromDef({ command: "npx" }))
  expect(absent).not.toHaveProperty("protocol")
  const explicitAuto = applyMcpForm(
    { command: "npx", protocol: "auto" },
    mcpFormFromDef({ command: "npx", protocol: "auto" }),
  )
  expect(explicitAuto.protocol).toBe("auto")

  // Pi 1.8 rejects historical modes; the form drops them instead of preserving them.
  const invalid = applyMcpForm(
    { command: "npx", protocol: "2024-11-05" },
    mcpFormFromDef({ command: "npx", protocol: "2024-11-05" }),
  )
  expect(invalid).not.toHaveProperty("protocol")
})

test("applyMcpForm switches transports without leaving stale keys", () => {
  const def = { command: "npx", args: ["-y"], env: { A: "1" }, type: "stdio" }
  const form = { ...mcpFormFromDef(def), transport: "http", url: "https://x/mcp" }
  const next = applyMcpForm(def, form)
  expect(next.url).toBe("https://x/mcp")
  expect(next).not.toHaveProperty("command")
  expect(next).not.toHaveProperty("args")
  expect(next).not.toHaveProperty("env")
  expect(next).not.toHaveProperty("type")
})

test("applyMcpForm drops empty optional fields and honors enabled", () => {
  const def = { command: "npx", args: ["-y"], env: { A: "1" }, cwd: "." }
  const form = { ...mcpFormFromDef(def), args: [], env: {}, cwd: "", enabled: false }
  const next = applyMcpForm(def, form)
  for (const key of ["args", "env", "cwd"]) expect(next).not.toHaveProperty(key)
  expect(next.enabled).toBe(false)
  const back = applyMcpForm(next, { ...mcpFormFromDef(next), enabled: undefined })
  expect(back).not.toHaveProperty("enabled")
})

test("form validation requires command or a well-formed url", () => {
  const stdio = mcpFormFromDef({ command: "npx" })
  expect(mcpFormError({ ...stdio, command: "" })).toBe("commandRequired")
  expect(mcpFormError(stdio)).toBe(null)
  const http = mcpFormFromDef({ url: "https://x/mcp" })
  expect(mcpFormError({ ...http, url: "" })).toBe("urlRequired")
  expect(mcpFormError({ ...http, url: "ftp://x" })).toBe("urlInvalid")
  expect(mcpFormError(http)).toBe(null)
})

test("provider auth round-trips, keeps sibling fields and is http-only", () => {
  const http = { url: "https://x/mcp", headers: { A: "1" }, auth: { provider: "demo", extra: 1 } }
  const form = mcpFormFromDef(http)
  expect(form.authProvider).toBe("demo")
  expect(mcpAuthProvider(http)).toBe("demo")
  const kept = applyMcpForm(http, { ...form, authProvider: " other " })
  expect(kept.auth).toEqual({ provider: "other", extra: 1 })
  expect(kept.headers).toEqual({ A: "1" })
  // Clearing the field removes `auth`; stdio definitions never keep it.
  expect(applyMcpForm(http, { ...form, authProvider: "" })).not.toHaveProperty("auth")
  const stdio = applyMcpForm(http, { ...form, transport: "stdio", command: "npx" })
  expect(stdio).not.toHaveProperty("auth")
  expect(stdio).not.toHaveProperty("url")
  // Broken or non-object `auth` values read as "no provider" without throwing.
  expect(mcpAuthProvider({ auth: { provider: "  " } })).toBe("")
  expect(mcpAuthProvider({ auth: "demo" })).toBe("")
  expect(mcpAuthProvider({ auth: { provider: 7 } })).toBe("")
})

test("provider auth requires https except on loopback", () => {
  const form = mcpFormFromDef({ url: "http://example.com/mcp", auth: { provider: "demo" } })
  expect(mcpFormError(form)).toBe("authRequiresHttps")
  for (const url of [
    "https://example.com/mcp",
    "http://localhost:8080/mcp",
    "http://127.0.0.1:8080/mcp",
    "http://[::1]:8080/mcp",
  ]) {
    expect(mcpFormError({ ...form, url }), url).toBe(null)
  }
  // A project-level file keeps an existing `auth` untouched (the field is
  // read-only there), so its URL must not block saving unrelated edits.
  expect(mcpFormError(form, "project")).toBe(null)
})

test("upsert and remove keep document shape and unknown fields", () => {
  const doc = { mcpServers: { fs: { command: "npx" } }, future: 1 }
  const added = upsertMcpServer(doc, "web", { url: "https://x/mcp" })
  expect(Object.keys(added.mcpServers)).toEqual(["fs", "web"])
  expect(added.future).toBe(1)
  // Replacing keeps the original key position.
  const replaced = upsertMcpServer(added, "fs", { command: "node" })
  expect(Object.keys(replaced.mcpServers)).toEqual(["fs", "web"])
  const removed = removeMcpServer(replaced, "fs")
  expect(Object.keys(removed.mcpServers)).toEqual(["web"])
  // Removing an absent server is a no-op.
  expect(removeMcpServer(doc, "nope")).toBe(doc)
  const valid = validateMcpJson(serializeMcpDoc(removed))
  expect(valid.ok).toBe(true)
})

test("parseMcpEntryJson accepts the supported paste shapes", () => {
  expect(parseMcpEntryJson('{"command":"npx"}', "fs")).toEqual({
    ok: true,
    name: "fs",
    def: { command: "npx" },
  })
  expect(parseMcpEntryJson('{"web":{"url":"https://x"}}', "fs")).toEqual({
    ok: true,
    name: "web",
    def: { url: "https://x" },
  })
  expect(parseMcpEntryJson('{"mcpServers":{"a":{"command":"npx"}}}', "fallback")).toEqual({
    ok: true,
    name: "a",
    def: { command: "npx" },
  })
  // def.name fills in a blank name from the bare definition.
  expect(parseMcpEntryJson('{"name":"a","command":"npx"}', "")).toMatchObject({ name: "a" })
})

test("parseMcpEntryJson rejects ambiguous or broken input", () => {
  expect(parseMcpEntryJson("{", "fs").error).toBe("invalidJson")
  expect(parseMcpEntryJson("[]", "fs").error).toBe("notAnObject")
  expect(parseMcpEntryJson("{}", "fs").error).toBe("noEntry")
  expect(parseMcpEntryJson('{"a":{"command":"npx"},"b":{"command":"npx"}}', "fs").error).toBe("noEntry")
  expect(parseMcpEntryJson('{"mcpServers":{"a":{"command":"npx"},"b":{"url":"https://x"}}}', "").error).toBe("noEntry")
})

test("server entries are listed in document order", () => {
  const valid = validateMcpJson('{"mcpServers":{"fs":{"command":"npx"},"web":{"url":"https://x/mcp"}}}')
  expect(valid.ok).toBe(true)
  if (valid.ok) {
    const entries = mcpServerEntries(valid.value)
    expect(entries.map(e => e.name)).toEqual(["fs", "web"])
  }
})
