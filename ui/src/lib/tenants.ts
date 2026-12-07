// Tenant domain model + helpers. Shapes mirror
// crates/cognigraph-server/src/routes/tenants.rs (TenantAdmin scope: only
// host-admin sessions pass the guard).
// Suspension preserves accounts and data; deletion removes credentials and
// quarantines stored data.

export type TenantStatus = "active" | "suspended";

/// What the console shows: the stored status, or "deleting" for a record
/// whose deletion began and has not finished.
export type TenantState = TenantStatus | "deleting";

export interface TenantRecord {
  name: string;
  status: TenantStatus;
  created_at: number;
  /// max_active_jobs is enforced; other quota keys remain reserved schema.
  quotas?: Record<string, unknown> | null;
  /// Whether this tenant's data store is currently open in memory.
  store_open: boolean;
  /// Seconds since the epoch when a deletion began. A record carrying it is
  /// suspended and cannot be resumed; the next DELETE or the next server
  /// start finishes the deletion. Absent on every live tenant.
  deleting_since?: number | null;
}

export interface TenantListResponse {
  tenants: TenantRecord[];
  count: number;
  open_stores: number;
}

export interface TenantDeletionResponse {
  deleted: boolean;
  quarantined: string[];
}

// A successful HTTP status alone cannot establish the destructive outcome.
export function parseTenantDeletion(value: unknown): TenantDeletionResponse {
  if (
    !value ||
    typeof value !== "object" ||
    !("deleted" in value) ||
    typeof value.deleted !== "boolean" ||
    !("quarantined" in value) ||
    !Array.isArray(value.quarantined) ||
    !value.quarantined.every((entry) => typeof entry === "string")
  ) {
    throw new Error("The server did not return a valid tenant deletion result.");
  }
  return { deleted: value.deleted, quarantined: value.quarantined };
}

export const TENANT_STATUS_META: Record<TenantState, { label: string; color: string }> = {
  active: { label: "Active", color: "green" },
  suspended: { label: "Suspended", color: "red" },
  deleting: { label: "Deleting", color: "orange" },
};

export function tenantState(tenant: TenantRecord): TenantState {
  return tenant.deleting_since == null ? tenant.status : "deleting";
}

export interface TenantActions {
  /// Set up admin is enabled (it is shown disabled for a suspended tenant).
  setUpAdmin: boolean;
  suspend: boolean;
  resume: boolean;
  /// The label of the delete action; a tenant being deleted can only have
  /// its deletion finished.
  remove: "Delete" | "Finish deletion";
}

export function tenantActions(tenant: TenantRecord): TenantActions {
  const state = tenantState(tenant);
  return {
    setUpAdmin: state === "active",
    suspend: state === "active",
    resume: state === "suspended",
    remove: state === "deleting" ? "Finish deletion" : "Delete",
  };
}

/// Creating a tenant whose store files are already in the data directory is
/// refused unless the request adopts them, which the console does not offer:
/// adoption follows an operator placing the files, and the CLI covers it.
/// Returns the explanation for that refusal, and undefined for any other.
export function adoptionRefusal(status: number, message: string, name: string) {
  if (status !== 409 || !message.includes("adopt_existing_store")) return undefined;
  return `The server's data directory already holds store files for "${name}", left by an earlier tenant or placed there by an operator. The console does not attach existing files: to adopt them, run \`cognigraph tenant create ${name} --adopt\`; to start empty, have an operator move them away first.`;
}

/// Only host-admin sessions can see or manage tenants (Scope::TenantAdmin).
export function canManageTenants(role: string | undefined): boolean {
  return role === "host-admin";
}

/// The server's tenant name rule: 1-63 characters of [a-z0-9-], not
/// starting with a hyphen. Checked before submitting, so a name the server
/// would refuse is caught in the form. Undefined when the name is allowed.
export function tenantNameProblem(value: string): string | undefined {
  const name = value.trim();
  if (name === "") return "Name the tenant.";
  if (name.length > 63) return "Use at most 63 characters.";
  if (name.startsWith("-")) return "Start with a letter or a digit, not a hyphen.";
  if (!/^[a-z0-9-]+$/.test(name)) return "Use only lowercase letters a-z, digits and hyphens.";
  return undefined;
}
