import { expect, test, vi } from "vitest";
import { listen } from "../../src/lib/bridge";

test("listeners are told that events may have been missed after a reconnection, not on the first connection", async () => {
  vi.useFakeTimers();
  const streams: ReadableStreamDefaultController<Uint8Array>[] = [];
  vi.stubGlobal("fetch", vi.fn(async () => new Response(
    new ReadableStream<Uint8Array>({ start: (controller) => { streams.push(controller); } }),
    { headers: { "content-type": "text/event-stream" } },
  )));
  const missed = vi.fn();
  const stop = await listen("loors://events-missed", missed);
  try {
    await vi.advanceTimersByTimeAsync(10);
    expect(streams).toHaveLength(1);
    expect(missed).not.toHaveBeenCalled();

    streams[0].close();
    await vi.advanceTimersByTimeAsync(3000);
    expect(streams).toHaveLength(2);
    expect(missed).toHaveBeenCalledTimes(1);
  } finally {
    stop();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});
