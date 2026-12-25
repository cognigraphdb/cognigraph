// What a running process uses of memory and CPU, read from the operating
// system without starting another process.
import { dlopen, FFIType, ptr } from "bun:ffi";
import { readFileSync } from "node:fs";

export interface Use {
  /** Bytes that only this process needs. On macOS this includes what the
   * system has compressed and leaves out mapped files. */
  held: number;
  /** Bytes in memory, mapped files included. */
  resident: number;
  /** The most the process has ever held, where the system counts it: Linux
   * counts only a peak that includes mapped files. */
  peak?: number;
  /** CPU seconds since its start, over all threads. */
  cpu: number;
}

/** `struct rusage_info_v4` of macOS, whose fields are 8 bytes each. */
const RUSAGE_INFO_V4 = 4;
const FIELD = { user: 16, system: 24, resident: 64, footprint: 72, peak: 240 };
const RUSAGE_BYTES = 296;

function macos(): (pid: number) => Use {
  const { symbols } = dlopen("/usr/lib/libSystem.B.dylib", {
    proc_pid_rusage: { args: [FFIType.i32, FFIType.i32, FFIType.ptr], returns: FFIType.i32 },
    mach_timebase_info: { args: [FFIType.ptr], returns: FFIType.i32 },
  });
  const base = new Uint32Array(2);
  symbols.mach_timebase_info(ptr(base));
  const seconds = (base[0] as number) / (base[1] as number) / 1e9;
  const info = new DataView(new ArrayBuffer(RUSAGE_BYTES));
  const field = (at: number) => Number(info.getBigUint64(at, true));
  return (pid) => {
    if (symbols.proc_pid_rusage(pid, RUSAGE_INFO_V4, ptr(info.buffer)) !== 0) {
      throw new Error(`process ${pid} is gone`);
    }
    return {
      held: field(FIELD.footprint),
      resident: field(FIELD.resident),
      peak: field(FIELD.peak),
      cpu: (field(FIELD.user) + field(FIELD.system)) * seconds,
    };
  };
}

/** Clock ticks a second that Linux counts CPU time in, on every platform the
 * product runs on. */
const TICKS = 100;

/** `status` and `stat` of a process, as Linux writes them. */
export function parseLinux(status: string, stat: string): Use {
  const kib = (name: string) =>
    Number(new RegExp(`^${name}:\\s+(\\d+) kB`, "m").exec(status)?.[1] ?? 0) * 1024;
  // The name of the program, in brackets, may hold spaces.
  const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
  return {
    held: kib("RssAnon") + kib("VmSwap"),
    resident: kib("VmRSS"),
    cpu: (Number(fields[11]) + Number(fields[12])) / TICKS,
  };
}

const linux = (pid: number): Use =>
  parseLinux(
    readFileSync(`/proc/${pid}/status`, "utf8"),
    readFileSync(`/proc/${pid}/stat`, "utf8"),
  );

export const processUse: (pid: number) => Use = process.platform === "darwin" ? macos() : linux;
