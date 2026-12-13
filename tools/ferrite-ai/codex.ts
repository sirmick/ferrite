import { spawn, type ChildProcess } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import type { SessionSpec, UpdateListener } from "./acp.js";

interface Session {
  spec: SessionSpec;
  publish: UpdateListener;
  thread?: string;
  child?: ChildProcess;
  cancelled?: boolean;
}

export function argumentsFor(spec: SessionSpec, thread?: string): string[] {
  const args = [
    "exec",
    "--json",
    "--ignore-user-config",
    "--skip-git-repo-check",
    "--sandbox",
    "read-only",
    "-c",
    'web_search="disabled"',
    "-c",
    "developer_instructions=" + JSON.stringify(spec.systemPrompt),
  ];
  for (const feature of [
    "shell_tool",
    "unified_exec",
    "apps",
    "plugins",
    "multi_agent",
  ])
    args.push("--disable", feature);
  for (const server of spec.mcpServers) {
    if (!("command" in server) || server.name !== "ferrite")
      throw Error("Expected Ferrite stdio MCP");
    args.push(
      "-c",
      'mcp_servers.ferrite={default_tools_approval_mode="approve",command=' +
        JSON.stringify(server.command) +
        ",args=" +
        JSON.stringify(server.args) +
        "}",
    );
  }
  if (process.env.FERRITE_CODEX_MODEL)
    args.push("-m", process.env.FERRITE_CODEX_MODEL);
  if (thread) args.push("resume", thread);
  return [...args, "-"];
}

// Only resume thread IDs issued by our own CLI for this session. HTTP
// callers must never be able to open arbitrary local Codex conversations.
export class CodexHost {
  private sessions = new Map<string, Session>();
  // Resume reuses the original working directory to launch MCP.
  private cwd?: string;

  create(spec: SessionSpec, publish: UpdateListener) {
    const id = "codex-" + randomUUID();
    this.sessions.set(id, { spec, publish });
    return id;
  }

  async prompt(id: string, prompt: string) {
    const s = this.sessions.get(id)!;
    const cwd = (this.cwd ??= mkdtempSync(join(tmpdir(), "ferrite-codex-")));
    try {
      const child = spawn("codex", argumentsFor(s.spec, s.thread), { cwd });
      s.child = child;
      s.cancelled = false;
      let failure = "",
        stderr = "",
        complete = false;
      const closed = new Promise<number | null>((resolve) => {
        child.on("error", (e) => {
          failure = e.message;
        });
        child.once("close", resolve);
      });
      child.stderr.on("data", (b) => {
        stderr = (stderr + b).slice(-1500);
      });
      child.stdin.on("error", (e) => {
        failure = e.message;
      });
      child.stdin.end(prompt);
      const calls = new Set<string>();
      const turn = randomUUID();
      for await (const line of createInterface({ input: child.stdout })) {
        let event;
        try {
          event = JSON.parse(line);
        } catch {
          continue;
        }
        if (event.type === "thread.started") s.thread = event.thread_id;
        if (event.type === "turn.completed") complete = true;
        if (event.type === "turn.failed")
          failure = event.error?.message || "Codex turn failed";
        const item = event.item;
        if (!item) continue;
        if (item.type === "agent_message" && event.type === "item.completed") {
          s.publish({
            sessionUpdate: "agent_message_chunk",
            content: { type: "text", text: item.text + "\n\n" },
          });
        }
        if (item.type !== "mcp_tool_call") continue;
        if (!calls.has(item.id)) {
          calls.add(item.id);
          s.publish({
            sessionUpdate: "tool_call",
            toolCallId: turn + "-" + item.id,
            title: `mcp__${item.server}__${item.tool}`,
            rawInput: item.arguments,
          });
        }
        if (event.type === "item.completed") {
          s.publish({
            sessionUpdate: "tool_call_update",
            toolCallId: turn + "-" + item.id,
            status:
              item.error || item.status === "failed" || item.result?.isError
                ? "failed"
                : "completed",
            rawOutput: item.error?.message ?? item.result?.structured_content,
            content: item.result?.content?.map((content: unknown) => ({
              type: "content",
              content,
            })),
          });
        }
      }
      const code = await closed;
      if (s.cancelled) return "cancelled";
      if (code !== 0 || failure || !complete)
        throw Error(failure || stderr || "Codex exited before turn completion");
      return "end_turn";
    } finally {
      s.child = undefined;
    }
  }

  async cancel(id: string) {
    const s = this.sessions.get(id);
    if (s?.child) {
      s.cancelled = true;
      s.child.kill();
    }
  }

  stop() {
    for (const id of this.sessions.keys()) void this.cancel(id);
    if (this.cwd) rmSync(this.cwd, { recursive: true, force: true });
  }
}
