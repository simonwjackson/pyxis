/// The local store worker is gone (failed, stopped or unreadable): nothing can answer a
/// request any more. Fenced stream writes do not roll back on it, because the write may
/// have landed before the worker died.
export class WorkerUnavailableError extends Error {
  constructor(message: string) {
    super(message)
    this.name = "WorkerUnavailableError"
  }
}
