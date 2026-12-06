import { Component, type ComponentType, lazy, type ReactNode, Suspense } from "react";

/// Screens whose code is fetched when they are first opened (the graph,
/// query and Lua screens, which carry the graph library and the code
/// editor). `lazyScreen` defines one at module level; `OnDemand` renders it.
/// While the chunk loads the screen says so. If the chunk cannot be fetched,
/// typically because the server now runs a newer console whose chunks have
/// other names, the screen says so and offers a reload instead of going
/// blank. Errors from the loaded screen itself are left to outer boundaries.

class ChunkLoadError extends Error {
  constructor(cause: unknown) {
    super("A console screen could not be loaded", { cause });
  }
}

export function lazyScreen<P extends object>(load: () => Promise<ComponentType<P>>) {
  return lazy(() =>
    load().then(
      (screen) => ({ default: screen }),
      (cause: unknown) => {
        throw new ChunkLoadError(cause);
      },
    ),
  );
}

class LoadBoundary extends Component<{ children: ReactNode }, { failed: unknown }> {
  override state: { failed: unknown } = { failed: undefined };

  static getDerivedStateFromError(error: unknown) {
    return { failed: error };
  }

  override render() {
    const { failed } = this.state;
    if (failed === undefined) return this.props.children;
    if (!(failed instanceof ChunkLoadError)) throw failed;
    return (
      <div className="screen-load-failure" role="alert">
        <p>
          This screen could not be loaded. The server may have been updated to a newer console;
          reloading fetches it.
        </p>
        <button onClick={() => window.location.reload()} type="button">
          Reload the console
        </button>
      </div>
    );
  }
}

/** Renders a screen defined with `lazyScreen`. */
export function OnDemand({ children }: { children: ReactNode }) {
  return (
    <LoadBoundary>
      <Suspense
        fallback={
          <p className="screen-loading" role="status">
            Loading the screen…
          </p>
        }
      >
        {children}
      </Suspense>
    </LoadBoundary>
  );
}
