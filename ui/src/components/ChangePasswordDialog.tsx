import { Form, Input, Modal } from "antd";
import { useState } from "react";
import type { CogniGraphApi } from "../api/client.ts";
import { type OwnPasswordValues, ownPasswordRequest, passwordFailure } from "../lib/passwords.ts";
import { ErrorAlert } from "./ErrorAlert.tsx";

// Mounted while open (the app-wide Modal convention, see CreateUserDialog).
interface ChangePasswordDialogProps {
  api: CogniGraphApi;
  username: string;
  onClose: () => void;
  /** The password changed and every session of the user ended. */
  onChanged: () => void;
}

export function ChangePasswordDialog({
  api,
  username,
  onClose,
  onChanged,
}: ChangePasswordDialogProps) {
  const [form] = Form.useForm<OwnPasswordValues>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function submit(values: Partial<OwnPasswordValues>) {
    if (busy) return;
    setError("");
    let body: ReturnType<typeof ownPasswordRequest>;
    try {
      body = ownPasswordRequest({
        current: values.current ?? "",
        next: values.next ?? "",
        confirm: values.confirm ?? "",
      });
    } catch (reason) {
      setError(passwordFailure(reason));
      return;
    }
    setBusy(true);
    try {
      await api.changeOwnPassword(body);
      onChanged();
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
      okText="Change password"
      onCancel={() => !busy && onClose()}
      onOk={() => form.submit()}
      open
      title="Change your password"
    >
      <p className="dialog-hint">
        Signed in as <strong>{username}</strong>. A change ends every session of this account, this
        one included; sign in again with the new password.
      </p>
      <Form<OwnPasswordValues>
        form={form}
        layout="vertical"
        onFinish={(values) => void submit(values)}
        requiredMark={false}
      >
        <Form.Item label="Current password" name="current">
          <Input.Password autoComplete="current-password" autoFocus />
        </Form.Item>
        <Form.Item label="New password" name="next">
          <Input.Password autoComplete="new-password" />
        </Form.Item>
        <Form.Item label="Confirm the new password" name="confirm">
          <Input.Password autoComplete="new-password" />
        </Form.Item>
      </Form>
      {error ? <ErrorAlert title={error} /> : null}
    </Modal>
  );
}
