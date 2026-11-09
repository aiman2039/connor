/** True when the Vite dev proxy may add the session token: only for a request the browser
 * marks as coming from the dev UI itself. Cross-site pages and callers without the header
 * (`curl`, scripts) must bring their own token, as with the built UI. */
export function proxyAddsToken(headers: Record<string, string | string[] | undefined>): boolean {
  return headers['sec-fetch-site'] === 'same-origin';
}
