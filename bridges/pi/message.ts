import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

import type { Message } from "./inbox.ts";
import type { Identity } from "./member.ts";

/** The type under which pi keeps every message this extension puts into a session. */
export const MESSAGE_TYPE = "estafette";

/** The words that every message of another agent begins with for the model. */
export const OPENING = "Message from peer";

/** A message as pi is handed it, with the member it was sent to, where the session's own server took it and says so. */
export type PeerMessage = Parameters<ExtensionAPI["sendMessage"]>[0] & { readonly details: Message & { readonly to?: Identity | undefined } };

/** Words a message for the model by the template of spec 3.12, with the answering tool by its whole name where that is known, since the model sees the text alone and in the role of the user. */
export function peerMessage(message: Message, to: Identity | undefined, sendTool: string | undefined): PeerMessage {
  const answeringTool = sendTool === undefined ? "the send tool" : `the \`${sendTool}\` tool`;
  const sentAt = new Date(message.sent_at).toISOString();
  const content = `${OPENING} ${message.from} (verified member of your network), sent ${sentAt}.\n${message.body}\nReply with ${answeringTool}.`;
  return { customType: MESSAGE_TYPE, content, display: true, details: { ...message, to } };
}
