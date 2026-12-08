// Shared helpers for scripts that build the server with Cargo.

/** The server executable Cargo reported in its JSON messages, one per line. */
export function serverExecutable(messages: string): string {
  const paths: string[] = [];
  for (const line of messages.split("\n")) {
    if (!line.trim()) continue;
    const item = JSON.parse(line) as {
      reason?: string;
      executable?: string | null;
      target?: { name?: string };
    };
    if (
      item.reason === "compiler-artifact" &&
      item.executable &&
      item.target?.name === "cognigraph-server"
    ) {
      paths.push(item.executable);
    }
  }
  if (paths.length !== 1 || !paths[0]) {
    throw new Error("Cargo did not report exactly one server executable");
  }
  return paths[0];
}

/** The Cargo arguments that build one server edition. */
export function serverBuild(edition: string, release: boolean): string[] {
  const command = [
    "cargo",
    "build",
    "--locked",
    ...(release ? ["--release"] : []),
    "--no-default-features",
    "-p",
    "cognigraph-server",
    "--message-format=json-render-diagnostics",
  ];
  if (edition === "enterprise") command.push("--features", "enterprise");
  return command;
}
