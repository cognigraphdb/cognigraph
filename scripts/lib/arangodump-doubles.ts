// Integer spellings of doubles outside the 64-bit integer range.
//
// ArangoDB keeps a number outside -2^63..2^64-1 as a double. Its JSON writer
// (velocypack Dumper::appendDouble) adds ".0" to a whole double below 2^64
// but passes larger ones to fpconv, a Grisu2 conversion without fallback.
// fpconv writes the digits followed by zeros while the decimal exponent is
// below the digit count plus seven, so 2^64 arrives as 18446744073709552000.
// Its digits are not always the shortest: 1e23 arrives as
// 99999999999999990000000. The CLI implements the same rule.

const M64 = (1n << 64n) - 1n;
const HIDDEN = 1n << 52n;
type Fp = { frac: bigint; exp: number };

/** Cached powers 10^-36, 10^-28, 10^-20 and 10^-12 of fpconv's table, entries 39 to 42 of 87. */
export const POWERS: readonly Fp[] = [
  { frac: 12259964326927110867n, exp: -183 },
  { frac: 18268770466636286478n, exp: -157 },
  { frac: 13611294676837538539n, exp: -130 },
  { frac: 10141204801825835212n, exp: -103 },
];
export const FIRST_INDEX = 39;

/** The shortest round-trip digits of a whole double, written without an exponent. */
function shortest(value: number): string {
  const [mantissa, power] = value.toExponential().split("e") as [string, string];
  const digits = mantissa.replace(".", "");
  return digits + "0".repeat(Math.max(0, Number(power) - digits.length + 1));
}

/**
 * Whether an integer token outside the 64-bit range names a double without
 * changing a value someone wrote: the double's exact value, its shortest
 * spelling, or the spelling the ArangoDB dumper writes for it.
 */
export function namesDouble(token: string): boolean {
  const magnitude = token.startsWith("-") ? token.slice(1) : token;
  if (!/^\d+$/.test(magnitude)) return false;
  const value = Number(magnitude);
  return (
    Number.isFinite(value) &&
    (BigInt(value).toString() === magnitude ||
      shortest(value) === magnitude ||
      dumperSpelling(value) === magnitude)
  );
}

/** fpconv's plain spelling of a whole double from 2^64 up to 10^25, or undefined. */
export function dumperSpelling(value: number): string | undefined {
  if (!(value >= 2 ** 64 && value < 1e25)) return;
  const result = grisu2(value);
  if (!result) return;
  const [digits, k] = result;
  if (k >= 0 && k + digits.length - 1 < digits.length + 7) return digits + "0".repeat(k);
}

function multiply(a: Fp, b: Fp): Fp {
  return { frac: (a.frac * b.frac + (1n << 63n)) >> 64n, exp: a.exp + b.exp + 64 };
}

function cachedPower(exp: number): [Fp, number] | undefined {
  const approx = Math.trunc(-(exp + 87) * 0.30102999566398114);
  let index = Math.trunc((approx + 348) / 8);
  for (;;) {
    const power = POWERS[index - FIRST_INDEX];
    if (!power) return;
    const current = exp + power.exp + 64;
    if (current < -60) index++;
    else if (current > -32) index--;
    else return [power, -348 + index * 8];
  }
}

export function grisu2(value: number): [string, number] | undefined {
  const view = new DataView(new ArrayBuffer(8));
  view.setFloat64(0, value);
  const bits = view.getBigUint64(0);
  const w: Fp = {
    frac: (bits & (HIDDEN - 1n)) + HIDDEN,
    exp: Number((bits >> 52n) & 0x7ffn) - 1075,
  };
  let upper: Fp = { frac: (w.frac << 1n) + 1n, exp: w.exp - 1 };
  while ((upper.frac & (HIDDEN << 1n)) === 0n)
    upper = { frac: upper.frac << 1n, exp: upper.exp - 1 };
  upper = { frac: upper.frac << 10n, exp: upper.exp - 10 };
  const shift = w.frac === HIDDEN ? 2 : 1;
  const lower: Fp = { frac: (w.frac << BigInt(shift)) - 1n, exp: w.exp - shift };
  lower.frac <<= BigInt(lower.exp - upper.exp);
  lower.exp = upper.exp;
  const found = cachedPower(upper.exp);
  if (!found) return;
  const [power, k] = found;
  const scaled = multiply({ frac: w.frac << 11n, exp: w.exp - 11 }, power);
  const high = multiply(upper, power);
  const low = multiply(lower, power);
  return digits(scaled, { ...high, frac: high.frac - 1n }, { ...low, frac: low.frac + 1n }, -k);
}

/** fpconv's digit generation and rounding, in its wrapping u64 arithmetic. */
function digits(w: Fp, upper: Fp, lower: Fp, k: number): [string, number] {
  const wfrac = (upper.frac - w.frac) & M64;
  let delta = (upper.frac - lower.frac) & M64;
  const shift = BigInt(-upper.exp);
  const one = 1n << shift;
  let part1 = upper.frac >> shift;
  let part2 = upper.frac & (one - 1n);
  const out: number[] = [];
  let kappa = 10;
  for (let divisor = 1_000_000_000n; kappa > 0; divisor /= 10n) {
    const digit = part1 / divisor;
    if (digit || out.length) out.push(Number(digit));
    part1 -= digit * divisor;
    kappa--;
    const rest = ((part1 << shift) + part2) & M64;
    if (rest <= delta) {
      round(out, delta, rest, (divisor << shift) & M64, wfrac);
      return [out.join(""), k + kappa];
    }
  }
  for (let unit = 10n; ; unit = (unit * 10n) & M64) {
    part2 = (part2 * 10n) & M64;
    delta = (delta * 10n) & M64;
    kappa--;
    const digit = part2 >> shift;
    if (digit || out.length) out.push(Number(digit));
    part2 &= one - 1n;
    if (part2 < delta) {
      round(out, delta, part2, one, (wfrac * unit) & M64);
      return [out.join(""), k + kappa];
    }
  }
}

function round(out: number[], delta: bigint, rest: bigint, kappa: bigint, frac: bigint) {
  while (
    rest < frac &&
    delta - rest >= kappa &&
    (rest + kappa < frac || frac - rest > rest + kappa - frac)
  ) {
    out[out.length - 1] = (out.at(-1) as number) - 1;
    rest += kappa;
  }
}
