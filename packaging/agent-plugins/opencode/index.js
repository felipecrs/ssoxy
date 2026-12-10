// The ssoxy plugin for opencode, generated from felipecrs/ssoxy (packaging/agent-plugins).
// One default export serves both generations, as opencode's migration guide describes
// (https://opencode.ai/docs/build/plugins/migrate-v1/): v2 reads `id` and `setup()`, v1 calls
// `server()`. Each part stops a call to the host's own `webfetch` (or `websearch`) that
// `ssoxy hook pre-tool-use` says ssoxy should take, adds the `ssoxy web mcp` server, and offers
// the plugin's skills. It fails open: if ssoxy is missing, slow or broken, the call goes through.
import { spawnSync } from "node:child_process"
import { existsSync } from "node:fs"
import path from "node:path"
import { fileURLToPath } from "node:url"

const HOOK = ["hook", "pre-tool-use", "--host", "opencode"] // ssoxy args
const MCP = ["web", "mcp"] // ssoxy args
// A copy of the plugin's skills/: opencode installs only this folder of the repository.
const SKILLS = path.join(path.dirname(fileURLToPath(import.meta.url)), "skills")

// The tools the hook may stop: asking ssoxy for any other would start a process for nothing.
const TOOLS = new Set(["webfetch", "websearch", "web_fetch", "web_search", "fetch_webpage"])

// The reason to give the agent when ssoxy says to stop the call, else nothing.
function denial(tool, input, sessionID) {
  if (!TOOLS.has(String(tool).toLowerCase())) return undefined
  try {
    const run = spawnSync("ssoxy", HOOK, {
      input: JSON.stringify({ tool_name: tool, tool_input: input, session_id: sessionID }),
      encoding: "utf8",
      timeout: 10_000,
      windowsHide: true,
    })
    if (run.status !== 0 || !run.stdout) return undefined
    const answer = JSON.parse(run.stdout)
    return answer.permissionDecision === "deny" ? answer.permissionDecisionReason : undefined
  } catch {
    return undefined
  }
}

const local = { type: "local", command: ["ssoxy", ...MCP] }

export default {
  // opencode 2
  id: "felipecrs.ssoxy",
  async setup(ctx) {
    await ctx.tool.hook("execute.before", (event) => {
      const reason = denial(event.tool, event.input, event.sessionID)
      if (reason) throw new Error(reason)
    })
    await ctx.mcp.transform((editor) => editor.set("ssoxy", local))
  },
  // opencode 1
  async server() {
    return {
      "tool.execute.before": async (input, output) => {
        const reason = denial(input.tool, output.args, input.sessionID)
        if (reason) throw new Error(reason)
      },
      config: async (config) => {
        config.mcp = { ...config.mcp, ssoxy: { ...local, enabled: true } }
        if (existsSync(SKILLS)) {
          config.skills = { ...config.skills, paths: [...(config.skills?.paths ?? []), SKILLS] }
        }
      },
    }
  },
}
