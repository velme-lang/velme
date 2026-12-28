export type Readable<T> = {
  subscribe(run: (value: T) => void): () => void;
};

export type Submission<O> = {
  readonly result: Promise<O>;
  cancel(): void;
};

export type Submit<E, O> = (event: E) => Submission<O>;

export type Port<S, E, O> = {
  // The store freezes the root. The host supplies deeply immutable fields here and on every commit.
  readonly initial: S;
  readonly disposed: O;
  // Never commit synchronously inside submit. Bind cancellation to this request alone.
  submit: Submit<E, O>;
  onCommit(receive: (snapshot: S) => void): () => void;
  // Settle all outstanding submissions, including active work.
  dispose(): void;
};

export type Adapter<S, E, O> = Readable<S> & {
  submit: Submit<E, O>;
  dispose(): void;
};

type Reporter = (error: unknown) => void;

// Host only. Pass just subscribe to the component (AC-EMB-17).
export function orderedStore<T extends object>(value: T, reportSubscriberError: Reporter) {
  const listeners = new Set<() => void>();
  const queue: T[] = [];
  Object.freeze(value);
  return {
    subscribe(listener: (snapshot: T) => void) {
      const registration = () => {
        try { listener(value); } catch (error) {
          try { reportSubscriberError(error); } catch {}
        }
      };
      listeners.add(registration);
      registration();
      return () => { listeners.delete(registration); };
    },
    publish(next: T) {
      if (queue.push(Object.freeze(next)) > 1) return;
      while (queue.length) {
        value = queue[0];
        for (const notify of [...listeners]) if (listeners.has(notify)) notify();
        queue.shift();
      }
    },
  };
}

export function createAdapter<S extends object, E extends { readonly kind: string }, O>(
  port: Port<S, E, O>, reportSubscriberError: Reporter,
): Adapter<S, E, O> {
  const store = orderedStore(port.initial, reportSubscriberError);
  let disposed = false;
  let submitting = 0;
  const unsubscribe = port.onCommit(value => {
    if (submitting) throw Error("synchronous commit during submit");
    if (!disposed) store.publish(value);
  });
  return {
    subscribe(run) {
      if (disposed) return () => {};
      return store.subscribe(value => { if (!disposed) run(value); });
    },
    submit(event) {
      if (disposed) return { result: Promise.resolve(port.disposed), cancel() {} };
      submitting++;
      try {
        const request = port.submit(event);
        let active = true;
        async function settle() {
          try { return await request.result; } finally { active = false; }
        }
        return {
          result: settle(),
          cancel() {
            if (!active || disposed) return;
            active = false;
            request.cancel();
          },
        };
      } catch (error) {
        return { result: Promise.reject(error), cancel() {} };
      } finally {
        submitting--;
      }
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      try { unsubscribe(); } finally { port.dispose(); }
    },
  };
}
