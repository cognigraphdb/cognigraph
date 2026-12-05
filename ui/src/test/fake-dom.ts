// A minimal document for component tests: enough of the DOM for React to
// mount, update and unmount plain elements and text, nothing else. It counts
// the nodes React creates, so a test can tell a re-render that rebuilt the
// view from one that bailed out.

const ELEMENT_NODE = 1;
const TEXT_NODE = 3;
const DOCUMENT_NODE = 9;

class FakeNode {
  childNodes: FakeNode[] = [];
  parentNode: FakeNode | null = null;

  constructor(
    readonly ownerDocument: FakeDocument | null,
    readonly nodeType: number,
    readonly nodeName: string,
  ) {}

  get firstChild(): FakeNode | null {
    return this.childNodes[0] ?? null;
  }

  get lastChild(): FakeNode | null {
    return this.childNodes.at(-1) ?? null;
  }

  get nextSibling(): FakeNode | null {
    const siblings = this.parentNode?.childNodes ?? [];
    return siblings[siblings.indexOf(this) + 1] ?? null;
  }

  get previousSibling(): FakeNode | null {
    const siblings = this.parentNode?.childNodes ?? [];
    return siblings[siblings.indexOf(this) - 1] ?? null;
  }

  appendChild(child: FakeNode) {
    child.parentNode?.removeChild(child);
    this.childNodes.push(child);
    child.parentNode = this;
    return child;
  }

  insertBefore(child: FakeNode, before: FakeNode | null) {
    if (!before) return this.appendChild(child);
    child.parentNode?.removeChild(child);
    this.childNodes.splice(this.childNodes.indexOf(before), 0, child);
    child.parentNode = this;
    return child;
  }

  removeChild(child: FakeNode) {
    this.childNodes = this.childNodes.filter((node) => node !== child);
    child.parentNode = null;
    return child;
  }

  contains(node: FakeNode | null): boolean {
    return node === this || this.childNodes.some((child) => child.contains(node));
  }

  get textContent(): string {
    return this.childNodes.map((child) => child.textContent).join("");
  }

  set textContent(value: string) {
    for (const child of this.childNodes) child.parentNode = null;
    this.childNodes = [];
    if (value && this.ownerDocument) this.appendChild(this.ownerDocument.createTextNode(value));
  }

  addEventListener() {}
  removeEventListener() {}
}

class FakeText extends FakeNode {
  constructor(
    ownerDocument: FakeDocument,
    public nodeValue: string,
  ) {
    super(ownerDocument, TEXT_NODE, "#text");
  }

  get data() {
    return this.nodeValue;
  }

  override get textContent() {
    return this.nodeValue;
  }

  override set textContent(value: string) {
    this.nodeValue = value;
  }
}

export class FakeElement extends FakeNode {
  readonly attributes = new Map<string, string>();
  readonly style: Record<string, string> = {};
  readonly namespaceURI = "http://www.w3.org/1999/xhtml";

  constructor(
    ownerDocument: FakeDocument | null,
    readonly tagName: string,
  ) {
    super(ownerDocument, ELEMENT_NODE, tagName.toUpperCase());
  }

  setAttribute(name: string, value: unknown) {
    this.attributes.set(name, String(value));
  }

  getAttribute(name: string) {
    return this.attributes.get(name) ?? null;
  }

  hasAttribute(name: string) {
    return this.attributes.has(name);
  }

  removeAttribute(name: string) {
    this.attributes.delete(name);
  }

  get className() {
    return this.getAttribute("class") ?? "";
  }

  set className(value: string) {
    this.setAttribute("class", value);
  }
}

export class FakeDocument extends FakeNode {
  /** Elements and text nodes created since the document was made. */
  created = 0;
  readonly documentElement: FakeElement;
  readonly body: FakeElement;
  readonly activeElement = null;

  constructor() {
    super(null, DOCUMENT_NODE, "#document");
    this.documentElement = this.appendChild(new FakeElement(this, "html")) as FakeElement;
    this.body = this.documentElement.appendChild(new FakeElement(this, "body")) as FakeElement;
  }

  createElement(tagName: string) {
    this.created += 1;
    return new FakeElement(this, tagName.toLowerCase());
  }

  createElementNS(_namespace: string, tagName: string) {
    return this.createElement(tagName);
  }

  createTextNode(value: string) {
    this.created += 1;
    return new FakeText(this, value);
  }
}

/** Elements under `root` whose tag is `tagName`, in document order. */
export function elements(root: FakeNode, tagName: string): FakeElement[] {
  return root.childNodes.flatMap((child) => [
    ...(child instanceof FakeElement && child.tagName === tagName ? [child] : []),
    ...elements(child, tagName),
  ]);
}

/** Install a fresh document as the global `document` and `window`. */
export function installFakeDom(): FakeDocument {
  const document = new FakeDocument();
  const scope = globalThis as Record<string, unknown>;
  scope.document = document;
  scope.window = scope;
  scope.HTMLIFrameElement ??= class {};
  scope.IS_REACT_ACT_ENVIRONMENT = true;
  return document;
}
