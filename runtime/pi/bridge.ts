// Trusted pinned Pi extension. Only manager-generated capability via the
// sanitized child environment; model parameters cannot set path/token/argv.
import { type ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";
import { createConnection } from "node:net";

const MAX_FRAME = 1024 * 1024;
const MAX_TEXT = 128 * 1024;
const Repo = Type.String({ minLength: 36, maxLength: 36 });
const Path = Type.String({ minLength: 1, maxLength: 4096 });
const Hash = Type.String({ pattern: "^[a-f0-9]{64}$" });
const fields = { repo: Repo, path: Path };
const codes = new Set(["INVALID_REQUEST","SCOPE_DENIED","CONTENT_CONFLICT","LIMIT_EXCEEDED","BROKER_UNAVAILABLE","NON_TEXT_FILE"]);

function call(socketPath: string, token: string, request: unknown, limitMs: number): Promise<unknown> {
  const frame = Buffer.from(JSON.stringify({ token, request }) + "\n", "utf8");
  if (frame.length > MAX_FRAME) return Promise.reject(new Error("LIMIT_EXCEEDED"));
  return new Promise((resolve, reject) => {
    const socket = createConnection(socketPath);
    let chunks: Buffer[] = [];
    let bytes = 0;
    let done = false;
    // A disconnected tool is not proof a mutation stopped. The manager drains
    // the accepted operation and fences the execution before releasing locks.
    const timer = setTimeout(() => finish(new Error("BROKER_UNAVAILABLE")), limitMs);
    function finish(error?: Error, result?: unknown) {
      if (done) return;
      done = true;
      clearTimeout(timer);
      socket.destroy();
      chunks = [];
      if (error) reject(error); else resolve(result);
    }
    socket.once("connect", () => socket.write(frame));
    socket.on("data", (chunk: Buffer) => {
      if (done) return;
      bytes += chunk.length;
      if (bytes > MAX_FRAME) return finish(new Error("LIMIT_EXCEEDED"));
      chunks.push(chunk);
      if (!chunk.includes(10)) return;
      const line = Buffer.concat(chunks);
      if (line.indexOf(10) !== line.length - 1) return finish(new Error("BROKER_UNAVAILABLE"));
      try {
        const value = JSON.parse(line.toString("utf8"));
        if (value && value.ok === true && Object.hasOwn(value, "result")) return finish(undefined, value.result);
        const code = value && value.ok === false && codes.has(value.code) ? value.code : "BROKER_UNAVAILABLE";
        finish(new Error(code));
      } catch {
        finish(new Error("BROKER_UNAVAILABLE"));
      }
    });
    // Never pass node's raw socket error (contains private paths) to the model.
    socket.once("error", () => finish(new Error("BROKER_UNAVAILABLE")));
    socket.once("end", () => finish(new Error("BROKER_UNAVAILABLE")));
    socket.once("close", () => finish(new Error("BROKER_UNAVAILABLE")));
  });
}

export default function (pi: ExtensionAPI) {
  const path = process.env.ATM_BRIDGE_SOCKET;
  const token = process.env.ATM_BRIDGE_TOKEN;
  const mode = process.env.ATM_BRIDGE_MODE;
  if (!path || !token || !["reader","developer","tester"].includes(mode ?? "")) throw new Error("BROKER_UNAVAILABLE");
  // Capture trusted values, then remove from the JS environment. They never
  // enter the registered tool schemas, result, model prompt, or container.
  delete process.env.ATM_BRIDGE_SOCKET;
  delete process.env.ATM_BRIDGE_TOKEN;
  delete process.env.ATM_BRIDGE_MODE;
  async function execute(request: unknown, limitMs = 120_000) {
    try {
      const result = await call(path!, token!, request, limitMs);
      return { content: [{ type: "text" as const, text: JSON.stringify(result) }], details: {} };
    } catch (err) {
      const code = err instanceof Error && codes.has(err.message) ? err.message : "BROKER_UNAVAILABLE";
      return { content: [{ type: "text" as const, text: code }], details: {}, isError: true };
    }
  }
  pi.registerTool({
    name:"atm_read",label:"Read approved file",description:"Read UTF-8 text and content SHA-256 inside the approved repository scope (128 KiB maximum).",
    parameters:Type.Object(fields,{additionalProperties:false}),
    async execute(_id, p) { return execute({op:"read",repo:p.repo,path:p.path}); }
  });
  pi.registerTool({
    name:"atm_list",label:"List approved directory",description:"List visible entries inside an approved repository; use . for its root.",
    parameters:Type.Object(fields,{additionalProperties:false}),
    async execute(_id, p) { return execute({op:"list",repo:p.repo,path:p.path}); }
  });
  if (mode === "tester") {
    pi.registerTool({
      name:"atm_run_check",label:"Run approved check",description:"Run a check ID from the approved Goal in the isolated read-only sandbox. Returns actual result metadata only.",
      parameters:Type.Object({checkId:Repo},{additionalProperties:false}),
      async execute(_id,p){return execute({op:"run_check",check_id:p.checkId},7_300_000);}
    });
  }
  if (mode !== "developer") return;
  pi.registerTool({
    name:"atm_write",label:"Write approved file",description:"Replace UTF-8 text only if expected SHA-256 matches; use absent for a new file.",
    parameters:Type.Object({...fields,text:Type.String({maxLength:MAX_TEXT}),expected:Type.Union([Hash,Type.Literal("absent")])},{additionalProperties:false}),
    async execute(_id,p){return execute({op:"write",repo:p.repo,path:p.path,text:p.text,expected:p.expected});}
  });
  pi.registerTool({
    name:"atm_delete",label:"Delete approved file",description:"Delete a file only if its expected SHA-256 matches.",
    parameters:Type.Object({...fields,expected:Hash},{additionalProperties:false}),
    async execute(_id,p){return execute({op:"delete",repo:p.repo,path:p.path,expected:p.expected});}
  });
  pi.registerTool({
    name:"atm_mkdir",label:"Create approved directory",description:"Create one directory within the approved scope.",
    parameters:Type.Object(fields,{additionalProperties:false}),
    async execute(_id,p){return execute({op:"mkdir",repo:p.repo,path:p.path});}
  });
}
