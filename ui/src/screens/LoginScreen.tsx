import { Buildings, LockKey, UserCircle } from "@phosphor-icons/react";
import { Button, Form, Input } from "antd";
import { useEffect, useState } from "react";
import { ApiError, CogniGraphApi } from "../api/client.ts";
import { BrandMark } from "../components/BrandMark.tsx";
import { ErrorAlert } from "../components/ErrorAlert.tsx";
import type { AuthSession, ProductEdition } from "../types.ts";

interface LoginScreenProps {
  defaultBaseUrl: string;
  /** The server's edition from its health answer; Enterprise offers a tenant. */
  edition?: ProductEdition;
  onAuthenticated: (baseUrl: string, token: string, session: AuthSession) => void;
}

interface Fields {
  username: string;
  password: string;
  tenant?: string;
}

const TENANT_REQUIRED =
  "These credentials open accounts in more than one tenant. Enter the tenant to sign in to.";

// The sign-in target comes from the page origin, explicit development port,
// or the saved session target. The connection gate verifies access first and
// can clear a stale target with its credentials before returning to the default.
//
// Usernames are unique per tenant. Enterprise offers the tenant field behind a
// link, so the card keeps its size on short screens; any server that answers
// that the credentials open accounts in more than one tenant opens it. Left
// empty, the password picks the account.
export function LoginScreen({ defaultBaseUrl, edition, onAuthenticated }: LoginScreenProps) {
  const [form] = Form.useForm<Fields>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string>();
  const [showTenant, setShowTenant] = useState(false);

  useEffect(() => {
    if (showTenant) form.focusField("tenant");
  }, [showTenant, form]);

  async function submit(values: Fields) {
    const username = values.username.trim();
    const tenant = values.tenant?.trim() || undefined;
    setBusy(true);
    setError(undefined);
    try {
      // A fresh, token-less client aimed at the derived server.
      const api = new CogniGraphApi({ baseUrl: defaultBaseUrl, token: "" });
      const session = await api.login(username, values.password, tenant);
      onAuthenticated(defaultBaseUrl, session.token, {
        username,
        role: session.role,
        tenant: session.tenant,
      });
    } catch (err) {
      if (err instanceof ApiError && err.code === "tenant_required") {
        setError(TENANT_REQUIRED);
        // A field already open takes the focus now; a new one when it mounts.
        if (showTenant) form.focusField("tenant");
        else setShowTenant(true);
      } else {
        setError(
          err instanceof ApiError && err.status === 401
            ? tenant
              ? "Invalid username, password or tenant."
              : "Invalid username or password."
            : err instanceof Error
              ? err.message
              : "Sign-in failed.",
        );
      }
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="auth-screen">
      <div className="auth-card">
        <div className="auth-brand">
          <BrandMark />
          <div>
            <h1>CogniGraph Console</h1>
            <p>Sign in to continue.</p>
          </div>
        </div>

        <Form<Fields>
          form={form}
          layout="vertical"
          requiredMark={false}
          initialValues={{ username: "", password: "", tenant: "" }}
          onFinish={submit}
          onValuesChange={() => error && setError(undefined)}
        >
          <Form.Item
            label="Username"
            name="username"
            rules={[{ required: true, message: "Enter your username." }]}
          >
            <Input
              autoFocus
              autoComplete="username"
              prefix={<UserCircle size={16} />}
              placeholder="admin"
            />
          </Form.Item>

          <Form.Item
            label="Password"
            name="password"
            rules={[{ required: true, message: "Enter your password." }]}
          >
            <Input.Password
              autoComplete="current-password"
              prefix={<LockKey size={16} />}
              placeholder="Your password"
              onPressEnter={() => form.submit()}
            />
          </Form.Item>

          {showTenant ? (
            <Form.Item label="Tenant" name="tenant">
              <Input
                autoComplete="organization"
                prefix={<Buildings size={16} />}
                placeholder="Optional"
                onPressEnter={() => form.submit()}
              />
            </Form.Item>
          ) : null}

          {error ? <ErrorAlert title={error} /> : null}

          <Button type="primary" htmlType="submit" block loading={busy} className="auth-submit">
            Sign in
          </Button>

          {edition === "enterprise" && !showTenant ? (
            <Button
              type="link"
              size="small"
              block
              className="auth-tenant-toggle"
              onClick={() => setShowTenant(true)}
            >
              Sign in to a specific tenant
            </Button>
          ) : null}
        </Form>

        <p className="auth-foot">
          Signing in to <strong>{defaultBaseUrl.replace(/^https?:\/\//, "")}</strong> — your session
          token stays in this browser and expires automatically.
        </p>
      </div>
    </div>
  );
}
