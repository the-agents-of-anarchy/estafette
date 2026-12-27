const PREFIX = "mcp";
const SEPARATOR = "__";
const SEND = "send";

/** The name under which the extension registers estafette's server with pi. */
export const SERVER_NAME = "estafette";

/** What the names of the tools of estafette's server begin with, by which pi also names them as a group. */
export const NAMESPACE = `${PREFIX}${SEPARATOR}${SERVER_NAME}`;

/** The tool by which an agent takes its name. */
export const JOIN_TOOL = `${NAMESPACE}${SEPARATOR}join`;

/** The tool that answers a message. */
export const SEND_TOOL = `${NAMESPACE}${SEPARATOR}${SEND}`;

/** Tells whether a tool is the send tool of another MCP server. */
export function isSendToolOfAnotherServer(name: string): boolean {
  return name !== SEND_TOOL && name.startsWith(`${PREFIX}${SEPARATOR}`) && name.endsWith(`${SEPARATOR}${SEND}`);
}
