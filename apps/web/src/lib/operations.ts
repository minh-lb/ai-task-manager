import { ApiError, getSession } from "./api";
import type { components } from "./api.generated";

type ErrorDetail = components["schemas"]["ErrorDetail"];
type MutationMethod = "POST" | "PUT" | "PATCH" | "DELETE";
type MutationOptions = { signal?: AbortSignal; idempotencyKey?: string };

function endpoint(path: string): string {
  if (!path.startsWith("/") || path.startsWith("//") || path.includes("\\") || path.includes("#")) {
    throw new Error("Expected a local API path.");
  }
  const url = new URL("/api/v1" + path, "http://localhost");
  if (!url.pathname.startsWith("/api/v1/")) throw new Error("Expected a local API path.");
  return url.pathname + url.search;
}

async function readResponse<T>(response: Response): Promise<T> {
  if (!response.ok) {
    const value: unknown = await response.json().catch(() => null);
    const detail = value !== null && typeof value === "object" && "error" in value
      ? value.error as ErrorDetail : undefined;
    throw new ApiError(response.status, detail);
  }
  // Archive endpoints legitimately return 204 without a JSON body.
  if (response.status === 204 || response.status === 205) return undefined as T;
  const content = await response.text();
  if (!content) return undefined as T;
  return JSON.parse(content) as T;
}

export async function getOperation<T>(path: string, signal?: AbortSignal): Promise<T> {
  const response = await fetch(endpoint(path), {
    credentials: "same-origin", cache: "no-store", signal,
  });
  return readResponse<T>(response);
}

export async function mutateOperation<T>(
  path: string, method: MutationMethod, body: unknown, options: MutationOptions = {},
): Promise<T> {
  const url = endpoint(path);
  const session = await getSession();
  const headers: Record<string, string> = { "X-CSRF-Token": session.csrfToken };
  if (options.idempotencyKey) headers["Idempotency-Key"] = options.idempotencyKey;
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const response = await fetch(url, {
    method, credentials: "same-origin", cache: "no-store", headers,
    body: body === undefined ? undefined : JSON.stringify(body), signal: options.signal,
  });
  return readResponse<T>(response);
}
