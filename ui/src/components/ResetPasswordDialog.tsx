import { Form, Input, Modal } from "antd";
import { useState } from "react";
import type { CogniGraphApi } from "../api/client.ts";
import {
  passwordFailure,
  type ResetPasswordValues,
  resetPasswordRequest,
} from "../lib/passwords.ts";
import type { UserAccount } from "../lib/users.ts";
import { ErrorAlert } from "./ErrorAlert.tsx";

// Mounted while open (the app-wide Modal convention, see CreateUserDialog).
interface ResetPasswordDialogProps {
  api: CogniGraphApi;
  user: UserAccount;
  onClose: () => void;
  onReset: () => void;
}

/** An Admin replaces a user's password; the user's sessions end and their
 * API tokens are kept. */
export function ResetPasswordDialog({ api, user, onClose, onReset }: ResetPasswordDialogProps) {
  const [form] = Form.useForm<ResetPasswordValues>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function submit(values: Partial<ResetPasswordValues>) {
    if (busy) return;
    setError("");
    let body: ReturnType<typeof resetPasswordRequest>;
    try {
      body = resetPasswordRequest({ next: values.next ?? "", confirm: values.confirm ?? "" });
    } catch (reason) {
      setError(passwordFailure(reason));
      return;
    }
    setBusy(true);
    try {
      await api.post(`/users/${encodeURIComponent(user.key)}/password`, body);
      onReset();
    } catch (reason) {
      setError(passwordFailure(reason));
      setBusy(false);
    }
  }

  return (
    <Modal
      cancelButtonProps={{ disabled: busy }}
      closable={!busy}
      confirmLoading={busy}
      keyboard={!busy}
      mask={{ closable: !busy }}
      okText="Reset password"
      onCancel={() => !busy && onClose()}
      onOk={() => form.submit()}
      open
      title={`Reset the password of ${user.username}`}
    >
      <p className="dialog-hint">
        Every session of <strong>{user.username}</strong> ends. Their API tokens keep working.
      </p>
      <Form<ResetPasswordValues>
        form={form}
        layout="vertical"
        onFinish={(values) => void submit(values)}
        requiredMark={false}
      >
        <Form.Item label="New password" name="next">
          <Input.Password autoComplete="new-password" autoFocus />
        </Form.Item>
        <Form.Item label="Confirm the new password" name="confirm">
          <Input.Password autoComplete="new-password" />
        </Form.Item>
      </Form>
      {error ? <ErrorAlert title={error} /> : null}
    </Modal>
  );
}
