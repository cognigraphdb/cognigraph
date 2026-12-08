import { describe, expect, test } from "bun:test";
import {
  adoptionRefusal,
  canManageTenants,
  parseTenantDeletion,
  TENANT_STATUS_META,
  type TenantRecord,
  tenantActions,
  tenantNameProblem,
  tenantState,
} from "./tenants.ts";

const tenant = (fields: Partial<TenantRecord>): TenantRecord => ({
  name: "acme",
  status: "active",
  created_at: 1_765_000_000,
  store_open: false,
  ...fields,
});

describe("tenant deletion response", () => {
  test("preserves actual record deletion and quarantine results independently", () => {
    for (const deleted of [true, false]) {
      for (const quarantined of [[], ["qa.redb.deleted-123", "qa.tantivy.deleted-123"]]) {
        expect(parseTenantDeletion({ deleted, quarantined })).toEqual({ deleted, quarantined });
      }
    }
  });
  test("does not turn a malformed successful HTTP response into confirmed deletion", () => {
    for (const response of [
      null,
      "<html>fallback</html>",
      {},
      { deleted: "true", quarantined: [] },
      { deleted: true },
      { deleted: true, quarantined: [null] },
    ]) {
      expect(() => parseTenantDeletion(response)).toThrow("valid tenant deletion result");
    }
  });
});

describe("canManageTenants", () => {
  test("only host-admin sessions manage tenants", () => {
    expect(canManageTenants("host-admin")).toBe(true);
    for (const role of ["admin", "editor", "viewer", "script-runner", undefined]) {
      expect(canManageTenants(role)).toBe(false);
    }
  });
});

describe("TENANT_STATUS_META", () => {
  test("covers every lifecycle state", () => {
    expect(TENANT_STATUS_META.active.label).toBe("Active");
    expect(TENANT_STATUS_META.suspended.label).toBe("Suspended");
    expect(TENANT_STATUS_META.deleting.label).toBe("Deleting");
  });
});

describe("tenantState", () => {
  test("a record with an unfinished deletion is deleting, whatever its status", () => {
    expect(tenantState(tenant({ status: "suspended", deleting_since: 1_765_000_100 }))).toBe(
      "deleting",
    );
    // The server always suspends first; an active record that carries the
    // mark is still being deleted.
    expect(tenantState(tenant({ status: "active", deleting_since: 1_765_000_100 }))).toBe(
      "deleting",
    );
  });
  test("deleting_since of zero is still a mark", () => {
    expect(tenantState(tenant({ status: "suspended", deleting_since: 0 }))).toBe("deleting");
  });
  test("without the mark the stored status is the state", () => {
    expect(tenantState(tenant({ status: "active" }))).toBe("active");
    expect(tenantState(tenant({ status: "suspended" }))).toBe("suspended");
    expect(tenantState(tenant({ status: "suspended", deleting_since: null }))).toBe("suspended");
  });
});

describe("tenantActions", () => {
  test("an active tenant can get an admin, be suspended and be deleted", () => {
    expect(tenantActions(tenant({ status: "active" }))).toEqual({
      setUpAdmin: true,
      suspend: true,
      resume: false,
      remove: "Delete",
    });
  });
  test("a suspended tenant can be resumed or deleted, and shows Set up admin disabled", () => {
    expect(tenantActions(tenant({ status: "suspended" }))).toEqual({
      setUpAdmin: false,
      suspend: false,
      resume: true,
      remove: "Delete",
    });
  });
  test("a tenant being deleted offers only finishing the deletion", () => {
    expect(tenantActions(tenant({ status: "suspended", deleting_since: 1_765_000_100 }))).toEqual({
      setUpAdmin: false,
      suspend: false,
      resume: false,
      remove: "Finish deletion",
    });
  });
});

describe("adoptionRefusal", () => {
  const refusal =
    "tenant `acme` has no record, but COGNIGRAPH_DATA_DIR holds its store files (acme.redb); set adopt_existing_store to attach them, or move them away first";
  test("explains the store-files refusal and names the CLI flag", () => {
    const hint = adoptionRefusal(409, refusal, "acme");
    expect(hint).toContain("cognigraph tenant create acme --adopt");
    expect(hint).toContain("data directory");
  });
  test("leaves other refusals alone", () => {
    expect(adoptionRefusal(409, "tenant `acme` already exists", "acme")).toBeUndefined();
    expect(adoptionRefusal(400, refusal, "acme")).toBeUndefined();
    expect(adoptionRefusal(409, "tenant `acme` is being deleted", "acme")).toBeUndefined();
  });
});

describe("tenant name rule", () => {
  test("accepts 1-63 lowercase letters, digits and hyphens not starting with a hyphen", () => {
    for (const name of ["a", "acme", "acme-corp", "0acme", "a-", "b".repeat(63)]) {
      expect(tenantNameProblem(name)).toBeUndefined();
    }
  });

  test("names what is wrong with a name the server would refuse", () => {
    expect(tenantNameProblem("")).toBe("Name the tenant.");
    expect(tenantNameProblem("   ")).toBe("Name the tenant.");
    expect(tenantNameProblem("b".repeat(64))).toBe("Use at most 63 characters.");
    expect(tenantNameProblem("-acme")).toBe("Start with a letter or a digit, not a hyphen.");
    for (const name of ["Acme Corp", "acme corp", "Acme", "acme_corp", "acmé", "acme.io"]) {
      expect(tenantNameProblem(name)).toBe("Use only lowercase letters a-z, digits and hyphens.");
    }
  });

  test("checks the name as submitted, without surrounding spaces", () => {
    expect(tenantNameProblem("  acme  ")).toBeUndefined();
    expect(tenantNameProblem(" -acme")).toBe("Start with a letter or a digit, not a hyphen.");
  });
});
