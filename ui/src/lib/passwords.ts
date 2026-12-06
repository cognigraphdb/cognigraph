// Password changes and resets. Bodies mirror
// crates/cognigraph-server/src/routes/auth.rs (POST /api/auth/password) and
// routes/users.rs (POST /api/users/{key}/password). Passwords are sent as
// entered: the server keeps spaces, so the console does not trim them.

import { ApiError } from "../api/client.ts";

export interface OwnPasswordValues {
  current: string;
  next: string;
  confirm: string;
}

export interface ResetPasswordValues {
  next: string;
  confirm: string;
}

function checkNew(next: string, confirm: string) {
  if (!next.trim()) throw new Error("Enter a new password.");
  if (next !== confirm) throw new Error("The new passwords do not match.");
}

/** The body of a change of the signed-in user's own password. */
export function ownPasswordRequest(values: OwnPasswordValues) {
  if (!values.current) throw new Error("Enter your current password.");
  checkNew(values.next, values.confirm);
  if (values.next === values.current) throw new Error("The new password is the current one.");
  return { current_password: values.current, new_password: values.next };
}

/** The body of an Admin's reset of another user's password. */
export function resetPasswordRequest(values: ResetPasswordValues) {
  checkNew(values.next, values.confirm);
  return { password: values.next };
}

/** What a refused change shows: the server's own words when it gave any
 * (a password owned by a configuration variable is refused with 403 naming
 * the variable; a wrong current password with 401). */
export function passwordFailure(reason: unknown): string {
  if (reason instanceof ApiError) return reason.message || "The password was not changed.";
  if (reason instanceof Error && reason.message) return reason.message;
  return "The password was not changed.";
}
