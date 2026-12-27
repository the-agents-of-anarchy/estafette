import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

import { faultOfPi, NOT_INSTALLED } from "./doctor.ts";
import { Instructions } from "./instructions.ts";
import type { Machine } from "./machine.ts";
import { MESSAGE_TYPE } from "./message.ts";
import { findProgram } from "./program.ts";
import { drawMessage } from "./screen.ts";
import { Session } from "./session.ts";

const SERVER_NAME = "estafette";
const SECTION_NAME = "estafette";
const RUN_ENDS_WITHIN_MS = 5_000;
const ASK_EVERY_MS = 50;
const DOCTOR = {
  name: "estafette",
  description: "Show whether messages from other agents reach this session, and what to do where they do not",
};

/** Ties estafette to pi: its tools, its messages and its doctor, or the one word on why it cannot. */
export function estafetteInPi(pi: ExtensionAPI, machine: Machine): void {
  const program = findProgram(machine.environment);
  const fault = faultOfPi(machine.piVersion);
  if (fault !== undefined) tellFault(pi, fault);
  else if (program === undefined) tellFault(pi, NOT_INSTALLED);
  else serve(pi, machine, program);
}

/** Tells what keeps estafette from pi, once at a session's start and whenever the doctor is asked. */
function tellFault(pi: ExtensionAPI, fault: string): void {
  pi.on("session_start", (_, { ui }) => ui.notify(fault, "warning"));
  pi.registerCommand(DOCTOR.name, {
    description: DOCTOR.description,
    handler: async (_, { ui }) => ui.notify(fault, "warning"),
  });
}

/** Serves each session of this pi with the program that was found. */
function serve(pi: ExtensionAPI, machine: Machine, program: string): void {
  let session: Session | undefined;
  const instructions = new Instructions(pi, SERVER_NAME, machine);
  pi.registerMcpServer(SERVER_NAME, { command: program, args: ["mcp"], exposure: "direct" });
  pi.registerMessageRenderer(MESSAGE_TYPE, drawMessage);
  pi.on("session_start", (_, context) => {
    session?.close();
    session = new Session(pi, context, machine);
  });
  pi.on("session_shutdown", async ({ reason }, context) => {
    session?.close();
    if (reason === "quit") await endRun(context, machine);
  });
  pi.on("before_agent_start", async (run) => {
    session?.delivery.runStarts();
    const section = await instructions.section();
    if (section !== undefined) run.systemPromptOptions.sections[SECTION_NAME] = section;
  });
  pi.on("context", ({ messages }) => session?.delivery.modelIsAsked(messages));
  pi.on("turn_end", ({ outcome }) => (outcome === "completed" && session?.delivery.wantsTurn ? { continue: true } : undefined));
  pi.on("agent_settled", ({ aborted }) => {
    if (aborted) session?.delivery.runIsInterrupted();
  });
  pi.on("session_compact", () => session?.delivery.wakeAnew());
  pi.on("session_compact_failed", () => session?.delivery.wakeAnew());
  pi.registerCommand(DOCTOR.name, {
    description: DOCTOR.description,
    handler: async () => {
      const { code, stdout } = await pi.exec(program, ["--version"]);
      session?.report({ program, version: code === 0 ? stdout.trim() : undefined });
    },
  });
}

/** Ends the run that goes on as pi quits, since pi writes what was shown during a turn only as the turn ends, and pi 1.2.0 does not wait for that. */
async function endRun(context: ExtensionContext, machine: Pick<Machine, "now" | "pause">): Promise<void> {
  const giveUpAt = machine.now() + RUN_ENDS_WITHIN_MS;
  context.abort();
  while (!context.isIdle() && machine.now() < giveUpAt) await machine.pause(ASK_EVERY_MS);
}
