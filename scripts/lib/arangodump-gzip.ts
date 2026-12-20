// The standard gunzip stream accepts padding and may discard all output in
// a buffer if the trailer fails. Native instead consumes each completed row
// before checking the trailer, then requires another member or EOF.
//
// zlib drops the output of a write that fails. For damaged deflate data,
// hand on what the bytes before the damaged byte decode to, whatever the
// compression level or write size: a shadow inflater one write behind
// replays the failing write one byte at a time. The CLI does the same.
import { crc32, createInflateRaw, type InflateRaw } from "node:zlib";

function corrupt(message: string, code = "Z_DATA_ERROR"): never {
  throw Object.assign(new Error(message), { code });
}

// Return undefined for incomplete headers. Match flate2's limit per
// zero-terminated field (the optional extra field has a u16 length).
function headerLength(data: Buffer): number | undefined {
  if (data.length < 10) return;
  const flags = data[3] as number;
  if (data.readUInt16LE(0) !== 0x8b1f || data[2] !== 8 || (flags & 0xe0) !== 0)
    corrupt("Invalid gzip header");
  let offset = 10;
  if (flags & 4) {
    if (data.length < 12) return;
    offset += 2 + data.readUInt16LE(10);
    if (data.length < offset) return;
  }
  for (const field of [8, 16]) {
    if (!(flags & field)) continue;
    const end = data.indexOf(0, offset);
    if ((end < 0 ? data.length : end) - offset > 65535) corrupt("Invalid gzip header field");
    if (end < 0) return;
    offset = end + 1;
  }
  if (flags & 2) {
    if (data.length < offset + 2) return;
    if (data.readUInt16LE(offset) !== (crc32(data.subarray(0, offset)) & 65535))
      corrupt("Invalid gzip header checksum");
    offset += 2;
  }
  return offset;
}

/** Write to an inflater; resolve to the error if this write fails. */
function write(inflater: InflateRaw, part: Buffer): Promise<Error | undefined> {
  return new Promise((resolve) => {
    inflater.once("error", resolve);
    inflater.write(part, (error) => {
      inflater.off("error", resolve);
      resolve(error ?? undefined);
    });
  });
}

export async function* gzipMembers(source: AsyncIterable<Buffer>): AsyncGenerator<Buffer> {
  const input = source[Symbol.asyncIterator]();
  let pending: Buffer = Buffer.alloc(0);
  const fill = async () => {
    const next = await input.next();
    if (next.done) corrupt("Incomplete gzip member", "Z_BUF_ERROR");
    pending = pending.length ? Buffer.concat([pending, next.value]) : next.value;
  };

  for (;;) {
    let header = headerLength(pending);
    while (header === undefined) {
      await fill();
      header = headerLength(pending);
    }
    pending = pending.subarray(header);
    const inflater = createInflateRaw();
    const shadow = createInflateRaw();
    const output: Buffer[] = [];
    const replayed: Buffer[] = [];
    inflater.on("data", (chunk: Buffer) => output.push(chunk));
    shadow.on("data", (chunk: Buffer) => replayed.push(chunk));
    // write() reports each failure; these keep a late error event harmless.
    for (const stream of [inflater, shadow]) stream.on("error", () => {});
    let checksum = 0,
      size = 0;
    try {
      for (;;) {
        if (!pending.length) await fill();
        // Keep read-ahead bounded even for a highly compressed member.
        const part = pending.subarray(0, 2048);
        const before = inflater.bytesWritten;
        const damage = await write(inflater, part);
        if (damage) {
          replayed.length = 0;
          for (let at = 0; at < part.length; at++)
            if (await write(shadow, part.subarray(at, at + 1))) break;
          yield* replayed;
          throw damage;
        }
        for (const chunk of output) {
          checksum = crc32(chunk, checksum);
          size = (size + chunk.length) >>> 0;
          yield chunk;
        }
        output.length = 0;
        // A raw inflater stops at the end of one deflate stream. Bytes it
        // didn't consume begin the trailer, even at a buffer boundary.
        const used = inflater.bytesWritten - before;
        if (used) await write(shadow, part.subarray(0, used));
        replayed.length = 0;
        pending = pending.subarray(used);
        if (used < part.length) break;
      }
    } finally {
      inflater.destroy();
      shadow.destroy();
    }
    while (pending.length < 8) await fill();
    if (pending.readUInt32LE(0) !== checksum || pending.readUInt32LE(4) !== size)
      corrupt("Invalid gzip trailer");
    pending = pending.subarray(8);
    while (!pending.length) {
      const next = await input.next();
      if (next.done) return;
      pending = next.value;
    }
  }
}
