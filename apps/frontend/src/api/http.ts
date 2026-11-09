// Calls to the backend. A failed status throws `<url> failed (<status>): <body>`.

async function checked(url: string, init?: RequestInit): Promise<Response> {
  const res = await fetch(url, init);
  if (!res.ok) throw new Error(`${url} failed (${res.status}): ${await res.text()}`);
  return res;
}

/** Any call that answers JSON. */
export async function request<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await checked(url, init);
  return res.json() as Promise<T>;
}

function json<T>(method: string, url: string, body?: unknown): Promise<T> {
  return request<T>(url, { method, headers: { 'content-type': 'application/json' }, body: JSON.stringify(body ?? {}) });
}

export const get = <T>(url: string): Promise<T> => request<T>(url);
export const post = <T>(url: string, body?: unknown): Promise<T> => json<T>('POST', url, body);
export const put = <T>(url: string, body: unknown): Promise<T> => json<T>('PUT', url, body);
export const del = <T>(url: string, body?: unknown): Promise<T> => json<T>('DELETE', url, body);

/** A GET that answers plain text. */
export async function getText(url: string): Promise<string> {
  const res = await checked(url);
  return res.text();
}
