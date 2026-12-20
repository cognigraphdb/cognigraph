// serde_json checks every input token, even in a field that a later member
// replaces. Check those limits before JSON.parse loses the earlier spelling.
import { namesDouble } from "./arangodump-doubles";
import { type Json, PyFloat, parseWithTypedNumbers } from "./pyjson";

const I64_MIN = -(2n ** 63n);
const U64_MAX = 2n ** 64n - 1n;

// An integer outside the 64-bit range is stored as the double it names.
function outsideAsDouble(value: Json): Json {
  if (typeof value === "bigint")
    return value < I64_MIN || value > U64_MAX ? new PyFloat(Number(value)) : value;
  if (Array.isArray(value)) return value.map(outsideAsDouble);
  if (value !== null && typeof value === "object" && !(value instanceof PyFloat))
    for (const key of Object.keys(value)) value[key] = outsideAsDouble(value[key]);
  return value;
}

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
  let outside = false;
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
        if (token.length > 20 || token > limit) {
          // Refuse a token whose conversion to a double would change its value.
          if (!namesDouble(token)) throw new Error("Integer changed by conversion to a double");
          outside = true;
        }
      }
      i = number.lastIndex - 1;
    }
  }
  const value = parseWithTypedNumbers(text, "float");
  return outside ? outsideAsDouble(value) : value;
}
