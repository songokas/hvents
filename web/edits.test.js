import assert from "node:assert/strict";
import { test } from "node:test";

import { draft, openEvent } from "./edits.js";

const config = () => ({
  files: [
    { id: 0, path: "main.yaml", prefix: null, text: "events:\n  m: {forward: }\n", version: "v0" },
    { id: 1, path: "g.yaml", prefix: "p", text: "a: {forward: }\nb: {forward: }\n", version: "v1" },
  ],
  start_with: { names: ["m", "p_a"], version: "s" },
  events: [
    { name: "p_a", file: 1, key: "a" },
    { name: "p_b", file: 1, key: "b" },
    { name: "m", file: 0, key: "m" },
  ],
});

const edit = (changes) => draft(config(), { path: "g.yaml", key: "a", block: "a: {print: stdout}\n", start: true, ...changes });

test("opens an event of the main file and of a group", () => {
  assert.equal(openEvent(config(), config().events[2]).block, "m: {forward: }\n");
  assert.deepEqual(openEvent(config(), config().events[0]), {
    path: "g.yaml", key: "a", block: "a: {forward: }\n", start: true,
  });
});

test("an edit sends the whole file and leaves start_with alone", () => {
  assert.deepEqual(edit(), { file: 1, text: "a: {print: stdout}\nb: {forward: }\n", version: "v1" });
});

test("the start switch changes start_with with the full name", () => {
  assert.deepEqual(edit({ start: false }).start_with, { names: ["m"], version: "s" });
  assert.deepEqual(edit({ key: "b", block: "b: {forward: }\n" }).start_with, { names: ["m", "p_a", "p_b"], version: "s" });
});

test("a renamed start event keeps its place in start_with", () => {
  assert.deepEqual(edit({ block: "c: {forward: }\n" }).start_with.names, ["m", "p_c"]);
});

test("removing a start event takes it out of start_with", () => {
  const request = edit({ remove: true });
  assert.equal(request.text, "b: {forward: }\n");
  assert.deepEqual(request.start_with.names, ["m"]);
});

test("a new event is added to the chosen file", () => {
  const request = edit({ path: "main.yaml", key: null, block: "n: {forward: }\n" });
  assert.equal(request.file, 0);
  assert.equal(request.text, "events:\n  m: {forward: }\n\n  n: {forward: }\n");
  assert.deepEqual(request.start_with.names, ["m", "p_a", "n"]);
});

test("a name used in another file is refused", () => {
  assert.throws(() => edit({ path: "main.yaml", key: null, block: "p_a: {forward: }\n" }), /already exists/);
});

test("a whole file is sent as typed", () => {
  assert.deepEqual(draft(config(), { path: "g.yaml", whole: true, block: "x: 1\n" }), { file: 1, text: "x: 1\n", version: "v1" });
});

test("a file that is gone is reported", () => {
  assert.throws(() => edit({ path: "other.yaml" }), /no longer/);
});
