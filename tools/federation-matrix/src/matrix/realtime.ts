/// Realtime across cores: a client on C watches `sessions` and `library`; a session made
/// on B must reach C's socket as a view. Whether a peer's album edit reaches C's library
/// topic is recorded, not required: the worker pulls albums on sync.

import { CONTRACT_ID, eventually, sleep } from "../core"
import type { Node } from "./node"
import { albumInput, track, type World } from "./world"

export class Watch {
  readonly frames: string[] = []
  private readonly socket: WebSocket
  readonly opened: Promise<void>

  constructor(node: Node, scope: string, topics: string[]) {
    this.socket = new WebSocket(`ws://${node.core.options.host}:${node.core.options.port}/realtime`)
    this.opened = new Promise((done, fail) => {
      this.socket.onopen = () => {
        this.socket.send(
          JSON.stringify({
            _tag: "realtime.hello",
            payload: {
              bearerToken: node.id(scope).device,
              topics,
              contractId: CONTRACT_ID,
              sessionRetirements: true,
            },
          }),
        )
      }
      this.socket.onmessage = (message) => {
        const text = String(message.data)
        this.frames.push(text)
        if (text.includes("realtime.welcome")) done()
      }
      this.socket.onerror = () => fail(new Error("realtime socket failed"))
    })
  }

  has(text: string): boolean {
    return this.frames.some((f) => f.includes(text) && f.includes("realtime.event"))
  }

  close(): void {
    this.socket.close()
  }
}

export async function realtimeProbe(world: World) {
  const { b, c } = world.nodes
  const watch = new Watch(c, "acct1", ["sessions", "library"])
  await watch.opened
  const created = (await b.must("acct1", "session.create", { name: "matrix realtime" })) as {
    id: string
  }
  const sessionMs = await eventually(
    "C's socket shows B's session",
    async () => watch.has(created.id),
    30_000,
  )
    .then((ms) => Math.round(ms))
    .catch(() => null)
  const probe = [track(9, "acct1", "Realtime Probe", 3, 880)].map((t) => ({
    ...t,
    trackId: "rt-t1",
  }))
  await b.must("acct1", "library.album.add", albumInput("Realtime Probe", "realtime-probe", probe))
  await eventually("C lists the probe album", async () =>
    (await c.albums("acct1")).some((a) => a.title === "Realtime Probe"),
  )
  await sleep(1_000)
  const libraryEventOnPeer = watch.has("Realtime Probe")
  const retired = await b.rpc("acct1", "session.retire", { sessionId: created.id })
  const retiredSeen = await eventually(
    "C's socket shows the retirement",
    async () =>
      watch.frames.some((f) => f.includes(created.id) && f.toLowerCase().includes("retire")),
    30_000,
  )
    .then(() => true)
    .catch(() => false)
  watch.close()
  return {
    sessionViewArrived: sessionMs !== null,
    sessionViewMs: sessionMs,
    peerAlbumOnLibraryTopic: libraryEventOnPeer,
    retire: retired.status,
    retirementSeenOnPeer: retiredSeen,
    frames: watch.frames.length,
  }
}
