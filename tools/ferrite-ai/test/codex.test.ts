import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { CodexHost, argumentsFor } from "../codex.js";
import type { SessionSpec, UpdateListener } from "../acp.js";

const spec: SessionSpec = {
  cwd: "/",
  options: {},
  systemPrompt: "Radio\noperator",
  mcpServers: [
    { name: "ferrite", command: "/bin/ferrite-ctl", args: ["mcp"], env: [] },
  ],
};

test("chat has no configured servers and radio approvals are scoped to Ferrite", () => {
  const chat = argumentsFor({ ...spec, mcpServers: [] });
  assert.ok(!chat.some((x) => x.includes("mcp_servers")));
  assert.ok(chat.includes("--ignore-user-config"));
  assert.ok(chat.includes("read-only"));
  assert.ok(
    argumentsFor(spec).some((x) =>
      x.startsWith(
        'mcp_servers.ferrite={default_tools_approval_mode="approve"',
      ),
    ),
  );
});

test("follow-up reuses MCP cwd and thread, with distinct tool cards", async () => {
  const bin = mkdtempSync(join(tmpdir(), "mock-ferrite-"));
  const path = process.env.PATH;
  const host = new CodexHost();
  try {
    process.env.PATH = bin + ":" + path;
    writeFileSync(
      join(bin, "codex"),
      `#!/bin/sh
cat >/dev/null
case "$*" in
  *"resume local-thread -"*) test -e first || exit 1 ;;
  *) test ! -e first || exit 1; touch first ;;
esac
echo '{"type":"thread.started","thread_id":"local-thread"}'
echo '{"type":"item.completed","item":{"id":"item_0","type":"mcp_tool_call","server":"ferrite","tool":"status","status":"completed","result":{"content":[{"type":"text","text":"ready"}]}}}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}'
echo '{"type":"turn.completed"}'
`,
      { mode: 0o700 },
    );
    const events: Parameters<UpdateListener>[0][] = [];
    const id = host.create(spec, (u) => events.push(u));
    await host.prompt(id, "first");
    await host.prompt(id, "again");
    const calls = events.filter((u) => u.sessionUpdate === "tool_call");
    assert.equal(calls.length, 2);
    assert.notEqual(calls[0].toolCallId, calls[1].toolCallId);
    assert.deepEqual(
      events.slice(0, 3).map((u) => u.sessionUpdate),
      ["tool_call", "tool_call_update", "agent_message_chunk"],
    );
  } finally {
    process.env.PATH = path;
    host.stop();
    rmSync(bin, { recursive: true, force: true });
  }
});
