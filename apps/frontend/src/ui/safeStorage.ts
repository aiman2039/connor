// localStorage that never throws: private mode or blocked storage only loses the setting.

/** The browser's storage; null when access to it is blocked. */
export function safeStorage(): Storage | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

export function readStored(key: string): string | null {
  try {
    return safeStorage()?.getItem(key) ?? null;
  } catch {
    return null;
  }
}

export function writeStored(key: string, value: string): void {
  try {
    safeStorage()?.setItem(key, value);
  } catch {
    // Private mode or full storage: the value is just not remembered.
  }
}

export function removeStored(key: string): void {
  try {
    safeStorage()?.removeItem(key);
  } catch {
    // Blocked storage: nothing was remembered.
  }
}
