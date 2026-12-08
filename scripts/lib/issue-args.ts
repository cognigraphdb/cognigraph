// The ticket tool's command line, read as Python's argparse read it: the same
// usage lines, messages and exit status 2. Abbreviated option names and short
// option clusters are refused rather than expanded.
import { repr } from "./pystd";

export type NewArgs = { title: string; priority: string; area: string };

const PROG = "issue.ts";
const COMMANDS = ["check", "next", "new"];
const PRIORITIES = ["P0", "P1", "P2", "P3"];
const TOP_USAGE = `usage: ${PROG} [-h] {check,next,new} ...`;
const NEW_USAGE = `usage: ${PROG} new [-h] [--priority {P0,P1,P2,P3}] [--area AREA] title`;
const HELP_LINE = "show this help message and exit";

export class UsageError extends Error {
  constructor(
    readonly usage: string,
    readonly prog: string,
    message: string,
  ) {
    super(message);
  }
}

export type Command = { cmd: "check" | "next" } | ({ cmd: "new" } & NewArgs);

// argparse's test for an argument that is an option string.
function looksOptional(arg: string, options: string[]): boolean {
  if (!arg.startsWith("-")) return false;
  if (options.includes(arg)) return true;
  if (arg.length === 1) return false;
  if (arg.includes("=") && options.includes(arg.slice(0, arg.indexOf("=")))) return true;
  if (/^-\p{Nd}+$|^-\p{Nd}*\.\p{Nd}+$/u.test(arg)) return false;
  if (arg.includes(" ")) return false;
  return true;
}

/** argparse's pattern letters: O an option, A an argument, - the first "--". */
function pattern(args: string[], options: string[]): string {
  let letters = "";
  let rest = false;
  for (const arg of args) {
    if (rest) letters += "A";
    else if (arg === "--") {
      letters += "-";
      rest = true;
    } else letters += looksOptional(arg, options) ? "O" : "A";
  }
  return letters;
}

function help(text: string): never {
  process.stdout.write(text);
  process.exit(0);
}

function helpOption(arg: string, usage: string, prog: string, text: string) {
  const equals = arg.indexOf("=");
  if (equals >= 0) {
    throw new UsageError(
      usage,
      prog,
      `argument -h/--help: ignored explicit argument ${repr(arg.slice(equals + 1))}`,
    );
  }
  help(text);
}

const TOP_HELP = `${TOP_USAGE}

Allocate and check CogniGraph issue records in the private records repository
checked out at docs/private/.

positional arguments:
  {check,next,new}

options:
  -h, --help        ${HELP_LINE}
`;
const commandHelp = (cmd: string) =>
  `usage: ${PROG} ${cmd} [-h]\n\noptions:\n  -h, --help  ${HELP_LINE}\n`;
const NEW_HELP = `${NEW_USAGE}

positional arguments:
  title

options:
  -h, --help            ${HELP_LINE}
  --priority {P0,P1,P2,P3}
  --area AREA
`;

export function parseArgs(argv: string[]): Command {
  const extras: string[] = [];
  const letters = pattern(argv, ["-h", "--help"]);
  let found: { cmd: string; rest: string[] } | undefined;
  for (let i = 0; i < argv.length && !found; i++) {
    const match = /^-*A/.exec(letters.slice(i));
    if (match) {
      const args = argv.slice(i);
      if (letters[i] === "-") args.splice(args.indexOf("--"), 1);
      found = { cmd: args[0] as string, rest: args.slice(1) };
    } else if (letters[i] === "O" && /^(-h|--help)(=|$)/.test(argv[i] as string)) {
      helpOption(argv[i] as string, TOP_USAGE, PROG, TOP_HELP);
    } else {
      extras.push(argv[i] as string);
    }
  }
  if (!found) {
    throw new UsageError(TOP_USAGE, PROG, "the following arguments are required: cmd");
  }
  if (!COMMANDS.includes(found.cmd)) {
    const choices = COMMANDS.map((choice) => repr(choice)).join(", ");
    throw new UsageError(
      TOP_USAGE,
      PROG,
      `argument cmd: invalid choice: ${repr(found.cmd)} (choose from ${choices})`,
    );
  }
  const command =
    found.cmd === "new" ? parseNew(found.rest, extras) : parsePlain(found.cmd, found.rest, extras);
  if (extras.length) {
    throw new UsageError(TOP_USAGE, PROG, `unrecognized arguments: ${extras.join(" ")}`);
  }
  return command;
}

function parsePlain(cmd: string, argv: string[], extras: string[]): Command {
  const letters = pattern(argv, ["-h", "--help"]);
  argv.forEach((arg, i) => {
    if (letters[i] === "O" && /^(-h|--help)(=|$)/.test(arg)) {
      helpOption(arg, `usage: ${PROG} ${cmd} [-h]`, `${PROG} ${cmd}`, commandHelp(cmd));
    } else extras.push(arg);
  });
  return { cmd: cmd as "check" | "next" };
}

function parseNew(argv: string[], extras: string[]): Command {
  const prog = `${PROG} new`;
  const options = ["-h", "--help", "--priority", "--area"];
  const letters = pattern(argv, options);
  const values: Record<string, string> = { "--priority": "P2", "--area": "Unassigned" };
  let title: string | undefined;
  let i = 0;
  while (i < argv.length) {
    const arg = argv[i] as string;
    if (letters[i] === "O") {
      const equals = arg.indexOf("=");
      const name = equals >= 0 && !options.includes(arg) ? arg.slice(0, equals) : arg;
      if (!options.includes(name)) {
        extras.push(arg);
        i++;
        continue;
      }
      if (name === "-h" || name === "--help") {
        helpOption(arg, NEW_USAGE, prog, NEW_HELP);
      }
      let value: string;
      if (arg !== name) {
        value = arg.slice(equals + 1);
        i++;
      } else if (letters[i + 1] === "A") {
        value = argv[i + 1] as string;
        i += 2;
      } else {
        throw new UsageError(NEW_USAGE, prog, `argument ${name}: expected one argument`);
      }
      if (name === "--priority" && !PRIORITIES.includes(value)) {
        const choices = PRIORITIES.map((choice) => repr(choice)).join(", ");
        throw new UsageError(
          NEW_USAGE,
          prog,
          `argument --priority: invalid choice: ${repr(value)} (choose from ${choices})`,
        );
      }
      values[name] = value;
      continue;
    }
    // The title takes one argument with any "--" marker beside it.
    const match = title === undefined ? /^-*A-*/.exec(letters.slice(i)) : null;
    if (match) {
      const span = argv.slice(i, i + match[0].length);
      if (match[0].includes("-")) span.splice(span.indexOf("--"), 1);
      title = span[0] as string;
      i += match[0].length;
      continue;
    }
    extras.push(arg);
    i++;
  }
  if (title === undefined) {
    throw new UsageError(NEW_USAGE, prog, "the following arguments are required: title");
  }
  return {
    cmd: "new",
    title,
    priority: values["--priority"] as string,
    area: values["--area"] as string,
  };
}
