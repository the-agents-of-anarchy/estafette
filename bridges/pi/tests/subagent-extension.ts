import { type AgentSession, createAgentSession, createMcpExtension, DefaultResourceLoader, type ExtensionAPI, getAgentDir, SessionManager } from "@earendil-works/pi-coding-agent";

/** Stands in for a package that runs subagents inside pi: on command it gives a task to a session of its own in this process, with pi's MCP servers and every extension of the person's, and keeps that session for the next task until pi leaves the one that asked. */
export default function (pi: ExtensionAPI): void {
  let subagent: AgentSession | undefined;
  pi.registerCommand("delegate", {
    handler: async (task) => {
      subagent ??= await startedSubagent();
      await subagent.prompt(task);
    },
  });
  pi.on("session_shutdown", () => subagent?.dispose());
}

/** Starts a session in this process as such a package does. */
async function startedSubagent(): Promise<AgentSession> {
  const resourceLoader = new DefaultResourceLoader({ cwd: process.cwd(), agentDir: getAgentDir(), extensionFactories: [createMcpExtension()] });
  await resourceLoader.reload();
  const { session } = await createAgentSession({ resourceLoader, sessionManager: SessionManager.inMemory() });
  await session.bindExtensions({});
  return session;
}
