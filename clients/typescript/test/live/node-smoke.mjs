// The compiled package under plain Node, no bundler or TypeScript loader.
import assert from "node:assert/strict";
import { CogniGraph, NotFoundError, UniqueViolationError } from "../../dist/index.js";

const anonymous = new CogniGraph({ baseUrl: process.env.COGNIGRAPH_URL });
const { token } = await anonymous.login("admin", process.env.COGNIGRAPH_PASSWORD);
const db = anonymous.withToken(token);

assert.equal((await db.databaseHealth()).ok, true);
await db.indexes.ensure("client_node", { fields: ["slug"] });
await db.documents.create("client_node", { _key: "n1", slug: "same" });
await assert.rejects(
  db.documents.create("client_node", { _key: "n2", slug: "same" }),
  UniqueViolationError,
);
assert.deepEqual(await db.query("FOR d IN client_node RETURN d.slug"), ["same"]);
assert.equal(await db.documents.get("client_node", "absent"), null);
await assert.rejects(db.request("GET", "/api/no-such-route"), NotFoundError);
console.log("node smoke ok");
