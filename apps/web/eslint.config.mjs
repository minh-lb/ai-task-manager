import nextVitals from "eslint-config-next/core-web-vitals";
import nextTs from "eslint-config-next/typescript";
const config = [...nextVitals,...nextTs,{ignores:[".next/**","out/**","next-env.d.ts","src/lib/api.generated.ts"]}];
export default config;
