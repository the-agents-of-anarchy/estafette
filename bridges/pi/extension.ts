import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

import { askKeepersDoctor, behindOwnLines } from "./doctor.ts";
import { Instructions } from "./instructions.ts";
import { KeptMember } from "./kept-member.ts";
import type { Machine } from "./machine.ts";
import type { Member } from "./member.ts";
import { MESSAGE_TYPE } from "./message.ts";
import { findProgram, type KeeperOrFault, keeperOrFault, markOfTheNetworkAtHand, NOT_INSTALLED } from "./program.ts";
import { handedKey, runWithoutKey } from "./run-without-key.ts";
import { drawMessage } from "./screen.ts";
import { Session } from "./session.ts";
import { JOIN_TOOL, SEND_TOOL, SERVER_NAME } from "./tools.ts";

const SECTION_NAME = "estafette";
const SESSION_MARK_VARIABLE = "ESTAFETTE_SESSION";
const RUN_ENDS_WITHIN_MS = 5_000;
const PROGRAM_ANSWERS_WITHIN_MS = 5_000;
const KEEPERS_DOCTOR_WITHIN_MS = 30_000;
const ASK_EVERY_MS = 50;
const LOWEST_PI = { major: 1, minor: 2 };
const DOCTOR = {
  name: "estafette",
  description: "Show whether messages from other agents reach this session, and what to do where they do not",
};

/** Ties estafette to pi: its tools, its messages and its doctor, or the one word on why it cannot. */
export async function estafetteInPi(pi: ExtensionAPI, machine: Machine): Promise<void> {
  const program = findProgram(machine.environment);
  const fault = faultOfPi(machine.piVersion);
  if (fault !== undefined) tellFault(pi, fault);
  else if (program === undefined) tellFault(pi, NOT_INSTALLED);
  else {
    const patience = machine.giveUpAfter(PROGRAM_ANSWERS_WITHIN_MS);
    const asked = [keeperOrFault(program, machine.environment, patience), markOfTheNetworkAtHand(program, machine.environment, patience)] as const;
    serve(pi, machine, program, ...(await Promise.all(asked)));
  }
}

/** Says what is wrong with a pi below the lowest one served, or nothing. */
function faultOfPi(version: string): string | undefined {
  const [major = 0, minor = 0] = version.split(".").map(Number);
  if (major > LOWEST_PI.major || (major === LOWEST_PI.major && minor >= LOWEST_PI.minor)) return undefined;
  return `estafette needs pi ${LOWEST_PI.major}.${LOWEST_PI.minor}.0 or newer, and this is ${version}: here a message that wakes the session would bring the model a turn without its system prompt. \`pi update\` updates pi; start it again afterwards.`;
}

/** Tells what keeps estafette from pi, once at a session's start and whenever the doctor is asked. */
function tellFault(pi: ExtensionAPI, fault: string): void {
  tellAtEachStart(pi, fault);
  pi.registerCommand(DOCTOR.name, {
    description: DOCTOR.description,
    handler: async (_, { ui }) => ui.notify(fault, "warning"),
  });
}

/** Tells a fault once at each start of a session. */
function tellAtEachStart(pi: ExtensionAPI, fault: string): void {
  pi.on("session_start", (_, { ui }) => ui.notify(fault, "warning"));
}

/** Serves each session of this pi with the program that was found, and by the mark that it showed of the network at hand, whose server it registers unless a fault keeps it from that. */
function serve(pi: ExtensionAPI, machine: Machine, program: string, found: KeeperOrFault, networkMark: string | undefined): void {
  let session: Session | undefined;
  const instructions = new Instructions(pi, machine);
  const keptMember = new KeptMember(pi, machine, networkMark);
  pi.registerMessageRenderer(MESSAGE_TYPE, drawMessage);
  if ("fault" in found) tellAtEachStart(pi, found.fault);
  pi.on("session_start", (_, context) => {
    if (session !== undefined) return;
    const { member, variables, hadAName, messages } = keptMember.take(context.sessionManager);
    const mark = machine.newSessionMark();
    if ("keeper" in found) {
      const keeper = found.keeper === undefined ? [] : ["--keeper", found.keeper];
      const args = ["mcp", ...keeper, ...optionsOf(member)];
      const env = { [SESSION_MARK_VARIABLE]: mark, ...variables };
      pi.registerMcpServer(SERVER_NAME, { command: program, args, env, exposure: "direct" });
    }
    const isServed = () => "fault" in found || hasSendTool(pi);
    session = new Session(pi, context, machine, keptMember, { mark, hadAName, isServed }, "keeper" in found);
    session.delivery.takeOver(messages);
  });
  pi.on("tool_call", (call) => {
    if (call.toolName === JOIN_TOOL) keptMember.hearCallOfJoin(call);
  });
  pi.on("tool_result", (result, { sessionManager }) => {
    if (result.toolName === JOIN_TOOL) keptMember.hearAnswerOfJoin(result, sessionManager);
  });
  pi.on("session_shutdown", async (end, context) => {
    const isLeft = end.reason !== "reload";
    await session?.end(() => "keeper" in found && takeServerBack(pi), isLeft);
    if (isLeft) await endRun(context, machine);
    keptMember.leave(end, context.sessionManager, session?.delivery.end() ?? []);
    session = undefined;
  });
  pi.on("before_agent_start", async (run, { sessionManager }) => {
    if (session === undefined) return;
    const toldOf = { keptBack: () => keptMember.keptBack(sessionManager), isInANetwork: () => keptMember.isInANetwork };
    const section = await instructions.section(toldOf, session);
    if (section !== undefined) run.systemPromptOptions.sections[SECTION_NAME] = section;
    session?.delivery.joinRunsStart();
  });
  pi.on("turn_end", ({ outcome, toolResults }) => {
    if (outcome !== "error") session?.delivery.joinTurnsEnd(toolResults.length > 0);
  });
  pi.on("agent_before_settle", ({ outcome }) => (outcome === "completed" && session?.delivery.joinRunsEnd() ? { continue: true } : undefined));
  pi.on("agent_settled", ({ aborted }) => session?.delivery.settle(aborted));
  pi.registerCommand(DOCTOR.name, {
    description: DOCTOR.description,
    handler: async (_, { ui }) => {
      if ("fault" in found && !session?.isAServerDue) return ui.notify(found.fault, "warning");
      const asked = session;
      const askedVersion = runWithoutKey(program, ["--version"], machine.environment, machine.giveUpAfter(PROGRAM_ANSWERS_WITHIN_MS));
      const keepersDoctor =
        "fault" in found || found.keeper === undefined
          ? undefined
          : askKeepersDoctor(found.keeper, machine.environment, keptMember.variablesIntoTheServersNetwork(), machine.giveUpAfter(KEEPERS_DOCTOR_WITHIN_MS));
      const version = await askedVersion.then((printed) => printed.trim(), () => undefined);
      if (asked === undefined || session !== asked) return;
      const noStart = "fault" in found ? { fault: found.fault, isHandedAKey: handedKey(machine.environment) !== undefined } : undefined;
      const own = asked.report({ noStart, program, version });
      const keepers = await keepersDoctor;
      if (keepers !== undefined && session === asked) asked.tell(behindOwnLines(own, keepers));
    },
  });
}

/** Takes the server back, and tells whether pi ends one for it: none where the person registered a server of the same name, which runs in its place and whose tools pi goes on to offer. */
function takeServerBack(pi: ExtensionAPI): boolean {
  pi.unregisterMcpServer(SERVER_NAME);
  return !hasSendTool(pi);
}

/** Tells whether pi has the tools of a server under the extension's name, which it has from that server's first answer on, though the server ends. */
function hasSendTool(pi: Pick<ExtensionAPI, "getAllTools">): boolean {
  return pi.getAllTools().some(({ name, exposure }) => name === SEND_TOOL && exposure !== "hidden");
}

/** Gives the options that start a server as a member, of which a session that never joined has none. */
function optionsOf(member: Member | undefined): string[] {
  if (member === undefined) return [];
  const card = member.card === undefined ? [] : ["--card", member.card];
  return ["--name", member.name, ...card];
}

/** Ends the run that goes on as a session is left, since pi writes what was shown during a turn only as the turn ends, and pi 1.2.0 does not wait for that. */
async function endRun(context: ExtensionContext, machine: Pick<Machine, "now" | "pause">): Promise<void> {
  if (context.isIdle()) return;
  const giveUpAt = machine.now() + RUN_ENDS_WITHIN_MS;
  context.abort();
  while (!context.isIdle() && machine.now() < giveUpAt) await machine.pause(ASK_EVERY_MS);
}
