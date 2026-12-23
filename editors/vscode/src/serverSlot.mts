export interface Server {
    start(): Promise<void>;
    stop(): Promise<void>;
    /** Ends the process of a server that cannot be stopped in an orderly way. */
    kill(): void;
}

/**
 * Holds at most one running server. Requests run one after the other, because
 * a server that is still starting can neither be stopped nor replaced.
 */
export class ServerSlot<T extends Server> {
    current: T | undefined;
    private queue: Promise<void> = Promise.resolve();
    private latest = 0;
    private readonly create: () => T | undefined;
    private readonly startTimeout: number;

    constructor(create: () => T | undefined, startTimeout = 30000) {
        this.create = create;
        this.startTimeout = startTimeout;
    }

    restart(): Promise<void> {
        const request = ++this.latest;
        return this.enqueue(async () => {
            await this.clear();
            // A later request starts its own server.
            if (request !== this.latest) return;
            const next = this.create();
            if (!next) return;
            this.current = next;
            try {
                await this.startInTime(next);
            } catch (error) {
                this.current = undefined;
                next.kill();
                throw error;
            }
        });
    }

    stop(): Promise<void> {
        this.latest++;
        return this.enqueue(() => this.clear());
    }

    private enqueue(work: () => Promise<void>): Promise<void> {
        const run = this.queue.then(work);
        this.queue = run.catch(() => undefined);
        return run;
    }

    private async clear(): Promise<void> {
        const previous = this.current;
        this.current = undefined;
        if (!previous) return;
        try {
            await previous.stop();
        } catch {
            // The server has already ended, or does not answer.
        } finally {
            previous.kill();
        }
    }

    private async startInTime(server: T): Promise<void> {
        let timer: ReturnType<typeof setTimeout> | undefined;
        const late = new Promise<never>((_, reject) => {
            timer = setTimeout(
                () => reject(new Error(`no answer within ${this.startTimeout / 1000} seconds`)),
                this.startTimeout,
            );
        });
        try {
            await Promise.race([server.start(), late]);
        } finally {
            clearTimeout(timer);
        }
    }
}
