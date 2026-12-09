// Read or write an independent session snapshot on SSH, WSL and Docker hosts.
const fs = require("node:fs")
const path = require("node:path")
const os = require("node:os")
const { fileURLToPath } = require("node:url")

const request = JSON.parse(fs.readFileSync(0, "utf8"))

function expandPath(value) {
  if (value.startsWith("file://")) {
    try { return fileURLToPath(value) } catch { return null }
  }
  if (value === "~") return os.homedir()
  if (value.startsWith("~/") || value.startsWith("~\\")) {
    return path.join(os.homedir(), value.slice(2))
  }
  return value
}

function resolveDir(value, cwd) {
  const expanded = expandPath(value)
  if (expanded === null) return null
  if (path.isAbsolute(expanded)) return path.resolve(expanded)
  return cwd ? path.resolve(cwd, expanded) : null
}

function realDirectory(value) {
  try {
    const resolved = fs.realpathSync(value)
    return fs.statSync(resolved).isDirectory() ? resolved : null
  } catch {
    return null
  }
}

function readSessionDir(file) {
  try {
    const config = JSON.parse(fs.readFileSync(file, "utf8").replace(/^\uFEFF/, ""))
    return typeof config?.sessionDir === "string" ? config.sessionDir : null
  } catch {
    return null
  }
}

function agentDirectory(cwd) {
  const env = process.env.PI_CODING_AGENT_DIR
  const value = env && env.length > 0 ? env : path.join(os.homedir(), ".pi", "agent")
  const expanded = expandPath(value)
  if (expanded === null) return path.join(os.homedir(), ".pi", "agent")
  return path.isAbsolute(expanded) ? path.resolve(expanded) : path.resolve(cwd || process.cwd(), expanded)
}

// Pi precedence: PI_CODING_AGENT_SESSION_DIR, project .pi/settings.json, then global settings.
function customSessionDir(cwd, agentDir) {
  const env = process.env.PI_CODING_AGENT_SESSION_DIR
  let value = env && env.length > 0 ? env : null
  if (value === null && cwd) value = readSessionDir(path.join(cwd, ".pi", "settings.json"))
  if (value === null) value = readSessionDir(path.join(agentDir, "settings.json"))
  if (value === null || value === "") return null
  return resolveDir(value, cwd)
}

function readHeader(file) {
  const fd = fs.openSync(file, "r")
  try {
    const buffer = Buffer.alloc(64 * 1024)
    const size = fs.readSync(fd, buffer, 0, buffer.length, 0)
    return JSON.parse(buffer.toString("utf8", 0, size).split("\n", 1)[0])
  } finally {
    fs.closeSync(fd)
  }
}

function within(root, file) {
  if (!root) return false
  const relative = path.relative(root, file)
  return relative !== "" && !relative.startsWith("..") && !path.isAbsolute(relative)
}

const source = fs.realpathSync(request.file)
if (!source.endsWith(".jsonl")) throw new Error("Invalid session path")

let header
try { header = readHeader(source) } catch { header = null }
const headerCwd = typeof header?.cwd === "string" && path.isAbsolute(header.cwd) ? header.cwd : null
const projectCwd = headerCwd || process.cwd()
const agentDir = agentDirectory(projectCwd)
const defaultRoot = realDirectory(path.join(agentDir, "sessions"))
// A custom sessionDir is flat: the file must sit directly in the resolved dir.
const customRoot = headerCwd ? realDirectory(customSessionDir(headerCwd, agentDir)) : null
const authorized = within(defaultRoot, source) ||
  (customRoot !== null && path.dirname(source) === customRoot)
if (!authorized) throw new Error("Invalid session path")

let result
if (request.op === "read") {
  result = { content: fs.readFileSync(source, "utf8") }
} else if (request.op === "write") {
  if (typeof request.name !== "string" || !/^[\w.-]+\.jsonl$/.test(request.name)) {
    throw new Error("Invalid session filename")
  }
  // Write next to the real source; keep the caller's spelling only when it
  // resolves to the same directory (so symlinked source paths cannot escape).
  const sourceDir = path.dirname(source)
  const requestDir = path.dirname(path.resolve(request.file))
  const targetDir = realDirectory(requestDir) === sourceDir ? requestDir : sourceDir
  const target = path.join(targetDir, request.name)
  fs.writeFileSync(target, request.content, { flag: "wx" })
  const sidecar = target.slice(0, -6) + ".pix.json"
  try {
    fs.writeFileSync(sidecar, JSON.stringify({ archived: false, title_generation_attempted: false }), { flag: "wx" })
  } catch (error) {
    fs.unlinkSync(target)
    throw error
  }
  result = { file: target }
} else {
  throw new Error("Unsupported session snapshot operation")
}
process.stdout.write("PIX_SESSION_SNAPSHOT=" + JSON.stringify(result) + "\n")
