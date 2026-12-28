/** What the model reads of a conversation that joined by its card file, in a pi that was started with a key. */
export function toldOfACardFilesConversation(name: string, card?: string): string {
  const withTheCard = card === undefined ? "" : ` and the card \`${card}\``;
  return `This conversation was \`${name}\`, by the key of its card, and this pi was started with a key in \`ESTAFETTE_KEY\`; call \`join\` with the name \`${name}\`${withTheCard} only if the user or your own records say that this key is \`${name}\`'s; else do not call \`join\` or \`send\` here, and ask the user to start it without that variable.`;
}

/** What the model reads of a conversation that was ben's by a key that pi was not started with. */
export const TOLD_OF_ANOTHER_KEY =
  "This conversation was `ben`, by a key that this pi was not started with; do not call `join` or `send` here, since it would come from another member; ask the user to start it again the way it was started before.";
