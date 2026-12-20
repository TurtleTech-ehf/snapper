/** In-flight WASM init. `ready` stays null until `start` resolves. */
export interface WasmLoad<T> {
  ready: T | null;
  pending: Promise<T> | null;
}

/**
 * Share one init attempt. The value is published only after `start` resolves.
 * A rejection clears the attempt so a later call can retry.
 */
export function loadOnce<T>(state: WasmLoad<T>, start: () => Promise<T>): Promise<T> {
  if (state.ready !== null) {
    return Promise.resolve(state.ready);
  }
  if (state.pending === null) {
    state.pending = Promise.resolve()
      .then(start)
      .then((loaded) => {
        state.ready = loaded;
        return loaded;
      })
      .catch((err: unknown) => {
        state.pending = null;
        throw err;
      });
  }
  return state.pending;
}
