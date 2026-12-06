import { CaretDown, Circle, Clock, Key, SignOut, UserCircle } from "@phosphor-icons/react";
import { Dropdown, Tooltip } from "antd";
import { healthView } from "../lib/health-view.ts";
import type { HealthSnapshot } from "../types.ts";

interface TopBarProps {
  tenant: string;
  server: string;
  health: HealthSnapshot;
  username: string;
  onLogout?: () => void;
  /** Open the change of the signed-in user's own password. */
  onChangePassword?: () => void;
  /** End every session of the signed-in user, this one included. */
  onSignOutEverywhere?: () => void;
}

export function TopBar({
  tenant,
  server,
  health,
  username,
  onLogout,
  onChangePassword,
  onSignOutEverywhere,
}: TopBarProps) {
  const view = healthView(health);
  const accountItems = [
    onChangePassword
      ? { key: "password", label: "Change password", icon: <Key aria-hidden="true" size={15} /> }
      : null,
    onSignOutEverywhere
      ? {
          key: "everywhere",
          label: "Sign out everywhere",
          icon: <SignOut aria-hidden="true" size={15} />,
        }
      : null,
  ].filter((item) => item !== null);
  return (
    <header className="topbar">
      <Tooltip title="Tenant is determined by the authenticated token">
        <div className="context-field">
          <span>Tenant</span>
          <strong>{tenant}</strong>
        </div>
      </Tooltip>

      <div className="context-divider" />

      <div className="context-field">
        <span>Server</span>
        <strong>{server.replace(/^https?:\/\//, "")}</strong>
      </div>
      <div className="health-line top-health" data-health={view.tone}>
        <Circle aria-hidden="true" className="health-dot" size={9} weight="fill" />
        <span>{view.label}</span>
      </div>

      <div className="topbar-spacer" />

      <div className="topbar-meta">
        <Clock aria-hidden="true" size={17} />
        <span>
          {new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" }).format(
            new Date(),
          )}
        </span>
        <span className="meta-divider" />
        {accountItems.length ? (
          <Dropdown
            menu={{
              items: accountItems,
              onClick: ({ key }) =>
                key === "password" ? onChangePassword?.() : onSignOutEverywhere?.(),
            }}
            placement="bottomRight"
            trigger={["click"]}
          >
            <button aria-label="Account" className="topbar-account" title="Account" type="button">
              <UserCircle aria-hidden="true" size={20} />
              <span>{username}</span>
              <CaretDown aria-hidden="true" size={12} />
            </button>
          </Dropdown>
        ) : (
          <>
            <UserCircle aria-hidden="true" size={20} />
            <span>{username}</span>
          </>
        )}
        {onLogout ? (
          <button type="button" className="topbar-logout" onClick={onLogout} title="Sign out">
            <SignOut aria-hidden="true" size={17} />
            <span>Sign out</span>
          </button>
        ) : null}
      </div>
    </header>
  );
}
