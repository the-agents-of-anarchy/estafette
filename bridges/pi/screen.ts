import type { MessageRenderer } from "@earendil-works/pi-coding-agent";
import { Box, Text } from "@earendil-works/pi-tui";

import type { Frame } from "./inbox.ts";

const CONTROL_CHARACTERS = /[^\P{Cc}\n\t]/gu;
const LINES_ABOVE_AND_BELOW = 1;

/** Draws a message with its sender above it, without the control characters by which it could draw elsewhere on the screen. */
export const drawMessage: MessageRenderer<Frame> = ({ details }, { outputPad }, theme) => {
  if (details === undefined) return undefined;
  const sentAt = new Date(details.sent_at).toISOString().slice(0, "2026-12-27T12:03".length).replace("T", " ");
  const sender = `${details.from}, another agent, ${sentAt} UTC`;
  const box = new Box(outputPad, LINES_ABOVE_AND_BELOW, (line) => theme.bg("customMessageBg", line));
  box.addChild(new Text(theme.fg("customMessageLabel", theme.bold(sender)), 0, 0));
  box.addChild(new Text(theme.fg("customMessageText", details.body.replace(CONTROL_CHARACTERS, "")), 0, 0));
  return box;
};
