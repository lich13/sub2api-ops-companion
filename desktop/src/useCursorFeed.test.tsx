// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { useCursorFeed } from "./useCursorFeed";

const bridge = vi.hoisted(() => ({ api: vi.fn() }));
vi.mock("./bridge", () => bridge);

type Row = { id: number };
let feed: ReturnType<typeof useCursorFeed<Row, number>>;

afterEach(() => vi.unstubAllGlobals());

it("pages through a custom reader that maps the reply to the feed's shape", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const read = vi.fn(async (path: string) =>
    path.includes("before=2")
      ? { items: [{ id: 2 }, { id: 1 }], next_cursor: null }
      : { items: [{ id: 3 }, { id: 2 }], next_cursor: 2 },
  );
  function Harness() {
    feed = useCursorFeed<Row, number>({
      active: true,
      online: true,
      connectionKey: "fixture",
      path: (before) => (before === null ? "/rows" : `/rows?before=${before}`),
      keyOf: (row) => row.id,
      read,
    });
    return null;
  }
  const root = createRoot(document.createElement("div"));
  await act(async () => root.render(<Harness />));
  expect(feed.items).toEqual([{ id: 3 }, { id: 2 }]);
  await act(async () => void (await feed.loadMore()));

  expect(read.mock.calls).toEqual([["/rows"], ["/rows?before=2"]]);
  expect(feed.items).toEqual([{ id: 3 }, { id: 2 }, { id: 1 }]);
  expect(feed.cursor).toBeNull();
  expect(bridge.api).not.toHaveBeenCalled();
  await act(async () => root.unmount());
});
