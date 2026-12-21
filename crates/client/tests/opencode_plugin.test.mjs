import assert from "node:assert/strict"
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { pathToFileURL } from "node:url"
import test from "node:test"

const source = readFileSync(
  new URL("../src/setup/plugin.js", import.meta.url),
  "utf8",
)

function calls(log) {
  const text = readFileSync(log, "utf8")
  return text
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line))
}

async function load({ synthetic, completed = [], ignored = false } = {}) {
  const dir = mkdtempSync(join(tmpdir(), "cairn-opencode-"))
  if (ignored) writeFileSync(join(dir, ".cairnignore"), "")
  const log = join(dir, "calls.log")
  const stub = join(dir, "cairn-stub.mjs")
  writeFileSync(
    stub,
    `#!/usr/bin/env node
import { appendFileSync, readFileSync, existsSync } from "node:fs"
const log = ${JSON.stringify(log)}
let raw = ""
process.stdin.on("data", (chunk) => { raw += chunk })
process.stdin.on("end", () => {
  const event = process.argv[process.argv.indexOf("hook") + 1]
  const payload = JSON.parse(raw || "{}")
  const prior = existsSync(log) ? readFileSync(log, "utf8") : ""
  const seen = prior.split("\\n").filter(Boolean).map((line) => JSON.parse(line))
  const prompts = seen.filter((row) => row.event === "UserPromptSubmit").length
  if (event === "PreToolUse") {
    const command = payload.tool_input.command
    appendFileSync(log, JSON.stringify({ event, command }) + "\\n")
    if (command === "cairn save worker") {
      process.stdout.write(JSON.stringify({ hookSpecificOutput: {
        hookEventName: event, permissionDecision: "deny", permissionDecisionReason: "Use memory_save."
      } }))
    } else if (command === "cairn save malformed") {
      process.stdout.write(JSON.stringify({ decision: "deny", reason: "Unstructured response" }))
    } else if (command === "cairn save broken") {
      process.exit(1)
    }
    return
  }
  let text = ""
  if (event === "SessionStart" && payload.source === "compact") text = "Restored after compaction.\\nTask: keep the latch.\\nFiles: src/latch.rs"
  else if (event === "UserPromptSubmit") text = prompts === 0 ? "BRIEF" : "recall"
  else if (event === "PostToolUse" && payload.tool_name === "question" && payload.tool_response?.answers) {
    appendFileSync(log, JSON.stringify({ event, response: payload.tool_response }) + "\\n")
    process.stdout.write(JSON.stringify({ hookSpecificOutput: { additionalContext: "answer recall" } }))
    return
  }
  else if (event === "Stop" && payload.source !== "compact" && !seen.some((row) => row.nudged === payload.session_id)) {
    text = "You were corrected: save the latch rule."
    appendFileSync(log, JSON.stringify({ event, source: "", nudged: payload.session_id }) + "\\n")
    process.stdout.write(JSON.stringify({ decision: "block", reason: text }))
    return
  }
  appendFileSync(log, JSON.stringify({ event, source: payload.source || "", prompt: payload.prompt || "" }) + "\\n")
  if (text) {
    process.stdout.write(JSON.stringify({ hookSpecificOutput: { hookEventName: event, additionalContext: text } }))
  }
})
`,
  )
  chmodSync(stub, 0o755)
  const pluginPath = join(dir, "plugin.mjs")
  writeFileSync(
    pluginPath,
    source
      .replace("__CAIRN_EXE__", JSON.stringify(stub))
      .replace("__CAIRN_SETUP_CONFIG__", JSON.stringify(join(dir, "config.json"))),
  )
  const plugin = await import(pathToFileURL(pluginPath).href)
  const hooks = {}
  let finishEvents
  const eventsDone = new Promise((resolve) => { finishEvents = resolve })
  const ctx = {
    session: {
      hook: async (name, fn) => {
        hooks[name] = fn
      },
      get: async () => ({ directory: ignored ? dir : "/repo" }),
      synthetic,
    },
    tool: { hook: async (name, fn) => { hooks[name] = fn } },
    event: {
      async *subscribe() {
        yield* completed
        finishEvents()
      },
    },
  }
  await plugin.default.setup(ctx)
  return {
    hooks,
    log,
    eventsDone,
    cleanup: () => rmSync(dir, { recursive: true, force: true }),
  }
}

test("only structured question answers reach the hook and recall goes to the next context", async () => {
  const { hooks, log, cleanup } = await load()
  try {
    const answers = [["OpenCode DeepSeek Flash", "Free text"]]
    await hooks["execute.after"]({
      sessionID: "s1", tool: "question", status: "completed",
      result: { metadata: { answers }, content: "Agent question and answers" },
    })
    const context = { sessionID: "s1", system: [] }
    await hooks.context(context)
    assert.deepEqual(calls(log)[0].response, { answers })
    assert.deepEqual(context.system, [{ type: "text", text: "answer recall" }])
  } finally {
    cleanup()
  }
})

test("a context callback before the first prompt only initializes", async () => {
  const { hooks, log, cleanup } = await load()
  try {
    const first = { sessionID: "s1", system: [] }
    await hooks.context(first)
    assert.deepEqual(first.system, [])
    assert.deepEqual(
      calls(log).map((row) => [row.event, row.source]),
      [["SessionStart", "startup"]],
    )
    await hooks.prompt({ sessionID: "s1", prompt: { text: "hello" } })
    const drained = { sessionID: "s1", system: [] }
    await hooks.context(drained)
    assert.equal(drained.system[0].text, "BRIEF")
    assert.equal(calls(log).filter((row) => row.event === "SessionStart").length, 1)
  } finally {
    cleanup()
  }
})

test("a prompt before context queues the complete output", async () => {
  const { hooks, log, cleanup } = await load()
  try {
    await hooks.prompt({ sessionID: "s1", prompt: { text: "hello" } })
    const drained = { sessionID: "s1", system: [] }
    await hooks.context(drained)
    assert.equal(drained.system[0].text, "BRIEF")
    assert.deepEqual(
      calls(log).map((row) => row.event),
      ["SessionStart", "UserPromptSubmit"],
    )
  } finally {
    cleanup()
  }
})

test("concurrent context callbacks share one startup", async () => {
  const { hooks, log, cleanup } = await load()
  try {
    const left = { sessionID: "s1", system: [] }
    const right = { sessionID: "s1", system: [] }
    await Promise.all([hooks.context(left), hooks.context(right)])
    assert.equal(calls(log).filter((row) => row.event === "SessionStart").length, 1)
    assert.deepEqual(left.system, [])
    assert.deepEqual(right.system, [])
  } finally {
    cleanup()
  }
})

test("two prompts queue the brief once", async () => {
  const { hooks, log, cleanup } = await load()
  try {
    await hooks.prompt({ sessionID: "s1", prompt: { text: "hello" } })
    const first = { sessionID: "s1", system: [] }
    await hooks.context(first)
    await hooks.prompt({ sessionID: "s1", prompt: { text: "next" } })
    const second = { sessionID: "s1", system: [] }
    await hooks.context(second)
    assert.equal(first.system[0].text, "BRIEF")
    assert.equal(second.system[0].text, "recall")
    assert.equal(calls(log).filter((row) => row.event === "SessionStart").length, 1)
    assert.equal(calls(log).filter((row) => row.event === "UserPromptSubmit").length, 2)
  } finally {
    cleanup()
  }
})

test("compact refreshes without dropping the initialized session", async () => {
  const { hooks, log, cleanup } = await load()
  try {
    await hooks.context({ sessionID: "s1", system: [] })
    const compacted = { sessionID: "s1", system: [] }
    await hooks.compaction(compacted)
    // Compaction pushes the restored text the compact SessionStart returned.
    assert.equal(
      compacted.system[0].text,
      "Restored after compaction.\nTask: keep the latch.\nFiles: src/latch.rs",
    )
    const names = calls(log).map((row) => `${row.event}:${row.source}`)
    assert.deepEqual(names, ["SessionStart:startup", "Stop:compact", "SessionStart:compact"])
    await hooks.context({ sessionID: "s1", system: [] })
    assert.equal(calls(log).filter((row) => row.source === "startup").length, 1)
  } finally {
    cleanup()
  }
})

test("a pre-idle hook continues the same turn once with a synthetic reminder", async () => {
  const messages = []
  const { hooks, eventsDone, cleanup } = await load({
    synthetic: async (message) => { messages.push(message) },
  })
  try {
    await eventsDone
    await hooks["experimental.idle"]({ sessionID: "s1", background: [] })
    await hooks["experimental.idle"]({ sessionID: "s1", background: [] })
    assert.deepEqual(messages, [{
      sessionID: "s1",
      text: "You were corrected: save the latch rule.",
      description: "Cairn save reminder",
    }])
    const next = { sessionID: "s1", system: [] }
    await hooks.context(next)
    assert.deepEqual(next.system, [])
  } finally {
    cleanup()
  }
})

test("older hosts deliver a completed turn's reminder once, on the next prompt in that session", async () => {
  const { hooks, eventsDone, cleanup } = await load({
    completed: [
      { type: "session.execution.succeeded", data: { sessionID: "s1" } },
      { type: "session.idle", properties: { sessionID: "s1" } },
    ],
  })
  try {
    await eventsDone
    const context = async (sessionID) => {
      const event = { sessionID, system: [] }
      await hooks.context(event)
      return event.system.map(({ text }) => text).join("\n")
    }
    const reminder = "You were corrected: save the latch rule."
    assert.equal(await context("s1"), "")
    await hooks.prompt({ sessionID: "s2", prompt: { text: "another session" } })
    assert.equal((await context("s2")).includes(reminder), false)
    await hooks.prompt({ sessionID: "s1", prompt: { text: "next prompt" } })
    assert.equal((await context("s1")).split(reminder).length - 1, 1)
    assert.equal(await context("s1"), "")
  } finally {
    cleanup()
  }
})


test("only a structured pre-tool denial rejects the shell call, even in an ignored folder", async () => {
  for (const ignored of [false, true]) {
    const { hooks, log, cleanup } = await load({ ignored })
    try {
      await hooks.prompt({ sessionID: "s1", prompt: { text: "fixture prompt" } })
      const invoke = (command) => hooks["execute.before"]({ sessionID: "s1", tool: "bash", input: { command } })
      await invoke("cairn save normal")
      await invoke("cairn save malformed")
      await invoke("cairn save broken")
      await assert.rejects(invoke("cairn save worker"), { message: "Use memory_save." })
      const seen = calls(log)
      assert.equal(seen.some((row) => row.event === "UserPromptSubmit"), true)
      assert.equal(seen.filter((row) => row.event === "PreToolUse").length, 4)
      if (ignored) {
        const context = { sessionID: "s1", system: [] }
        await hooks.context(context)
        assert.deepEqual(context.system, [])
      }
    } finally {
      cleanup()
    }
  }
})
