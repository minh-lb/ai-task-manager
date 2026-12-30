import {test} from "node:test";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";

test("generated API operations have unique identifiers across all routes",()=>{
  const contract=JSON.parse(readFileSync(new URL("../../../docs/contracts/openapi.json",import.meta.url),"utf8"));
  const ids=new Map();
  for(const [path,methods] of Object.entries(contract.paths)){
    for(const [method,operation] of Object.entries(methods)){
      if(!["get","post","put","patch","delete","head","options","trace"].includes(method))continue;
      assert.ok(typeof operation.operationId==="string"&&operation.operationId.length,`${method} ${path}: missing operationId`);
      assert.ok(!ids.has(operation.operationId),`${operation.operationId}: ${ids.get(operation.operationId)} and ${method} ${path}`);
      ids.set(operation.operationId,`${method} ${path}`);
    }
  }
  assert.ok(ids.size>0);
});
