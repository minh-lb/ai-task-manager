import type { components } from "./api.generated";
type Session = components["schemas"]["SessionResponse"];
type ErrorDetail = components["schemas"]["ErrorDetail"];
type Events = components["schemas"]["EventsResponse"];
let pending: Promise<Session> | undefined;
export class ApiError extends Error {
  constructor(readonly status: number, readonly detail?: ErrorDetail) {
    super(detail?.message || `Request failed (${status})`);
  }
}
async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const res = await fetch(`/api/v1${path}`, {
    ...init, credentials: "same-origin", cache: "no-store",
  });
  if (!res.ok) {
    const error = await res.json().catch(() => null);
    throw new ApiError(res.status, error?.error);
  }
  return res.json() as Promise<T>;
}
export function getSession(): Promise<Session> {
  if (!pending) {
    const token = new URLSearchParams(window.location.hash.slice(1)).get("token");
    if (token !== null) window.history.replaceState(window.history.state, "", window.location.pathname + window.location.search);
    pending = (token ? request<Session>("/session/bootstrap", {
      method: "POST", headers: {"content-type":"application/json"},
      body: JSON.stringify({token}),
    }) : request<Session>("/session")).catch(error => {
      pending = undefined;
      throw error;
    });
  }
  return pending;
}
export function getEvents(after = 0, limit = 50): Promise<Events> {
  return request<Events>(`/events?after=${after}&limit=${limit}`);
}
