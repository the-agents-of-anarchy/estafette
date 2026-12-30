const HOW_TO_INSTALL =
  "the line that installs it is `curl -fsSL https://raw.githubusercontent.com/the-agents-of-anarchy/estafette/main/install.sh | sh`, and `/reload` must follow it.";

/** What a person is told of a program that takes no keeper. */
export const OLDER_THAN_THE_EXTENSION = `estafette is installed but older than this extension, which is made for a newer one; ${HOW_TO_INSTALL}`;

/** What a person who handed a key to pi is told of a program that would pass over it. */
export const OLDER_THAN_HANDED_KEYS = `estafette is installed but older than handed keys: it would pass over the key in \`ESTAFETTE_KEY\` and make this session another member, so this extension did not start it. A newer one is needed; ${HOW_TO_INSTALL}`;

/** What a person who handed a key to pi is told of a program that gives no help. */
export const UNKNOWN_TO_TAKE_A_KEY = `estafette gave no answer to \`estafette help mcp\`: it may be older than handed keys, pass over the key in \`ESTAFETTE_KEY\` and make this session another member, so this extension did not start it. \`/reload\` asks it again; where that does not help, ${HOW_TO_INSTALL}`;

/** What a person with this home is told where no keeper stands beside the program. */
export function noKeeper({ home }: { readonly home: string }): string {
  return `no estafette-keeper can be run at ${home}/.local/bin/estafette-keeper, beside estafette; ${HOW_TO_INSTALL}`;
}
