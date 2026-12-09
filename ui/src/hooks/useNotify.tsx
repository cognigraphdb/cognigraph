import { CheckCircle, Info, WarningCircle, XCircle } from "@phosphor-icons/react";
import type { App } from "antd";
import { useCallback, useRef } from "react";
import type { Notify } from "../types.ts";

const noticeIcons = {
  error: <XCircle weight="fill" />,
  info: <Info weight="fill" />,
  success: <CheckCircle weight="fill" />,
  warning: <WarningCircle weight="fill" />,
};

/**
 * Console notices. Each one is its own message with its own 2.6 seconds: a
 * message opened under the key of one still on screen only replaces its text
 * and closes when the earlier one would have, so a notice raised shortly
 * before that could show for a moment or not at all. A notice already on
 * screen with the same text and type is not opened again, so requests that
 * fail together do not stack copies.
 */
export function useNotify(
  messageApi: Pick<ReturnType<typeof App.useApp>["message"], "open">,
): Notify {
  const showing = useRef(new Set<string>());
  return useCallback(
    (content, type = "success") => {
      const notice = `${type}\u0000${content}`;
      if (showing.current.has(notice)) return;
      showing.current.add(notice);
      void messageApi.open({
        content,
        duration: 2.6,
        icon: noticeIcons[type],
        type,
        onClose: () => showing.current.delete(notice),
      });
    },
    [messageApi],
  );
}
