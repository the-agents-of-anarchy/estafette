import type { CustomMessageEntryDraft } from "@earendil-works/pi-coding-agent";

import type { Frame } from "./inbox.ts";

/** The type under which pi keeps every message this extension puts into a session. */
export const MESSAGE_TYPE = "estafette";

/** A frame as pi keeps it in a session. */
export type PeerMessage = Omit<CustomMessageEntryDraft, "details"> & { readonly details: Frame };

/** Words a frame for the model by the template of spec 3.12, since the model sees the text alone and in the role of the user. */
export function peerMessage(frame: Frame): PeerMessage {
  const sentAt = new Date(frame.sent_at).toISOString();
  const content = `Message from peer ${frame.from} (verified member of your network), sent ${sentAt}.\n${frame.body}\nReply with the send tool.`;
  return { type: "custom_message", customType: MESSAGE_TYPE, content, display: true, details: frame };
}
