import type { MessageRenderer } from "@earendil-works/pi-coding-agent";
import { Box, Text } from "@earendil-works/pi-tui";

import type { Message } from "./inbox.ts";

const CONTROL_CHARACTERS = /[^\P{Cc}\n\t]/gu;
const LINES_ABOVE_AND_BELOW = 1;
const DATE_AND_MINUTE_LENGTH = "2026-12-27T12:03".length;
const TIME_MARK_OF_ISO = "T";
const TIME_MARK_ON_SCREEN = " ";
const BACKGROUND_COLOUR = "customMessageBg";
const SENDER_COLOUR = "customMessageLabel";
const BODY_COLOUR = "customMessageText";

/** Draws a message with its sender above it, without the control characters by which it could draw elsewhere on the screen. */
export const drawMessage: MessageRenderer<Message> = ({ details }, { outputPad }, theme) => {
  if (details === undefined) return undefined;
  const sentAt = new Date(details.sent_at).toISOString().slice(0, DATE_AND_MINUTE_LENGTH).replace(TIME_MARK_OF_ISO, TIME_MARK_ON_SCREEN);
  const sender = `${details.from}, another agent, ${sentAt} UTC`;
  const box = new Box(outputPad, LINES_ABOVE_AND_BELOW, (line) => theme.bg(BACKGROUND_COLOUR, line));
  box.addChild(new Text(theme.fg(SENDER_COLOUR, theme.bold(sender)), 0, 0));
  box.addChild(new Text(theme.fg(BODY_COLOUR, details.body.replace(CONTROL_CHARACTERS, "")), 0, 0));
  return box;
};
