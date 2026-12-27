import { expect, type Page, type Route } from "@playwright/test";

function gate() {
  let open: () => void = () => {};
  const opened = new Promise<void>((resolve) => {
    open = resolve;
  });
  return { opened, open };
}

/** One request kept back on its way to the server, then its answer on the way
 * back, so a test decides what the console does in between. */
export class HeldRequest {
  #send = gate();
  #answer = gate();
  #arrived = gate();
  #processed = gate();
  readonly arrived = this.#arrived.opened;

  /** Lets the server process the request; resolves once it has answered. */
  async commit() {
    this.#send.open();
    await this.#processed.opened;
  }

  /** Lets the console see the answer. */
  async answer() {
    await this.commit();
    this.#answer.open();
  }

  async run(route: Route, respond?: (route: Route) => Promise<() => Promise<void>>) {
    this.#arrived.open();
    await this.#send.opened;
    const fulfill = await (respond ?? passOn)(route);
    this.#processed.open();
    await this.#answer.opened;
    await fulfill();
  }
}

async function passOn(route: Route) {
  const response = await route.fetch();
  return () => route.fulfill({ response });
}

/** Holds the next request with this method and path; later ones pass.
 * `respond` stands in for the server and returns how to fulfil the route. */
export async function holdNext(
  page: Page,
  method: string,
  path: string,
  respond?: (route: Route) => Promise<() => Promise<void>>,
) {
  const held = new HeldRequest();
  let taken = false;
  await page.route(
    (url) => url.pathname === path,
    async (route) => {
      if (taken || route.request().method() !== method) return route.fallback();
      taken = true;
      await held.run(route, respond);
    },
  );
  return held;
}

/** Lets the next request with this method and path pass and leaves the ones
 * after it without an answer, until the returned function is called. */
export async function passOnce(page: Page, method: string, path: string) {
  let passed = false;
  const matches = (url: URL) => url.pathname === path;
  const handler = async (route: Route) => {
    if (passed && route.request().method() === method) return;
    if (route.request().method() === method) passed = true;
    await route.fallback();
  };
  await page.route(matches, handler);
  return () => page.unroute(matches, handler);
}

/** Edits the title of the document in the inspector and presses Save. */
export async function startSave(page: Page, title: string) {
  await page.getByRole("button", { name: "Edit", exact: true }).click();
  const editor = page.getByRole("textbox", { name: "Document JSON" });
  const draft = JSON.parse(await editor.inputValue());
  await editor.fill(JSON.stringify({ ...draft, title }));
  await page.getByRole("button", { name: "Save", exact: true }).click();
}

export const inspector = (page: Page) => page.locator(".inspector");

export async function search(page: Page, text: string) {
  await page.getByRole("textbox", { name: "Search documents" }).fill(text);
}

/** The row of `key` is in the table. */
export const row = (page: Page, key: string) =>
  page.locator(".key-button", { hasText: new RegExp(`^${key}$`) });

export async function expectRows(page: Page, keys: string[]) {
  await expect(page.locator(".key-button")).toHaveText(keys);
}
