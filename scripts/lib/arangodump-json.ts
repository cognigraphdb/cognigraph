// serde_json checks every input token, even in a field that a later member
// replaces. Check those limits before JSON.parse loses the earlier spelling.
import { type Json, parseWithTypedNumbers } from "./pyjson";

// Keep any BOM as input to the parser, which rejects it outside a string.
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

function escapeEnd(text: string, slash: number) {
  if (text[slash + 1] !== "u") return slash + 1;
  const code = Number.parseInt(text.slice(slash + 2, slash + 6), 16);
  if (code >= 0xdc00 && code <= 0xdfff) throw new Error("Unpaired low surrogate");
  if (code >= 0xd800 && code <= 0xdbff) {
    const next = text.slice(slash + 6, slash + 12);
    if (!/^\\u[dD][c-fC-F][0-9a-fA-F]{2}$/.test(next)) throw new Error("Unpaired high surrogate");
    return slash + 11;
  }
  return slash + 5;
}

export function parseDumpJson(bytes: Uint8Array): Json {
  const text = decoder.decode(bytes);
  const number = /-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/y;
  let depth = 0;
  let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i] as string;
    if (quoted && ch === "\\") i = escapeEnd(text, i);
    else if (ch === '"') quoted = !quoted;
    else if (quoted) continue;
    else if (ch === "[" || ch === "{") {
      if (++depth >= 128) throw new Error("JSON nesting limit");
    } else if (ch === "]" || ch === "}") depth--;
    else if (ch === "-" || (ch >= "0" && ch <= "9")) {
      number.lastIndex = i;
      const token = number.exec(text)?.[0];
      if (!token || !Number.isFinite(Number(token))) throw new Error("Invalid JSON number");
      if (token.length >= 20 && !/[.eE]/.test(token)) {
        // Compare equal-length digits without constructing an arbitrary-size integer.
        const limit = token.startsWith("-") ? "-9223372036854775808" : "18446744073709551615";
        if (token.length > 20 || token > limit) throw new Error("Integer outside Native range");
      }
      i = number.lastIndex - 1;
    }
  }
  return parseWithTypedNumbers(text, "float");
}
