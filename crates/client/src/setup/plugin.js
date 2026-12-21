// cairn:continuity
import { spawn } from "node:child_process"
import { existsSync } from "node:fs"
import { join } from "node:path"

const EXE = __CAIRN_EXE__
const SETUP_CONFIG = __CAIRN_SETUP_CONFIG__

function configFile() {
  const fromEnv = (process.env.CAIRN_CONFIG || "").trim()
  if (fromEnv) return fromEnv
  return SETUP_CONFIG
}

function sessionDirectory(session) {
  if (!session || typeof session !== "object") return ""
  const nested = session.data && session.data.location
  const location = session.location || nested
  if (location && typeof location.directory === "string") return location.directory
  return typeof session.directory === "string" ? session.directory : ""
}

// Paths stay short single lines. Command and edit text are kept (the hook redacts, then clips
// them to 1 KiB): without the text every edit of one file looks like the same capture.
function structuredInput(input) {
  const out = {}
  if (!input || typeof input !== "object") return out
  for (const key of ["file_path", "filePath", "path", "file"]) {
    const value = input[key]
    if (typeof value === "string" && value && value.length <= 512 && !value.includes("\n")) out[key] = value
  }
  for (const key of ["command", "cmd", "new_string", "newString", "content", "patch", "patchText", "input"]) {
    const value = input[key]
    if (typeof value === "string" && value) out[key] = value.slice(0, 2048)
  }
  return out
}

// The result, when the host exposes one: an exit code and an error flag let the hook tell a
// failed command from a good one.
function structuredResponse(event) {
  const out = {}
  if (!event || typeof event !== "object") return out
  const output = event.output || event.result || event.tool_response
  const meta = (output && typeof output === "object" && output.metadata) || event.metadata || {}
  const code = [meta.exit, meta.exitCode, meta.exit_code, event.exitCode].find((value) => Number.isInteger(value))
  if (code !== undefined) out.exit_code = code
  const error = [event.isError, output && output.isError, meta.isError].find((value) => typeof value === "boolean")
  if (event.status === "error" || error !== undefined) out.is_error = event.status === "error" || error
  const text = typeof output === "string" ? output : output && output.output
  if (typeof event.error?.message === "string") out.output = event.error.message
  else if ((out.is_error || (code !== undefined && code !== 0)) && typeof text === "string") out.output = text
  return out
}

// The event is the first argument; the hook reads the rest of the payload from stdin.
function runHook(payload) {
  if (!payload || typeof payload.cwd !== "string" || !payload.cwd) return Promise.resolve("")
  const config = configFile()
  if (!existsSync(EXE)) return Promise.resolve("")
  return new Promise((resolve) => {
    const child = spawn(EXE, ["hook", payload.hook_event_name, "--agent", "opencode", "--config", config, "--cairn-managed"], { stdio: ["pipe", "pipe", "ignore"] })
    let out = ""
    const timer = setTimeout(() => { child.kill(); resolve("") }, payload.hook_event_name === "PreToolUse" ? 2500 : 4000)
    child.stdout.on("data", (chunk) => { out += chunk })
    child.on("error", () => { clearTimeout(timer); resolve("") })
    child.on("close", (code) => {
      clearTimeout(timer)
      if (code !== 0) return resolve("")
      try {
        const parsed = JSON.parse(out)
        const decision = parsed?.hookSpecificOutput
        if (payload.hook_event_name === "PreToolUse" && decision?.hookEventName === "PreToolUse"
            && decision.permissionDecision === "deny" && typeof decision.permissionDecisionReason === "string"
            && decision.permissionDecisionReason.trim()) {
          return resolve({ deny: decision.permissionDecisionReason })
        }
        const text = parsed?.decision === "block" && payload.hook_event_name === "Stop"
          ? parsed.reason
          : parsed?.hookSpecificOutput?.additionalContext
        resolve(typeof text === "string" ? text : "")
      } catch (error) {
        resolve("")
      }
    })
    child.stdin.on("error", () => { child.kill(); clearTimeout(timer); resolve("") })
    child.stdin.end(JSON.stringify(payload))
  })
}

async function directoryFor(ctx, sessionID) {
  if (!sessionID || !ctx.session || typeof ctx.session.get !== "function") return ""
  try {
    return sessionDirectory(await ctx.session.get({ sessionID }))
  } catch (error) {
    return ""
  }
}

function pushText(event, text) {
  if (!text || !event || !Array.isArray(event.system)) return
  event.system.push({ type: "text", text })
}

function ignored(directory) {
  return directory && existsSync(join(directory, ".cairnignore"))
}

export default {
  id: "cairn",
  async setup(ctx) {
    if (!ctx || !ctx.session || typeof ctx.session.hook !== "function") return
    const starting = new Map()
    const pending = new Map()
    const stopping = new Map()
    const reminders = new Map()
    const queue = (sessionID, text) => {
      if (!sessionID || !text) return
      const list = pending.get(sessionID) || []
      list.push(text)
      pending.set(sessionID, list)
    }
    const take = (sessionID) => {
      const list = pending.get(sessionID) || []
      pending.delete(sessionID)
      return list.join("\n")
    }
    const startup = (sessionID, directory) => {
      let job = starting.get(sessionID)
      if (!job) {
        job = runHook({ hook_event_name: "SessionStart", session_id: sessionID, cwd: directory, source: "startup" })
        starting.set(sessionID, job)
      }
      return job
    }
    const stop = (sessionID, directory) => runHook({
      hook_event_name: "Stop", session_id: sessionID, cwd: directory, deliver_stop_nudge: true,
    })
    await ctx.session.hook("prompt", async (event) => {
      const sessionID = event && (event.sessionID || event.sessionId)
      const directory = await directoryFor(ctx, sessionID)
      const text = event && event.prompt && event.prompt.text
      if (!directory || typeof text !== "string" || !text) return
      await startup(sessionID, directory)
      await stopping.get(sessionID)
      const reminder = reminders.get(sessionID)
      reminders.delete(sessionID)
      if (!ignored(directory)) queue(sessionID, reminder)
      queue(sessionID, await runHook({ hook_event_name: "UserPromptSubmit", session_id: sessionID, cwd: directory, prompt: text }))
    })
    await ctx.session.hook("context", async (event) => {
      const sessionID = event && event.sessionID
      const directory = await directoryFor(ctx, sessionID)
      if (!directory || ignored(directory) || !event) return
      await startup(sessionID, directory)
      pushText(event, take(sessionID))
    })
    await ctx.session.hook("compaction", async (event) => {
      const sessionID = event && event.sessionID
      const directory = await directoryFor(ctx, sessionID)
      if (!directory || ignored(directory) || !event) return
      await runHook({ hook_event_name: "Stop", session_id: sessionID, cwd: directory, source: "compact" })
      pushText(event, await runHook({ hook_event_name: "SessionStart", session_id: sessionID, cwd: directory, source: "compact" }))
    })
    if (typeof ctx.session.synthetic === "function") {
      try {
        await ctx.session.hook("experimental.idle", async ({ sessionID }) => {
          const directory = await directoryFor(ctx, sessionID)
          if (!directory || ignored(directory)) return
          const text = await stop(sessionID, directory)
          if (!text) return
          try {
            await ctx.session.synthetic({ sessionID, text, description: "Cairn save reminder" })
          } catch (error) {
            reminders.set(sessionID, text)
          }
        })
      } catch (error) {} // Older hosts checkpoint via the completion event below.
    }
    if (ctx.tool && typeof ctx.tool.hook === "function") {
      const toolHook = (hookEvent) => async (event) => {
        let denial
        try {
          const name = event && (event.tool || event.name || "")
          if (hookEvent === "PreToolUse" && !["bash", "shell"].includes(name.toLowerCase())) return
          const sessionID = event && (event.sessionID || event.sessionId)
          const directory = await directoryFor(ctx, sessionID)
          if (!directory || (hookEvent === "PostToolUse" && ignored(directory))) return
          const input = structuredInput(event && (event.input || event.args || event.tool_input))
          const payload = { hook_event_name: hookEvent, session_id: sessionID, cwd: directory, tool_name: name, tool_input: input }
          if (hookEvent === "PostToolUse") {
            const mcpName = name.replace(/^cairn__?/, "mcp__cairn__")
            if (mcpName.startsWith("mcp__cairn__")) {
              payload.tool_name = mcpName
              for (const key of ["ids", "id", "query"]) {
                const value = (event.input || event.args || event.tool_input || {})[key]
                if (typeof value === "string" || Array.isArray(value)) input[key] = value
              }
              const result = event.output || event.result || event.tool_response
              payload.tool_response = result?.isError ? result : (result?.structuredContent || result?.output || result)
            } else if (name === "question") {
              payload.tool_response = { answers: (event.result || event.output)?.metadata?.answers }
            } else {
              payload.tool_response = structuredResponse(event)
            }
          }
          const result = await runHook(payload)
          if (typeof result === "string") queue(sessionID, result)
          else denial = result.deny
        } catch (error) {}
        if (denial) throw new Error(denial)
      }
      try { await ctx.tool.hook("execute.before", toolHook("PreToolUse")) } catch (error) {}
      try { await ctx.tool.hook("execute.after", toolHook("PostToolUse")) } catch (error) {}
    }
    if (ctx.event && typeof ctx.event.subscribe === "function") {
      const controller = new AbortController()
      ;(async () => {
        for await (const item of ctx.event.subscribe({ signal: controller.signal })) {
          // 2.1.4 ends a turn with session.execution.succeeded and does not emit
          // session.idle. session.status remains for hosts that still send it.
          if (!item || (item.type !== "session.idle" && item.type !== "session.execution.succeeded" && item.type !== "session.status")) continue
          const info = item.data || item.properties || {}
          if (item.type === "session.status" && info.status && info.status !== "idle") continue
          const sessionID = info.sessionID || info.sessionId || info.id
          const located = item.location && item.location.directory
          const directory = located || info.directory || await directoryFor(ctx, sessionID)
          if (!sessionID || !directory || ignored(directory)) continue
          const job = stop(sessionID, directory).then((text) => {
            if (text) reminders.set(sessionID, text)
          })
          stopping.set(sessionID, job)
          await job
          stopping.delete(sessionID)
        }
      })().catch(() => {})
    }
  },
}
