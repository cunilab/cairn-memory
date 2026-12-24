<div align="center">
  <img src="apps/docs/public/cairn-logo.svg" alt="Cairn logo" width="96">
  <h1>Cairn Memory</h1>
  <p>Shared memory for coding agents, across sessions and devices.</p>
  <p>
    <a href="https://github.com/cunilab/cairn-memory/actions/workflows/ci.yml"><img src="https://github.com/cunilab/cairn-memory/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
    <a href="https://github.com/cunilab/cairn-memory/releases/latest"><img src="https://img.shields.io/github/v/release/cunilab/cairn-memory" alt="Latest release"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/licence-Apache--2.0-blue.svg" alt="Apache 2.0 licence"></a>
  </p>
</div>

Cairn is a self-hosted memory service for developers and small teams using coding agents. Save a project decision, a fix for a recurring error, or a handoff. A new session can pick up that context when you switch agents or machines. Teammates can find the same project decisions, and you can review and correct what was saved in the web console.

[Set up Cairn](#set-up-cairn) · [Supported agents](#supported-agents) · [Use Cairn](#use-cairn) · [Documentation](#documentation)

## What Cairn does

- **Captures useful work.** Hooks collect prompts, edits and non-read-only commands. Cairn can turn that activity into candidate notes and a session handoff.
- **Finds what you saved.** Search combines full-text matching, entities such as file paths and symbols, memory links, and local embeddings when available.
- **Shares memory by scope.** Keep a memory personal, share it with project members, or publish it to the server-wide Library. The web console lets you browse records, relationships and sessions.
- **Runs on your infrastructure.** The server stores durable data in PostgreSQL with pgvector. Background processing runs without a server LLM.

```text
Agents and CLI ── device token ──┐
                                 ├── Cairn server ── PostgreSQL + pgvector
Web console ──── web session ────┘
```

## Supported agents

Use the flag below the first time you connect a device. Follow the agent guide for any host-specific setup and restart steps.

| Agent | Setup flag | Integration |
| --- | --- | --- |
| [Claude Code](https://cunilab.github.io/cairn-memory/docs/users/agents/claude-code/) | `--agent claude` | Hooks and MCP, with optional import of native memory |
| [Codex](https://cunilab.github.io/cairn-memory/docs/users/agents/codex/) | `--agent codex` | Hooks and MCP. Review and trust the hooks in Codex. |
| [OpenCode](https://cunilab.github.io/cairn-memory/docs/users/agents/opencode/) | `--agent opencode` | Plugin hooks and MCP. The plugin checkpoints work and delivers the Stop reminder. |
| [Grok Build](https://cunilab.github.io/cairn-memory/docs/users/agents/grok/) | `--agent grok` | Hooks and MCP. The first tool result carries the session brief. |
| [Antigravity CLI](https://cunilab.github.io/cairn-memory/docs/users/agents/antigravity/) | `--agent antigravity` | Hooks and MCP, with checkpoints on Stop |
| [Hermes Agent](https://cunilab.github.io/cairn-memory/docs/users/agents/hermes/) | `--agent hermes` | Native memory provider and tool hooks. Use Hermes v2026.4.23 or newer. |
| [Hermes chat gateway](https://cunilab.github.io/cairn-memory/docs/users/agents/hermes-gateway/) | `--agent hermes --gateway` | Dedicated gateway profile with chat-scoped personal memory |

## Set up Cairn

For a first run, start the server and console, connect a device, then [save and find a decision](#save-and-find-your-first-decision). If you already have a Cairn server, go straight to [device setup](#2-install-and-configure-the-first-device). You’ll need a console account and the agent API URL shown in **Settings → Devices**.

### 1. Run the server and web console

Use Docker with Compose for a local trial. The published server and web images run on Linux amd64 and arm64. For a standalone server, use PostgreSQL with pgvector 0.8.0 or newer and follow the [deployment guide](https://cunilab.github.io/cairn-memory/docs/technical/deployment/). Development and CI use PostgreSQL 17 with `pgvector/pgvector:pg17`.

Save this as `compose.yaml`. Set `POSTGRES_PASSWORD` in your environment to a password that is safe to use in a URL.

```yaml
services:
  db:
    image: pgvector/pgvector:pg17
    environment:
      POSTGRES_USER: cairn
      POSTGRES_DB: cairn
      POSTGRES_PASSWORD: ${POSTGRES_PASSWORD:?set POSTGRES_PASSWORD}
    volumes:
      - cairn_data:/var/lib/postgresql/data
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U cairn -d cairn"]
      interval: 5s
      timeout: 5s
      retries: 20
  server:
    image: ghcr.io/cunilab/cairn-memory-server:latest
    environment:
      CAIRN_DATABASE_URL: postgres://cairn:${POSTGRES_PASSWORD}@db:5432/cairn
    depends_on:
      db:
        condition: service_healthy
    ports:
      - "127.0.0.1:3111:3111"
  web:
    image: ghcr.io/cunilab/cairn-memory-web:latest
    environment:
      CAIRN_API_URL: http://server:3111
    depends_on:
      - server
    ports:
      - "127.0.0.1:3000:3000"
volumes:
  cairn_data:
```

```sh
docker compose up -d
```

Open [the local console](http://localhost:3000) and register the first account right away. That account is the sole administrator and creates additional accounts. The agent API is at `http://localhost:3111` for this local setup.

The named database volume keeps data across restarts. Pin matching server and console release tags for a controlled upgrade. Use HTTPS for remote agent connections. The [deployment guide](https://cunilab.github.io/cairn-memory/docs/technical/deployment/) covers TLS and reverse-proxy routing.

### 2. Install and configure the first device

Pick the block for your OS. Each one downloads the client and `SHA256SUMS` from the [latest release](https://github.com/cunilab/cairn-memory/releases/latest), verifies the client, and installs it as `cairn`. Run the block from a download directory.

<details>
<summary>macOS (Apple silicon)</summary>

```sh
base=https://github.com/cunilab/cairn-memory/releases/latest/download
asset=cairn-aarch64-apple-darwin
curl -fLO "$base/$asset" &&
curl -fLO "$base/SHA256SUMS" &&
grep "  $asset$" SHA256SUMS | shasum -a 256 -c - &&
chmod +x "$asset" &&
mkdir -p ~/.local/bin &&
mv "$asset" ~/.local/bin/cairn &&
~/.local/bin/cairn --version
```

</details>

<details>
<summary>Linux (x86-64 or arm64)</summary>

```sh
base=https://github.com/cunilab/cairn-memory/releases/latest/download
asset=cairn-$(uname -m)-unknown-linux-musl
curl -fLO "$base/$asset" &&
curl -fLO "$base/SHA256SUMS" &&
grep "  $asset$" SHA256SUMS | sha256sum -c - &&
chmod +x "$asset" &&
mkdir -p ~/.local/bin &&
mv "$asset" ~/.local/bin/cairn &&
~/.local/bin/cairn --version
```

</details>

<details>
<summary>Windows (x86-64, PowerShell)</summary>

```powershell
$base = "https://github.com/cunilab/cairn-memory/releases/latest/download"
$asset = "cairn-x86_64-pc-windows-msvc.exe"
Invoke-WebRequest "$base/$asset" -OutFile $asset -ErrorAction Stop
Invoke-WebRequest "$base/SHA256SUMS" -OutFile SHA256SUMS -ErrorAction Stop
$pattern = '  ' + [regex]::Escape($asset) + '$'
$expected = ((Select-String -Path SHA256SUMS -Pattern $pattern).Line -split '\s+')[0]
if ((Get-FileHash $asset -Algorithm SHA256).Hash -ne $expected) { throw "SHA256 mismatch for $asset" }
$dir = "$env:LOCALAPPDATA\cairn\bin"
New-Item -ItemType Directory -Force $dir -ErrorAction Stop | Out-Null
Move-Item -Force $asset "$dir\cairn.exe" -ErrorAction Stop
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($dir -notin ($userPath -split ';')) {
    [Environment]::SetEnvironmentVariable("Path", "$userPath;$dir", "User")
}
& "$dir\cairn.exe" --version
```

</details>

On macOS or Linux, make sure `~/.local/bin` is on `PATH`. If needed, add `export PATH="$HOME/.local/bin:$PATH"` to your shell startup file and open a new terminal. On Windows, open a fresh PowerShell window to pick up the updated user `PATH`. You can also [build the CLI from source](https://cunilab.github.io/cairn-memory/docs/users/install-cli/#confirm-the-installed-binary).

In **Settings → Devices**, create a token for this machine. Copy it when it appears. The console shows the token only once. Use the agent API URL from Settings, or `http://localhost:3111` for the local stack. The example uses Claude Code.

```sh
cairn setup http://localhost:3111 --agent claude
cairn doctor
```

Paste the token into standard input when setup asks for it. Use the [agent table](#supported-agents) to choose a different flag. Codex and OpenCode need their native CLIs on `PATH`. Restart the agent after setup. If a check fails, see the [doctor guide](https://cunilab.github.io/cairn-memory/docs/users/help/doctor/).

To be guided instead, run `cairn setup` on its own. It asks for the address and the token, then lists the supported agents. While no agent on this device uses Cairn, the ones found are ticked; otherwise only those that use it are. Space changes a tick, Enter applies, and Esc leaves everything as it was. `cairn setup --help` explains every option, and every command has `--help`.

Setup installs the integration and adds a pointer to the agent's global instruction file. Edit the full session instruction in the web console. See [how setup works](https://cunilab.github.io/cairn-memory/docs/users/agents/#instruction-files).

Claude Code setup guards native memory writes by default. To leave them enabled, add `--keep-native-memory` to the Claude Code setup command. To bring over existing notes, run `cairn import claude-memory` in the project. Review the preview before confirming. Cairn backs up `MEMORY.md` before it puts a pointer in that file, and the original notes stay on disk. See [Claude Code memory import](https://cunilab.github.io/cairn-memory/docs/users/agents/claude-code/#import-claude-code-memory).

### 3. Connect another device or share a project

- **Another agent on this device.** Run `cairn setup --agent <name>` using a name from the agent table, or `cairn setup --agent --all` to choose from a list. Both use the saved device configuration. Unticking an agent in the list removes Cairn from it after you confirm.
- **A new server address.** Run `cairn setup --url <server-url>`. The saved token stays.
- **Another device.** Create a separate token in the console, install the CLI there, and run `cairn setup <server-url> --agent <agent>` with the new token.
- **A teammate.** Have the administrator create an account for them. They sign in, create their own device token, and configure their agent against the same server.

To set up project memory, run this in your checkout:

```sh
cairn init "Project name"
```

To share project memory, commit the generated `.cairn/project.json` to the shared repository. Teammates get the file in their checkout and run `cairn init` to join. **Anyone with a server account and the project ID can join and see project memories and member email addresses.** Share the file only with people who should have that access.

If the project owner renames it in the console, affected checkouts get a notice. Run `cairn init` again and commit the updated project file.

Personal memories belong to their owner's account. Personal rules and preferences can carry across coding projects. Personal memories saved in a Hermes chat stay in that chat for agent recall. Project memories are visible to members. Global memories are visible to authenticated accounts, and agent saves to that scope must pass the Library guard. See [scopes and membership](https://cunilab.github.io/cairn-memory/docs/users/memory/scopes/) for the Library guard, project descriptions and test projects.

### 4. Update Cairn

Read the [release notes](https://cunilab.github.io/cairn-memory/docs/users/releases/) and [back up PostgreSQL](https://cunilab.github.io/cairn-memory/docs/technical/backups/). Upgrade the server first, the web console next, and client devices last. The server runs migrations on startup. Migrations are forward-only, and a newer client can offer options an older server rejects.

```sh
cairn update --check
cairn update
cairn doctor
```

The first command checks for an update. The second installs it and refreshes detected integrations. Run `cairn setup --agent <name>` to refresh one integration. See [upgrade instructions](https://cunilab.github.io/cairn-memory/docs/users/upgrade/) for version and profile details.

## Use Cairn

### Save and find your first decision

In the initialized project, ask your agent to save a real decision and its reason. Then ask it to find that decision in Cairn. Here is a CLI example for macOS and Linux:

```sh
cairn save - <<'JSON'
{
  "kind": "decision",
  "title": "Run database tests in a disposable schema",
  "summary": "Give each test suite its own disposable PostgreSQL schema.",
  "reason": "Test cleanup must leave the shared development database intact."
}
JSON
cairn search "disposable PostgreSQL schema"
```

Search returns a memory ID. Run `cairn get <id>` to read that record, or open **Memories** in the web console. Add `--detail` after the ID to read extra context. To correct a decision, save the revised record with the previous ID in `supersedes` and give a reason. See [daily use](https://cunilab.github.io/cairn-memory/docs/users/daily-use/).

### Start and resume sessions

In a coding checkout the session brief brings back pins, the checkout handoff, and short entries for current status, preferences and memories that agents keep re-learning. In clients that request the separate rules block, eligible unpinned rules have up to 4,096 UTF-8 bytes after those entries. Read [how recall works](https://cunilab.github.io/cairn-memory/docs/users/memory/layers/) for delivery timing and [the host hook guide](https://cunilab.github.io/cairn-memory/docs/technical/hooks/#compaction-by-host) for how each agent restores context after compaction.

Hooks can capture work and suggest saving useful notes. A note saved or distilled from a recorded automated session stays held and out of search until a normal session saves it again exactly or its owner accepts it in the console. See [capture controls](https://cunilab.github.io/cairn-memory/docs/users/daily-use/#capture-controls) and [how Cairn handles corrections](https://cunilab.github.io/cairn-memory/docs/users/memory/trust/).

### Find tools and review memories

| Task | Agent tools | CLI |
| --- | --- | --- |
| Search, then open a full record | `memory_search`, `memory_get` | `cairn search <query>`, `cairn get <id>` |
| Save verified knowledge | `memory_save` | `cairn save` |
| Mark a memory helpful or wrong | `memory_feedback` | `cairn feedback <id> helpful\|wrong` |
| Hide an owned memory from normal recall | `memory_forget` | `cairn forget <id>` |
| Find, read, publish or rate shared skills | `skill_search`, `skill_get`, `skill_save`, `skill_feedback` | |

In the console, use **Overview** to see recent activity and issues, **Memories** to inspect records, and **Relationships** to see their links. **Projects** shows members and sessions. **Skills** shows shared instructions, versions and suggestions. **Activity** shows events, audit history and jobs. Administrators use **Fixes** for issues that need attention. See the [web console guide](https://cunilab.github.io/cairn-memory/docs/users/web-console/).

### Privacy and configuration

Cairn redacts secrets before storing events and keeps raw observations on a separate retention schedule from memories. Redaction is best effort. Keep secrets out of prompts and rotate exposed credentials. Administrators can inspect redacted recent query logs and rewrite memories. See [accounts, privacy and data handling](https://cunilab.github.io/cairn-memory/docs/technical/security/#privacy-and-data).

The CLI, MCP server and hook use the selected config file for the server URL and token. The default lookup is `CAIRN_CONFIG`, then `$XDG_CONFIG_HOME/cairn/config.json`, then `~/.config/cairn/config.json`, then `%APPDATA%\cairn\config.json` as an available fallback. Cairn ignores `CAIRN_URL` and `CAIRN_DEVICE_TOKEN`. See the [CLI configuration reference](https://cunilab.github.io/cairn-memory/docs/users/reference/cli/#configuration).

| To do this | Set this |
| --- | --- |
| Disable hook capture for a checkout | Add `.cairnignore` at its root. |
| Capture assistant message text | Set `CAIRN_CAPTURE_ASSISTANT=1`. |
| Turn off save reminders | Set `nudge` to `false` in client config or set `CAIRN_NO_NUDGE=1`. |
| Mark a session as automated | Set `CAIRN_SESSION_ORIGIN=automation`. |

For server settings such as `CAIRN_PUBLIC_URL`, `CAIRN_SCHEMA` and `CAIRN_EMBEDDING_MODEL_DIR`, and the console's internal `CAIRN_API_URL`, see [deployment configuration](https://cunilab.github.io/cairn-memory/docs/technical/deployment/#environment).

### Troubleshoot

- **Agent cannot connect.** Run `cairn doctor`, check the selected config and device status, and rerun setup with a valid token if needed.
- **Project memory is missing.** Check that the checkout has `.cairn/project.json`, the teammate uses the same server, and they have run `cairn init`.
- **Exact search works but paraphrases miss.** Check server health and the embedding model directory. Full-text, entity and link retrieval remain available if the model is disabled.
- **Capture is delayed.** Check `.cairnignore`, hook stderr and the outbox. Administrators can inspect failed or quarantined jobs in **Activity**.
- **A device reports a fix.** Run `cairn fixes` to list available fixes and `cairn fixes apply [id]` to apply one by ID or try the pending fixes for the current checkout and device when no ID is given.

See [troubleshooting](https://cunilab.github.io/cairn-memory/docs/users/help/troubleshooting/) and the [FAQ](https://cunilab.github.io/cairn-memory/docs/users/help/faq/).

## Development

Start the Docker-based development stack with `./scripts/dev_up.sh`. Cairn is pre-1.0. Follow the [repository instructions](AGENTS.md) and the [contributing guide](https://cunilab.github.io/cairn-memory/docs/technical/contributing/) for workspace tests, acceptance smokes and docs checks. Use disposable databases for tests and read the migration rules before changing storage.

## Documentation

| If you want to… | Read |
| --- | --- |
| Connect your first agent and verify recall | [Quickstart](https://cunilab.github.io/cairn-memory/docs/users/) and [agent setup](https://cunilab.github.io/cairn-memory/docs/users/agents/) |
| Save, find and correct memories | [Daily use](https://cunilab.github.io/cairn-memory/docs/users/daily-use/) and [memory scopes](https://cunilab.github.io/cairn-memory/docs/users/memory/scopes/) |
| Look up commands, tools and record shapes | [CLI](https://cunilab.github.io/cairn-memory/docs/users/reference/cli/) and [MCP](https://cunilab.github.io/cairn-memory/docs/users/reference/mcp/) |
| Host Cairn or recover its data | [Deployment](https://cunilab.github.io/cairn-memory/docs/technical/deployment/) and [backup and restore](https://cunilab.github.io/cairn-memory/docs/technical/backups/) |
| Understand capture, retrieval or access | [Architecture](https://cunilab.github.io/cairn-memory/docs/technical/), [hooks](https://cunilab.github.io/cairn-memory/docs/technical/hooks/), [retrieval](https://cunilab.github.io/cairn-memory/docs/technical/retrieval/) and [authentication](https://cunilab.github.io/cairn-memory/docs/technical/security/) |
| Read benchmark methods and results | [Benchmarks](https://cunilab.github.io/cairn-memory/docs/technical/benchmarks/) |
| Contribute or follow a release | [Contributing](https://cunilab.github.io/cairn-memory/docs/technical/contributing/), [release process](https://cunilab.github.io/cairn-memory/docs/technical/release-process/) and [release notes](https://cunilab.github.io/cairn-memory/docs/users/releases/) |

[Documentation site](https://cunilab.github.io/cairn-memory/) · [Documentation source index](docs/README.md)

## Licence

Cairn Memory is licensed under the [Apache License 2.0](LICENSE). The project draws inspiration from [AgentMemory](https://github.com/rohitg00/agentmemory) and Graphify.
