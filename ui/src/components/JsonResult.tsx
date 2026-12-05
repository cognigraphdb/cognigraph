import { BracketsCurly } from "@phosphor-icons/react";
import { memo, useMemo } from "react";
import { JsonCode } from "./JsonCode.tsx";

/** A response as pretty-printed JSON. Memoised on the value's identity: a
 * re-render of the screen with the same response does not format it again. */
export const JsonResult = memo(function JsonResult({
  value,
  empty = "Run the request to inspect its response.",
}: {
  value?: unknown;
  empty?: string;
}) {
  const text = useMemo(
    () => (value === undefined ? undefined : JSON.stringify(value, null, 2)),
    [value],
  );
  if (text === undefined) {
    return (
      <div className="empty-state-base result-empty">
        <BracketsCurly aria-hidden="true" size={25} />
        <span>{empty}</span>
      </div>
    );
  }
  return <JsonCode value={text} />;
});
