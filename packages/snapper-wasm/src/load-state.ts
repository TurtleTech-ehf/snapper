/** In-flight WASM init. `ready` stays null until `start` resolves. */
export interface WasmLoad<T> {
  ready: T | null;
  pending: Promise<T> | null;
}

/**
 * Share one init attempt. The first caller runs `start` before `loadOnce`
 * returns, and later callers get the same promise. The value is published only
 * after `start` resolves. A rejection, or a synchronous throw from `start`,
 * clears the attempt so a later call can retry.
 */
export function loadOnce<T>(state: WasmLoad<T>, start: () => Promise<T>): Promise<T> {
  if (state.ready !== null) {
    return Promise.resolve(state.ready);
  }
  if (state.pending === null) {
    state.pending = new Promise<T>((resolve) => {
      resolve(start());
    })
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
