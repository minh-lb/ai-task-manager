import { type ExtensionAPI } from "@earendil-works/pi-coding-agent";
import { Type } from "typebox";

// Only a deterministic fixture tool; production broker is M4/M5.
export default function (pi: ExtensionAPI) {
  pi.registerTool({
    name: "atm_fixture", label: "ATM fixture", description: "Return the fixture marker",
    parameters: Type.Object({}),
    async execute() {
      return { content: [{ type: "text", text: "ATM_FIXTURE_OK" }], details: {} };
    },
  });
}
