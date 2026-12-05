// Counts how often a component's function ran, from React's own commit
// notifications (the hook React DevTools uses). Install it before
// `react-dom` is imported.

interface Fiber {
  elementType: unknown;
  flags: number;
  child: Fiber | null;
  sibling: Fiber | null;
}

/** React marks a fiber whose component function ran in this render. */
const PERFORMED_WORK = 1;

export function installRenderCounter() {
  const seen = new Map<unknown, { renders: number; last?: Fiber }>();

  const visit = (fiber: Fiber | null) => {
    for (let node = fiber; node; node = node.sibling) {
      const record = seen.get(node.elementType);
      // A fiber that bailed out is either the one already counted or a
      // clone without the flag.
      if (record && node !== record.last) {
        if (node.flags & PERFORMED_WORK) record.renders += 1;
        record.last = node;
      }
      visit(node.child);
    }
  };

  (globalThis as Record<string, unknown>).__REACT_DEVTOOLS_GLOBAL_HOOK__ = {
    isDisabled: false,
    supportsFiber: true,
    renderers: new Map(),
    inject: () => 1,
    checkDCE: () => {},
    onScheduleFiberRoot: () => {},
    onCommitFiberRoot: (_renderer: number, root: { current: Fiber }) => visit(root.current),
    onCommitFiberUnmount: () => {},
    onPostCommitFiberRoot: () => {},
    setStrictMode: () => {},
  };

  return {
    /** Start counting renders of `type`: a component, or a `memo` wrapper. */
    watch(type: unknown) {
      if (!seen.has(type)) seen.set(type, { renders: 0 });
    },
    renders(type: unknown) {
      return seen.get(type)?.renders ?? 0;
    },
  };
}
