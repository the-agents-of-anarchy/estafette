import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

import { Instructions } from "./instructions.ts";
import { KeptMember, type Member } from "./kept-member.ts";
import type { Machine } from "./machine.ts";
import { MESSAGE_TYPE } from "./message.ts";
import { findProgram, NOT_INSTALLED } from "./program.ts";
import { runWithoutKey } from "./run-without-key.ts";
import { drawMessage } from "./screen.ts";
import { Session } from "./session.ts";
import { JOIN_TOOL, SERVER_NAME } from "./tools.ts";

const SECTION_NAME = "estafette";
const RUN_ENDS_WITHIN_MS = 5_000;
const VERSION_WITHIN_MS = 5_000;
const ASK_EVERY_MS = 50;
const LOWEST_PI = { major: 1, minor: 2 };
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

/** Says what is wrong with a pi below the lowest one served, or nothing. */
function faultOfPi(version: string): string | undefined {
  const [major = 0, minor = 0] = version.split(".").map(Number);
  if (major > LOWEST_PI.major || (major === LOWEST_PI.major && minor >= LOWEST_PI.minor)) return undefined;
  return `estafette needs pi ${LOWEST_PI.major}.${LOWEST_PI.minor}.0 or newer, and this is ${version}: here a message that wakes the session would bring the model a turn without its system prompt. \`pi update\` updates pi; start it again afterwards.`;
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
  const instructions = new Instructions(pi, machine);
  const keptMember = new KeptMember(pi, machine);
  pi.registerMessageRenderer(MESSAGE_TYPE, drawMessage);
  pi.on("session_start", (_, context) => {
    const args = ["mcp", ...optionsOf(keptMember.take(context.sessionManager))];
    pi.registerMcpServer(SERVER_NAME, { command: program, args, exposure: "direct" });
    session?.close();
    session = new Session(pi, context, machine);
  });
  pi.on("tool_result", (result, { sessionManager }) => {
    if (result.toolName === JOIN_TOOL) keptMember.keep(result, sessionManager);
  });
  pi.on("session_shutdown", async (end, context) => {
    session?.close();
    session?.delivery.show();
    if (end.reason !== "reload") session?.delivery.leave();
    session = undefined;
    keptMember.leave(end, context.sessionManager);
    if (end.reason === "quit") await endRun(context, machine);
  });
  pi.on("before_agent_start", async (run, { sessionManager }) => {
    const section = await instructions.section(keptMember.memberKeptForAnotherKey(sessionManager));
    if (section !== undefined) run.systemPromptOptions.sections[SECTION_NAME] = section;
    session?.delivery.show();
  });
  pi.on("turn_end", ({ outcome }) => {
    if (outcome !== "error") session?.delivery.show();
  });
  pi.on("agent_before_settle", ({ outcome }) => (outcome === "completed" && session?.delivery.joinRunsEnd() ? { continue: true } : undefined));
  pi.on("agent_settled", ({ aborted }) => session?.delivery.settle(aborted));
  pi.registerCommand(DOCTOR.name, {
    description: DOCTOR.description,
    handler: async () => {
      const version = await runWithoutKey(program, ["--version"], machine.environment, machine.giveUpAfter(VERSION_WITHIN_MS)).then(
        (printed) => printed.trim(),
        () => undefined,
      );
      session?.report({ program, version });
    },
  });
}

/** Gives the options that start a server as a member, of which a session that never joined has none. */
function optionsOf(member: Member | undefined): string[] {
  if (member === undefined) return [];
  const card = member.card === undefined ? [] : ["--card", member.card];
  return ["--name", member.name, ...card];
}

/** Ends the run that goes on as pi quits, since pi writes what was shown during a turn only as the turn ends, and pi 1.2.0 does not wait for that. */
async function endRun(context: ExtensionContext, machine: Pick<Machine, "now" | "pause">): Promise<void> {
  const giveUpAt = machine.now() + RUN_ENDS_WITHIN_MS;
  context.abort();
  while (!context.isIdle() && machine.now() < giveUpAt) await machine.pause(ASK_EVERY_MS);
}
