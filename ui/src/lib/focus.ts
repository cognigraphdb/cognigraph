import type { RefObject } from "react";

/** Once the current change is on screen, focuses `element` if it is still
 * there. If nothing has the keyboard focus then, `fallback` takes it, so the
 * reader does not start again at the top of the page. */
export function returnFocus(
  element: Element | null | undefined,
  fallback: RefObject<HTMLElement | null> | undefined,
) {
  requestAnimationFrame(() => {
    if (element instanceof HTMLElement && element.isConnected) element.focus();
    const active = document.activeElement;
    if (!active || active === document.body) fallback?.current?.focus();
  });
}
