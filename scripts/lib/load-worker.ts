// One worker of a load: runs its part of the clients and sends back what they
// counted.
import { partOf, runClients, type Server } from "./load";
import { LOADS, MIXED } from "./load-cases";

declare const self: Worker;

export interface Job {
  server: Server;
  /** The name of the load. */
  load: string;
  n: number;
  part: number;
  parts: number;
  until: number;
}

let isStopped = false;

if (!Bun.isMainThread) {
  self.onmessage = async ({ data }: MessageEvent<Job | "stop">) => {
    if (data === "stop") {
      isStopped = true;
      return;
    }
    const load = [...LOADS, MIXED].find(({ name }) => name === data.load);
    if (!load) throw new Error(`No such load: ${data.load}`);
    const clients = partOf(load.clients(data.n), data.part, data.parts);
    self.postMessage(await runClients(data.server, clients, data.until, () => isStopped));
  };
}
